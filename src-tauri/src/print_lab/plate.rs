//! Save plate edits and OrcaSlicer preparation results as new library models.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use base64::Engine;
use nyx_core::print3d::engines::{self, detect::Host, EngineId};
use nyx_core::print3d::plate::{self, PlateInfo, PlateMatrix, Scratch};
use nyx_core::print3d::profiles::{BuildVolume, ProfileRegistry};
use nyx_core::print3d::session;
use nyx_core::print3d::slicer::{self, PlateOperation, SliceRequest};
use serde::{Deserialize, Serialize};
use tauri::State;

use super::{
    library, mesh_format, models_folder, read_model_bytes, require_print_lab, ModelFile,
    PREVIEW_MAX_BYTES,
};
use crate::ShellState;

static SLICER_LOCK: Mutex<()> = Mutex::new(());
use nyx_core::print3d::{model_analysis::AnalysisSource, orient};
use std::collections::HashSet;
use std::sync::LazyLock;

static ACTIVE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OrientationRequest {
    id: String,
    name: String,
    printer: String,
    matrix: PlateMatrix,
    rendered_stl: Option<String>,
    source_sha256: String,
    decorative: Option<[f32; 3]>,
}
#[derive(Serialize)]
pub(crate) struct OrientationResult {
    stamp: String,
    result: orient::Preview,
}

fn calculate(dir: &Path, request: &OrientationRequest) -> Result<OrientationResult, String> {
    plate::validate_matrix(&request.matrix)?;
    let source = library::library_path(dir, &request.name)?;
    let bytes = read_model_bytes(&source)?;
    if request.source_sha256 != nyx_core::model_download::sha256_hex(&bytes) {
        return Err("Model changed on disk. Reload it before trying again.".into());
    }
    let (settings, _) = session::with(dir, |live, registry| {
        let machine = &request.printer;
        let size = registry
            .build_volume(machine)
            .ok_or("Select a printer with a build volume.")?
            .size;
        let profiles = if live.selection().machine == *machine {
            live.orientation_profiles(registry)?
        } else {
            registry.resolve(machine, None, &[])?
        };
        Ok(orient::Settings::from_profile(
            &profiles,
            size,
            request.decorative,
        ))
    })?;
    let scratch = Scratch::new()?;
    let format = mesh_format(&source).ok_or("Unsupported model.")?;
    let (path, transform) = match format {
        "glb" => {
            let path = scratch.0.join("placed.stl");
            fs::write(
                &path,
                decode(
                    request
                        .rendered_stl
                        .as_deref()
                        .ok_or("Missing GLB geometry.")?,
                )?,
            )
            .map_err(|e| e.to_string())?;
            (path, None)
        }
        "stl" | "3mf" | "obj" => {
            let path = scratch.0.join(format!("model.{format}"));
            fs::write(&path, bytes).map_err(|e| e.to_string())?;
            (path, Some(request.matrix))
        }
        _ => return Err("Unsupported model.".into()),
    };
    let stop = || {
        !ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&request.id)
    };
    let result = orient::preview(AnalysisSource { path, transform }, &settings, &stop)?;
    if stop() {
        return Err("Canceled".into());
    }
    let data = serde_json::to_vec(&(
        request,
        settings.bed,
        settings.layer,
        settings.angle,
        &result,
    ))
    .map_err(|e| e.to_string())?;
    Ok(OrientationResult {
        stamp: nyx_core::model_download::sha256_hex(&data),
        result,
    })
}

async fn run_orientation(
    state: State<'_, ShellState>,
    request: OrientationRequest,
) -> Result<OrientationResult, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    let id = request.id.clone();
    if !ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.clone())
    {
        return Err("Already calculating.".into());
    }
    let answer = tauri::async_runtime::spawn_blocking(move || calculate(&dir, &request)).await;
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    answer.map_err(|e| e.to_string())?
}
#[tauri::command]
pub(crate) async fn print_lab_orientation_preview(
    state: State<'_, ShellState>,
    request: OrientationRequest,
) -> Result<OrientationResult, String> {
    run_orientation(state, request).await
}
#[tauri::command]
pub(crate) async fn print_lab_orientation_apply(
    state: State<'_, ShellState>,
    request: OrientationRequest,
    stamp: String,
    index: usize,
) -> Result<orient::OptionPose, String> {
    let checked = run_orientation(state, request).await?;
    if checked.stamp != stamp {
        return Err("Placement changed. Try Auto-Orient again.".into());
    }
    checked.result.approved(index).cloned()
}
fn remove_active_orientation(id: &str) {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
}

async fn cancel_orientation_with<F, Fut>(id: String, run_off_main: F)
where
    F: FnOnce(Box<dyn FnOnce() + Send + 'static>) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let fallback_id = id.clone();
    if run_off_main(Box::new(move || remove_active_orientation(&id)))
        .await
        .is_err()
    {
        remove_active_orientation(&fallback_id);
    }
}

#[tauri::command]
pub(crate) async fn print_lab_orientation_cancel(id: String) {
    cancel_orientation_with(id, crate::off_main).await;
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlateRequest {
    pub name: String,
    pub matrix: PlateMatrix,
    pub operation: PlateOperation,
    pub printer: Option<String>,
    /// Transformed geometry for OBJ and GLB, which the viewport already reads.
    pub rendered_stl: Option<String>,
    #[serde(default)]
    pub additional: Vec<String>,
    pub source_sha256: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlateSetup {
    printers: Vec<BuildVolume>,
    /// The preset to start with.
    default_printer: String,
    slicer_installed: bool,
}

fn decode(data: &str) -> Result<Vec<u8>, String> {
    if data.len() as u64 > PREVIEW_MAX_BYTES.div_ceil(3) * 4 {
        return Err("That model is over 128 MiB.".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| "Couldn't read the model geometry.".to_string())?;
    if bytes.len() as u64 > PREVIEW_MAX_BYTES {
        return Err("That model is over 128 MiB.".into());
    }
    Ok(bytes)
}

/// The OrcaSlicer the plate tools run: the copy chosen in Settings, the one
/// installed here, or one found on this computer. No other engine can
/// arrange or convert a model without slicing it.
fn orca(config: &Path) -> Option<PathBuf> {
    let host = Host::current()?;
    engines::resolve(config, &host, EngineId::OrcaSlicer).map(|found| found.path)
}

fn save_copy(
    config: &Path,
    req: &PlateRequest,
    binary: Option<&Path>,
) -> Result<ModelFile, String> {
    plate::validate_matrix(&req.matrix)?;
    let scratch = Scratch::new()?;
    let registry = ProfileRegistry::load(config)?;
    let printer = match &req.printer {
        Some(printer) => printer.clone(),
        None => session::machine_in_use(config, &registry),
    };
    let printer = printer.as_str();
    let (source_name, original, mut inputs) = {
        let _guard = library::LIBRARY_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let source = library::library_path(config, &req.name)?;
        let bytes = read_model_bytes(&source)?;
        if let Some(expected) = &req.source_sha256 {
            if &nyx_core::model_download::sha256_hex(&bytes) != expected {
                return Err("The model changed on disk. Refresh the library and try again.".into());
            }
        }
        let format = mesh_format(&source).ok_or("Print Lab opens STL, 3MF, OBJ and GLB files.")?;
        let original = if format == "3mf" {
            plate::read_info(&bytes)
                .map(|info| info.original)
                .unwrap_or_else(|| req.name.clone())
        } else {
            req.name.clone()
        };
        let input_dir = scratch.0.join("source");
        fs::create_dir(&input_dir).map_err(|e| e.to_string())?;
        let snapshot = input_dir.join(source.file_name().ok_or("That model has no name.")?);
        fs::write(&snapshot, &bytes).map_err(|e| e.to_string())?;
        let rendered = req.rendered_stl.as_deref().map(decode).transpose()?;
        let transformed = plate::transformed_copy(&snapshot, &req.matrix, rendered.as_deref())?;
        let input = scratch.0.join("prepared.3mf");
        fs::write(&input, transformed).map_err(|e| e.to_string())?;

        let mut inputs = vec![input];
        if !req.additional.is_empty() && req.operation != PlateOperation::Arrange {
            return Err("Additional models can only be added when arranging a plate.".into());
        }
        for (i, name) in req.additional.iter().enumerate() {
            let path = library::library_path(config, name)?;
            let format = mesh_format(&path).ok_or("That model format isn't supported.")?;
            if !matches!(format, "stl" | "3mf") {
                return Err(format!(
                    "{name}: save a transformed copy first to arrange this model with others."
                ));
            }
            let dir = scratch.0.join(format!("additional-{i}"));
            fs::create_dir(&dir).map_err(|e| e.to_string())?;
            let copy = dir.join(path.file_name().ok_or("That model has no name.")?);
            fs::write(&copy, read_model_bytes(&path)?).map_err(|e| e.to_string())?;
            inputs.push(copy);
        }
        (req.name.clone(), original, inputs)
    };

    let suffix = match req.operation {
        PlateOperation::Save => "copy",
        PlateOperation::Arrange => "arranged",
        PlateOperation::ConvertUnit => "converted",
    };
    let result = if req.operation == PlateOperation::Save {
        fs::read(&inputs[0]).map_err(|e| e.to_string())?
    } else {
        let binary = binary.ok_or("Download OrcaSlicer to use Arrange and Convert units.")?;
        let _guard = SLICER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _in_use = engines::keep_in_place(EngineId::OrcaSlicer);
        let out = scratch.0.join("output");
        let mut slice = SliceRequest {
            inputs: std::mem::take(&mut inputs),
            output_3mf: out.join("result.3mf"),
            output_dir: Some(out),
            timeout: Duration::from_secs(120),
            ..SliceRequest::default()
        };
        registry.prepare_plate(printer, &mut slice, &scratch.0.join("profiles"))?;
        let done = slicer::prepare_copy(binary, &slice, req.operation, || false)
            .map_err(|e| e.to_string())?;
        read_model_bytes(&done.output_3mf)?
    };
    let result = plate::mark_copy(
        &result,
        &PlateInfo {
            original,
            printer: printer.to_string(),
        },
    )?;
    if result.len() as u64 > PREVIEW_MAX_BYTES {
        return Err("The prepared copy is over 128 MiB.".into());
    }

    let _guard = library::LIBRARY_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = models_folder(config)?;
    let file = source_name.rsplit('/').next().unwrap_or(&source_name);
    let stem = Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    let mut end = stem.len().min(180);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let stem = &stem[..end];
    for n in 1..=10_000 {
        let name = if n == 1 {
            format!("{stem}-{suffix}.3mf")
        } else {
            format!("{stem}-{suffix} ({n}).3mf")
        };
        let dest = dir.join(&name);
        match OpenOptions::new().write(true).create_new(true).open(&dest) {
            Ok(mut output) => {
                if let Err(e) = output.write_all(&result).and_then(|()| output.sync_all()) {
                    drop(output);
                    let _ = fs::remove_file(&dest);
                    return Err(format!("Couldn't save the copy: {e}"));
                }
                return Ok(library::model_file(name, "3mf", &dest, None));
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Couldn't save the copy: {e}")),
        }
    }
    Err("Too many copies of this model. Rename or delete some copies and try again.".into())
}

#[tauri::command]
pub(crate) async fn print_lab_plate_setup(
    state: State<'_, ShellState>,
) -> Result<PlateSetup, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || setup(&dir))
        .await
        .map_err(|e| e.to_string())?
}

fn setup(config: &Path) -> Result<PlateSetup, String> {
    let registry = ProfileRegistry::load(config)?;
    let printers = registry.build_volumes();
    // The list names one nozzle for each printer, which may not be the one in use.
    let own = registry.build_volume(&session::machine_in_use(config, &registry));
    let listed = printers.iter().find(|v| {
        own.as_ref()
            .is_some_and(|o| v.model == o.model && v.size == o.size)
    });
    Ok(PlateSetup {
        default_printer: listed.map(|v| v.machine.clone()).unwrap_or_default(),
        printers,
        slicer_installed: orca(config).is_some(),
    })
}

#[tauri::command]
pub(crate) async fn print_lab_plate_save(
    state: State<'_, ShellState>,
    request: PlateRequest,
) -> Result<ModelFile, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || save_copy(&dir, &request, orca(&dir).as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_plate_install_slicer(
    state: State<'_, ShellState>,
) -> Result<(), String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || install_slicer(&dir))
        .await
        .map_err(|e| e.to_string())?
}

/// Wait for the managed OrcaSlicer files. Another install can hold them for
/// minutes; `None` once `stop` says so.
pub(crate) fn lock_slicer(stop: &dyn Fn() -> bool) -> Option<MutexGuard<'static, ()>> {
    loop {
        if stop() {
            return None;
        }
        match SLICER_LOCK.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(err)) => return Some(err.into_inner()),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}

/// Install OrcaSlicer for the plate tools the way Settings does, which covers
/// macOS too.
fn install_slicer(dir: &Path) -> Result<(), String> {
    install_slicer_with(dir, |dir, id| {
        crate::slicer_engines::ensure_installed(dir, id, &|| false, &mut |_| {})
    })
}

/// `install` takes [`SLICER_LOCK`] itself.
fn install_slicer_with(
    dir: &Path,
    install: impl FnOnce(&Path, EngineId) -> Result<PathBuf, String>,
) -> Result<(), String> {
    require_print_lab()?;
    install(dir, EngineId::OrcaSlicer).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_viewport_starts_on_the_printer_in_use_whatever_its_nozzle() {
        let dir = Scratch::new().unwrap();
        assert_eq!(
            setup(&dir.0).unwrap().default_printer,
            "Creality K2 Plus 0.4 nozzle"
        );
        session::with(&dir.0, |session, registry| {
            let mut picked = session.selection().clone();
            picked.machine = "Creality Ender-3 V3 SE 0.6 nozzle".into();
            let (process, filament) = registry.starting_presets(&picked.machine);
            picked.process = process.unwrap_or_default().into();
            picked.filaments[0].name = filament.unwrap().into();
            session.select(registry, picked)
        })
        .unwrap();
        assert_eq!(
            setup(&dir.0).unwrap().default_printer,
            "Creality Ender-3 V3 SE 0.4 nozzle"
        );
    }

    fn box_stl(x: f64, y: f64, z: f64) -> String {
        let v = [
            [0., 0., 0.],
            [x, 0., 0.],
            [x, y, 0.],
            [0., y, 0.],
            [0., 0., z],
            [x, 0., z],
            [x, y, z],
            [0., y, z],
        ];
        let faces = [
            [0, 2, 1],
            [0, 3, 2],
            [4, 5, 6],
            [4, 6, 7],
            [0, 1, 5],
            [0, 5, 4],
            [1, 2, 6],
            [1, 6, 5],
            [2, 3, 7],
            [2, 7, 6],
            [3, 0, 4],
            [3, 4, 7],
        ];
        let mut out = String::from("solid box\n");
        for f in faces {
            out.push_str("facet normal 0 0 0\nouter loop\n");
            for i in f {
                out.push_str(&format!("vertex {} {} {}\n", v[i][0], v[i][1], v[i][2]));
            }
            out.push_str("endloop\nendfacet\n");
        }
        out.push_str("endsolid box\n");
        out
    }

    fn request(name: &str, operation: PlateOperation) -> PlateRequest {
        PlateRequest {
            name: name.into(),
            matrix: [1., 0., 0., 0., 1., 0., 0., 0., 1., 100., 120., 0.],
            operation,
            printer: None,
            rendered_stl: None,
            additional: vec![],
            source_sha256: None,
        }
    }

    #[test]
    fn saves_distinct_copies_and_keeps_the_original() {
        let config = Scratch::new().unwrap();
        let dir = models_folder(&config.0).unwrap();
        let original = box_stl(10., 20., 30.);
        fs::write(dir.join("part.stl"), &original).unwrap();

        let first = save_copy(&config.0, &request("part.stl", PlateOperation::Save), None).unwrap();
        assert_eq!(first.name, "part-copy.3mf");
        let first_bytes = fs::read(dir.join(&first.name)).unwrap();
        let info = nyx_core::print3d::read_3mf_bytes(&first_bytes).unwrap();
        let bounds = info.bounds_mm.unwrap();
        assert_eq!(bounds.min, [100., 120., 0.]);
        assert_eq!(bounds.max, [110., 140., 30.]);

        let second =
            save_copy(&config.0, &request("part.stl", PlateOperation::Save), None).unwrap();
        assert_eq!(second.name, "part-copy (2).3mf");
        let third =
            save_copy(&config.0, &request(&first.name, PlateOperation::Save), None).unwrap();
        assert_eq!(
            plate::read_info(&fs::read(dir.join(third.name)).unwrap())
                .unwrap()
                .original,
            "part.stl"
        );
        assert_eq!(fs::read(dir.join(&first.name)).unwrap(), first_bytes);
        assert_eq!(fs::read_to_string(dir.join("part.stl")).unwrap(), original);

        let mut stale = request("part.stl", PlateOperation::Save);
        stale.source_sha256 = Some("0".repeat(64));
        assert!(save_copy(&config.0, &stale, None)
            .unwrap_err()
            .contains("changed on disk"));
        assert!(save_copy(
            &config.0,
            &request("../part.stl", PlateOperation::Save),
            None
        )
        .is_err());
        assert!(save_copy(
            &config.0,
            &request("part.stl", PlateOperation::Arrange),
            None
        )
        .is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
    }

    #[test]
    fn the_plate_tools_install_orcaslicer_through_the_engine_manager() {
        let config = Scratch::new().unwrap();
        let program = config.0.join("orca-slicer");
        fs::write(&program, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut asked = Vec::new();
        let installed = install_slicer_with(&config.0, |dir, id| {
            asked.push(id);
            // The engine manager takes this lock itself.
            let tries = std::cell::Cell::new(0);
            let gave_up = || {
                tries.set(tries.get() + 1);
                tries.get() > 400
            };
            assert!(lock_slicer(&gave_up).is_some(), "the lock is still held");
            let host = Host::current().unwrap();
            engines::set_custom_path(dir, &host, id, program.to_str().unwrap())?;
            Ok(program.clone())
        });
        assert_eq!(installed, Ok(()));
        assert_eq!(asked, [EngineId::OrcaSlicer]);
        assert_eq!(orca(&config.0), Some(program));
    }

    /// An OrcaSlicer the person picked in Settings runs the plate tools, with
    /// no copy downloaded here.
    #[cfg(unix)]
    #[test]
    fn the_plate_tools_run_the_orcaslicer_chosen_in_settings() {
        use std::os::unix::fs::PermissionsExt;
        let config = Scratch::new().unwrap();
        let dir = models_folder(&config.0).unwrap();
        fs::write(dir.join("part.stl"), box_stl(10., 20., 30.)).unwrap();
        let ready = plate::transformed_copy(
            &dir.join("part.stl"),
            &request("part.stl", PlateOperation::Arrange).matrix,
            None,
        )
        .unwrap();
        fs::write(config.0.join("ready.3mf"), ready).unwrap();
        let program = config.0.join("own/orca-slicer");
        fs::create_dir(config.0.join("own")).unwrap();
        fs::write(
            &program,
            format!(
                "#!/bin/sh\necho ran >> '{0}/runs'\nwhile [ $# -gt 0 ]; do case \"$1\" in --outputdir) out=\"$2\";; --export-3mf) name=\"$2\";; esac; shift; done\ncp '{0}/ready.3mf' \"$out/$name\"\n",
                config.0.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!slicer::installed(&config.0));
        let host = Host::current().unwrap();
        engines::set_custom_path(
            &config.0,
            &host,
            EngineId::OrcaSlicer,
            program.to_str().unwrap(),
        )
        .unwrap();

        assert_eq!(orca(&config.0), Some(program));
        // Nothing to download, so this needs no network.
        install_slicer(&config.0).unwrap();
        let saved = save_copy(
            &config.0,
            &request("part.stl", PlateOperation::Arrange),
            orca(&config.0).as_deref(),
        )
        .unwrap();
        assert_eq!(saved.name, "part-arranged.3mf");
        assert_eq!(fs::read_to_string(config.0.join("runs")).unwrap(), "ran\n");
    }

    // Runs the real pinned slicer when a developer supplies its executable.
    #[test]
    fn live_slicer_prepares_library_copies() {
        let Some(binary) = std::env::var_os("GROKHUB_TEST_ORCA") else {
            // The core tests cover the same command path with a fake executable.
            return;
        };
        let binary = std::path::PathBuf::from(binary);
        let config = Scratch::new().unwrap();
        let dir = models_folder(&config.0).unwrap();
        let tall = box_stl(10., 20., 100.);
        let small = box_stl(1., 1.5, 2.);
        fs::write(dir.join("tall.stl"), &tall).unwrap();
        fs::write(dir.join("small.stl"), &small).unwrap();

        let mut arrange = request("tall.stl", PlateOperation::Arrange);
        arrange.additional = vec!["small.stl".into()];
        let arranged = save_copy(&config.0, &arrange, Some(&binary)).unwrap();
        let arranged_info = nyx_core::print3d::read_3mf(&dir.join(&arranged.name)).unwrap();
        assert_eq!(arranged_info.build_item_count, 2);
        let b = arranged_info.bounds_mm.unwrap();
        assert!(
            b.min[0] >= -0.01 && b.min[1] >= -0.01 && b.max[0] <= 350.01 && b.max[1] <= 350.01,
            "{b:?}"
        );

        let converted = save_copy(
            &config.0,
            &request("small.stl", PlateOperation::ConvertUnit),
            Some(&binary),
        )
        .unwrap();
        let converted_bytes = fs::read(dir.join(&converted.name)).unwrap();
        let size = nyx_core::print3d::read_3mf_bytes(&converted_bytes)
            .unwrap()
            .bounds_mm
            .unwrap()
            .extents;
        for (actual, expected) in size.iter().zip([25.4, 38.1, 50.8]) {
            assert!((actual - expected).abs() < 0.01, "converted size: {size:?}");
        }
        assert_eq!(
            plate::read_info(&converted_bytes).unwrap().original,
            "small.stl"
        );
        assert_eq!(fs::read_to_string(dir.join("tall.stl")).unwrap(), tall);
        assert_eq!(fs::read_to_string(dir.join("small.stl")).unwrap(), small);
    }

    #[test]
    fn orientation_cancel_removes_only_target_id_off_main() {
        let pid = std::process::id();
        let target = format!("cancel-target-{pid}");
        let other = format!("cancel-other-{pid}");
        {
            let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
            active.insert(target.clone());
            active.insert(other.clone());
        }
        tauri::async_runtime::block_on(print_lab_orientation_cancel(target.clone()));
        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!active.contains(&target));
        assert!(active.contains(&other));
        active.remove(&other);
    }

    #[test]
    fn orientation_cancel_runs_job_on_worker_thread() {
        let target = format!("cancel-worker-{}", std::process::id());
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(target.clone());
        let caller_tid = std::thread::current().id();
        let (tx, rx) = std::sync::mpsc::channel();
        tauri::async_runtime::block_on(cancel_orientation_with(target.clone(), move |job| {
            crate::off_main(move || {
                let _ = tx.send(std::thread::current().id());
                job();
            })
        }));
        let worker_tid = rx.recv().expect("worker ran cancel job");
        assert_ne!(worker_tid, caller_tid);
        assert!(!ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&target));
    }

    #[test]
    fn orientation_cancel_falls_back_on_worker_join_error() {
        let target = format!("cancel-fallback-{}", std::process::id());
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(target.clone());
        tauri::async_runtime::block_on(cancel_orientation_with(target.clone(), |_job| async {
            Err("worker panicked".to_string())
        }));
        assert!(!ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&target));
    }
}
