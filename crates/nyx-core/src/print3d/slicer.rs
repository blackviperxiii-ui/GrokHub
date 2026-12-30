//! Managed, pinned out-of-process OrcaSlicer CLI runner.
//!
//! OrcaSlicer is AGPL-3.0: it is never linked into or bundled with Nyx Agent.
//! Users download the pinned release into `{config}/bin/orcaslicer`, and every
//! slice runs as a separate cancellable subprocess with `--` before input paths.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model_download::{Control, Progress};
use crate::proc_util::{capture_cancellable, CaptureOutcome};
use crate::runtime_download::{Fetch, Outcome, PlatformAsset};
use crate::ssrf::runtime_download_url_ok;
use crate::tool_engine::{Build, Tool};

use super::engines::{launch, EngineId};
use super::threemf::{read_3mf, ThreeMfInfo};

/// Pinned OrcaSlicer release version.
pub const ORCA_VERSION: &str = "v2.5.4";

const STDOUT_CAP: u64 = 1024 * 1024;

/// Managed OrcaSlicer tool definition installed under `{config}/bin/orcaslicer`.
pub const ORCA_SLICER: Tool = Tool {
    name: "orcaslicer",
    version: ORCA_VERSION,
    program: "orca-slicer",
    one_top_folder: true,
    builds: &[
        Build {
            key: "linux-x86_64",
            url: "https://github.com/OrcaSlicer/OrcaSlicer/releases/download/v2.5.4/OrcaSlicer_Linux_AppImage_Ubuntu2404_V2.5.4.AppImage",
            size: 201_214_456,
            sha256: "aea86c5739040cec064a9e39b60ed3ac2eaa9e8955d2f5a72a2dc021cb91f594",
            format: "appimage",
        },
        Build {
            key: "linux-aarch64",
            url: "https://github.com/OrcaSlicer/OrcaSlicer/releases/download/v2.5.4/OrcaSlicer_Linux_AppImage_Ubuntu2404_aarch64_V2.5.4.AppImage",
            size: 196_995_592,
            sha256: "e776090e702561546c2efb37f87de89622e966005c461285238417a09b072ec1",
            format: "appimage",
        },
        Build {
            key: "windows-x86_64",
            url: "https://github.com/OrcaSlicer/OrcaSlicer/releases/download/v2.5.4/OrcaSlicer_Windows_V2.5.4_x64_portable.zip",
            size: 202_134_508,
            sha256: "8378dc73f1915dd7bb7dae8fcb6c660e6e8aa875e47cdc4ba5340d344bebcf2d",
            format: "zip",
        },
        Build {
            key: "windows-aarch64",
            url: "https://github.com/OrcaSlicer/OrcaSlicer/releases/download/v2.5.4/OrcaSlicer_Windows_V2.5.4_arm64_portable.zip",
            size: 184_631_159,
            sha256: "c13b13607daa02bdd0bfb7bd3a339eb5735e88a92214e63c4b6afa5118631fd1",
            format: "zip",
        },
    ],
};

pub fn asset_for(key: &str) -> Option<PlatformAsset> {
    ORCA_SLICER.asset_for(key)
}

pub fn cli_path(config_dir: &Path) -> PathBuf {
    ORCA_SLICER.program_path(config_dir)
}

pub fn installed(config_dir: &Path) -> bool {
    ORCA_SLICER.installed(config_dir)
}

/// Download, verify SHA-256, and install OrcaSlicer for `key`; a no-op once installed.
pub fn download(
    config_dir: &Path,
    key: &str,
    fetch: &dyn Fetch,
    ctl: &Control,
    on: &mut dyn FnMut(Progress),
) -> Result<PathBuf, Outcome> {
    ORCA_SLICER.download(config_dir, key, fetch, ctl, on)
}

/// Check that every pinned build URL is on the HTTPS allowlist with a valid SHA-256.
pub fn validate_builds() -> Result<(), String> {
    for b in ORCA_SLICER.builds {
        runtime_download_url_ok(b.url).map_err(|e| format!("{}: {e}", b.key))?;
        if b.sha256.len() != 64 || !b.sha256.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("{}: sha256 must be 64 hex digits", b.key));
        }
        if ORCA_SLICER
            .asset_for(b.key)
            .and_then(|a| a.archive_format())
            .is_none()
        {
            return Err(format!("{}: unknown format {}", b.key, b.format));
        }
    }
    Ok(())
}

/// Parameters for one headless OrcaSlicer CLI invocation.
#[derive(Debug, Clone)]
pub struct SliceRequest {
    pub inputs: Vec<PathBuf>,
    pub output_3mf: PathBuf,
    pub output_dir: Option<PathBuf>,
    pub machine_profile: Option<PathBuf>,
    pub process_profile: Option<PathBuf>,
    pub filament_profiles: Vec<PathBuf>,
    /// Color changes at set heights, as `--load-custom-gcodes` JSON.
    pub custom_gcodes: Option<PathBuf>,
    /// `0` slices all plates; `1..` slices a single plate.
    pub plate: u32,
    pub arrange: Option<bool>,
    pub orient: Option<bool>,
    pub allow_rotations: Option<bool>,
    pub convert_unit: bool,
    /// Fail on a slicing warning that is otherwise only logged. 2.5 and newer.
    pub strict: bool,
    pub datadir: Option<PathBuf>,
    pub timeout: Duration,
}

impl Default for SliceRequest {
    fn default() -> Self {
        Self {
            inputs: Vec::new(),
            output_3mf: PathBuf::new(),
            output_dir: None,
            machine_profile: None,
            process_profile: None,
            filament_profiles: Vec::new(),
            custom_gcodes: None,
            plate: 0,
            arrange: None,
            orient: None,
            allow_rotations: None,
            convert_unit: false,
            strict: false,
            datadir: None,
            timeout: Duration::from_secs(300),
        }
    }
}

/// Errors returned by [`build_cli_args`] or [`slice_headless`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SliceError {
    InvalidRequest(String),
    /// The program wasn't started, and why.
    Refused(String),
    Cancelled,
    TimedOut,
    SpawnFailed(String),
    Failed {
        detail: String,
    },
    MissingOutput(PathBuf),
    InvalidOutput(String),
}

impl SliceError {
    /// The error with the name of the slicer that ran.
    pub fn from_engine(&self, name: &str) -> String {
        match self {
            Self::InvalidRequest(msg) => format!("invalid slice request: {msg}"),
            Self::Refused(why) => why.clone(),
            Self::Cancelled => "slicing cancelled".into(),
            Self::TimedOut => "slicing timed out".into(),
            Self::SpawnFailed(msg) => format!("failed to launch {name}: {msg}"),
            Self::Failed { detail } => format!("{name} failed: {detail}"),
            Self::MissingOutput(p) => format!("{name} did not create {}", p.display()),
            Self::InvalidOutput(msg) => format!("invalid sliced 3MF output: {msg}"),
        }
    }
}

impl std::fmt::Display for SliceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.from_engine("OrcaSlicer"))
    }
}

impl std::error::Error for SliceError {}

/// Result of a completed headless slice.
#[derive(Debug, Clone, Serialize)]
pub struct SliceResult {
    pub output_3mf: PathBuf,
    pub info: ThreeMfInfo,
    pub result_json: Option<serde_json::Value>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Deserialize)]
struct RawResultJson {
    return_code: Option<i64>,
    error_string: Option<String>,
}

/// The code OrcaSlicer ended with. Its errors are -1 to -102, which Windows can
/// report as an unsigned 32-bit number and Linux and macOS cut to 8 bits.
pub(super) fn signed_exit(code: i64) -> i64 {
    match code {
        0x8000_0000..=0xFFFF_FFFF => code - 0x1_0000_0000,
        154..=255 => code - 256,
        _ => code,
    }
}

/// What a code OrcaSlicer ended with means, for when it says nothing else.
pub(super) fn exit_text(code: i64) -> String {
    let code = signed_exit(code);
    let why = match code {
        -1 => "it couldn't use its working folders",
        -2 => "it didn't take the options it was given",
        -3 => "it couldn't find a file it needs",
        -5 | -17 => "the presets don't fit together",
        -6 => "it couldn't read the model",
        -14 => "it ran out of memory",
        -18 => "the settings have a value it doesn't take",
        -21 => "the models don't fit on the plate",
        -50 => "no model is fully inside the print volume",
        -51 => "the settings don't work for these models",
        -52 => "a model is partly outside the print volume",
        -61 => "a filament can't print on this build plate",
        -62 => "the filaments need temperatures that are too far apart",
        -63 | -64 => "the models are too close to each other",
        -100 => "slicing failed",
        -101 => "the print paths of two models cross",
        -102 => "part of the print is where the printer can't reach",
        _ => return format!("it ended with code {code}"),
    };
    format!("{why} (code {code})")
}

fn join_profile_list(paths: &[&Path], flag: &str) -> Result<String, SliceError> {
    let mut joined = Vec::with_capacity(paths.len());
    for p in paths {
        let s = p
            .to_str()
            .ok_or_else(|| SliceError::InvalidRequest(format!("{flag} path is not valid UTF-8")))?;
        if s.is_empty() {
            return Err(SliceError::InvalidRequest(format!("{flag} path is empty")));
        }
        if s.contains(';') {
            return Err(SliceError::InvalidRequest(format!(
                "{flag} path must not contain ';': {s}"
            )));
        }
        joined.push(s);
    }
    Ok(joined.join(";"))
}

fn resolve_output_dir(req: &SliceRequest) -> Option<PathBuf> {
    req.output_dir.clone().or_else(|| {
        req.output_3mf
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
    })
}

/// Build OrcaSlicer CLI arguments using `--flag=0/1` form and `--` before input files.
pub fn build_cli_args(req: &SliceRequest) -> Result<Vec<OsString>, SliceError> {
    if req.inputs.is_empty() {
        return Err(SliceError::InvalidRequest(
            "at least one input file is required".into(),
        ));
    }
    if req.output_3mf.as_os_str().is_empty() {
        return Err(SliceError::InvalidRequest(
            "output_3mf path is empty".into(),
        ));
    }
    let mut args = vec![OsString::from(format!("--slice={}", req.plate))];
    if let Some(arrange) = req.arrange {
        args.push(OsString::from(format!("--arrange={}", u8::from(arrange))));
    }
    if let Some(orient) = req.orient {
        args.push(OsString::from(format!("--orient={}", u8::from(orient))));
    }
    if req.convert_unit {
        args.push(OsString::from("--convert-unit"));
    }
    if req.strict {
        args.push(OsString::from("--strict"));
    }
    if let Some(allow_rot) = req.allow_rotations {
        args.push(OsString::from(format!(
            "--allow-rotations={}",
            u8::from(allow_rot)
        )));
    }
    if let Some(datadir) = &req.datadir {
        args.push(OsString::from("--datadir"));
        args.push(datadir.as_os_str().to_os_string());
    }
    let mut settings: Vec<&Path> = Vec::new();
    if let Some(machine) = req.machine_profile.as_deref() {
        settings.push(machine);
    }
    if let Some(process) = req.process_profile.as_deref() {
        settings.push(process);
    }
    if !settings.is_empty() {
        args.push(OsString::from("--load-settings"));
        args.push(OsString::from(join_profile_list(
            &settings,
            "--load-settings",
        )?));
    }
    if !req.filament_profiles.is_empty() {
        let fil_refs: Vec<&Path> = req.filament_profiles.iter().map(PathBuf::as_path).collect();
        args.push(OsString::from("--load-filaments"));
        args.push(OsString::from(join_profile_list(
            &fil_refs,
            "--load-filaments",
        )?));
    }
    if let Some(path) = &req.custom_gcodes {
        args.push(OsString::from("--load-custom-gcodes"));
        args.push(path.as_os_str().to_os_string());
    }
    let out_dir = resolve_output_dir(req);
    if let Some(dir) = &out_dir {
        args.push(OsString::from("--outputdir"));
        args.push(dir.as_os_str().to_os_string());
    }
    // OrcaSlicer joins `--export-3mf` relative to `--outputdir` when given a bare filename.
    let export_arg = if out_dir.is_some() {
        req.output_3mf
            .file_name()
            .map(OsString::from)
            .unwrap_or_else(|| req.output_3mf.as_os_str().to_os_string())
    } else {
        req.output_3mf.as_os_str().to_os_string()
    };
    args.push(OsString::from("--export-3mf"));
    args.push(export_arg);
    args.push(OsString::from("--"));
    for input in &req.inputs {
        args.push(input.as_os_str().to_os_string());
    }
    Ok(args)
}

/// Build `--export-stls` args. OrcaSlicer CLI has no plane-cut action.
pub fn export_stls_args(input: &Path, output_dir: &Path) -> Result<Vec<OsString>, SliceError> {
    if input.as_os_str().is_empty() {
        return Err(SliceError::InvalidRequest("input path is empty".into()));
    }
    if output_dir.as_os_str().is_empty() {
        return Err(SliceError::InvalidRequest("output dir is empty".into()));
    }
    Ok(vec![
        OsString::from("--export-stls"),
        output_dir.as_os_str().to_os_string(),
        OsString::from("--"),
        input.as_os_str().to_os_string(),
    ])
}

/// Export each object in a multi-object model as its own STL, out of process.
pub fn export_stls(
    binary: &Path,
    input: &Path,
    output_dir: &Path,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<PathBuf>, SliceError> {
    fs::create_dir_all(output_dir)
        .map_err(|e| SliceError::InvalidRequest(format!("create outputdir: {e}")))?;
    let args = export_stls_args(input, output_dir)?;
    let mut cmd = launch::command_for(EngineId::OrcaSlicer, binary, None, &args)
        .map_err(SliceError::Refused)?;
    let captured = match capture_cancellable(&mut cmd, timeout, STDOUT_CAP, cancelled) {
        CaptureOutcome::Completed(c) => c,
        CaptureOutcome::Cancelled => return Err(SliceError::Cancelled),
        CaptureOutcome::TimedOut => return Err(SliceError::TimedOut),
        CaptureOutcome::SpawnFailed(msg) => return Err(SliceError::SpawnFailed(msg)),
    };
    if !captured.success {
        return Err(SliceError::Failed {
            detail: captured.stderr,
        });
    }
    let mut parts = Vec::new();
    let entries = fs::read_dir(output_dir)
        .map_err(|e| SliceError::InvalidOutput(format!("read export dir: {e}")))?;
    for entry in entries {
        let entry = entry.map_err(|e| SliceError::InvalidOutput(e.to_string()))?;
        let path = entry.path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("stl"))
        {
            parts.push(path);
        }
    }
    parts.sort();
    if parts.len() < 2 {
        return Err(SliceError::InvalidOutput(
            "OrcaSlicer export produced fewer than two STL parts".into(),
        ));
    }
    Ok(parts)
}

/// A preparation action that exports a model without slicing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlateOperation {
    Save,
    Orient,
    Arrange,
    ConvertUnit,
}

fn preparation_request(req: &SliceRequest, operation: PlateOperation) -> SliceRequest {
    SliceRequest {
        strict: false,
        arrange: Some(operation == PlateOperation::Arrange),
        orient: Some(operation == PlateOperation::Orient),
        convert_unit: operation == PlateOperation::ConvertUnit,
        ..req.clone()
    }
}

/// Arguments that orient, arrange or convert a model and export it as 3MF.
pub fn build_prepare_args(
    req: &SliceRequest,
    operation: PlateOperation,
) -> Result<Vec<OsString>, SliceError> {
    if operation == PlateOperation::Save {
        return Err(SliceError::InvalidRequest(
            "saving a manual transform does not run OrcaSlicer".into(),
        ));
    }
    let mut args = build_cli_args(&preparation_request(req, operation))?;
    args.remove(0); // Export the prepared model without slicing it.
    Ok(args)
}

/// Run OrcaSlicer on copies of the inputs and write a new, unsliced 3MF.
pub fn prepare_copy(
    binary: &Path,
    req: &SliceRequest,
    operation: PlateOperation,
    cancelled: impl Fn() -> bool,
) -> Result<SliceResult, SliceError> {
    build_prepare_args(req, operation)?;
    let out_dir = resolve_output_dir(req);
    let output = match (&out_dir, req.output_3mf.is_relative()) {
        (Some(dir), true) => dir.join(
            req.output_3mf
                .file_name()
                .unwrap_or(req.output_3mf.as_os_str()),
        ),
        _ => req.output_3mf.clone(),
    };
    if fs::symlink_metadata(&output).is_ok() {
        return Err(SliceError::InvalidRequest(
            "the prepared copy needs a new output file".into(),
        ));
    }
    let scratch = super::plate::Scratch::new().map_err(SliceError::InvalidRequest)?;
    let mut prepared = preparation_request(req, operation);
    prepared.inputs.clear();
    for (i, input) in req.inputs.iter().enumerate() {
        let ext = input
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "stl" | "3mf" | "obj") {
            return Err(SliceError::InvalidRequest(format!(
                "OrcaSlicer preparation does not read this file: {}",
                input.display()
            )));
        }
        let dir = scratch.0.join((i + 1).to_string());
        fs::create_dir(&dir)
            .map_err(|e| SliceError::InvalidRequest(format!("create input copy: {e}")))?;
        let copy = dir.join(input.file_name().unwrap_or_default());
        fs::copy(input, &copy)
            .map_err(|e| SliceError::InvalidRequest(format!("copy input: {e}")))?;
        prepared.inputs.push(copy);
    }
    let args = build_prepare_args(&prepared, operation)?;
    run_cli(binary, &prepared, args, cancelled)
}

/// Run OrcaSlicer CLI strictly out-of-process with cooperative cancellation.
pub fn slice_headless(
    binary: &Path,
    req: &SliceRequest,
    cancelled: impl Fn() -> bool,
) -> Result<SliceResult, SliceError> {
    let args = build_cli_args(req)?;
    run_cli(binary, req, args, cancelled)
}

fn run_cli(
    binary: &Path,
    req: &SliceRequest,
    args: Vec<OsString>,
    cancelled: impl Fn() -> bool,
) -> Result<SliceResult, SliceError> {
    let out_dir = resolve_output_dir(req);
    if let Some(dir) = &out_dir {
        fs::create_dir_all(dir)
            .map_err(|e| SliceError::InvalidRequest(format!("create outputdir: {e}")))?;
    }
    let resolved_out = match (&out_dir, req.output_3mf.is_relative()) {
        (Some(dir), true) => dir.join(
            req.output_3mf
                .file_name()
                .unwrap_or(req.output_3mf.as_os_str()),
        ),
        _ => req.output_3mf.clone(),
    };

    let mut cmd = launch::command_for(EngineId::OrcaSlicer, binary, None, &args)
        .map_err(SliceError::Refused)?;

    let captured = match capture_cancellable(&mut cmd, req.timeout, STDOUT_CAP, cancelled) {
        CaptureOutcome::Completed(c) => c,
        CaptureOutcome::Cancelled => return Err(SliceError::Cancelled),
        CaptureOutcome::TimedOut => return Err(SliceError::TimedOut),
        CaptureOutcome::SpawnFailed(msg) => return Err(SliceError::SpawnFailed(msg)),
    };

    let result_json = out_dir
        .as_ref()
        .map(|d| d.join("result.json"))
        .filter(|p| p.is_file())
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());

    // It can end well after an error, and then only its result file says so.
    let result = result_json
        .as_ref()
        .and_then(|v| serde_json::from_value::<RawResultJson>(v.clone()).ok());
    let failed = result.as_ref().and_then(|r| r.return_code).unwrap_or(0) != 0;
    if !captured.success || failed {
        let from_json = result.and_then(|r| {
            r.error_string
                .filter(|s| !s.is_empty())
                .or_else(|| r.return_code.filter(|c| *c != 0).map(exit_text))
        });
        let detail = from_json
            .or_else(|| {
                (!captured.stderr.trim().is_empty()).then(|| captured.stderr.trim().to_string())
            })
            .or_else(|| {
                (!captured.stdout.trim().is_empty()).then(|| captured.stdout.trim().to_string())
            })
            .or_else(|| captured.code.map(|c| exit_text(c.into())))
            .unwrap_or_else(|| "it crashed".into());
        return Err(SliceError::Failed { detail });
    }

    if !resolved_out.is_file() {
        return Err(SliceError::MissingOutput(resolved_out));
    }
    let info = read_3mf(&resolved_out).map_err(SliceError::InvalidOutput)?;

    Ok(SliceResult {
        output_3mf: resolved_out,
        info,
        result_json,
        stdout: captured.stdout,
        stderr: captured.stderr,
    })
}

/// Slice only a mesh that passed the mandatory repair gate ([`super::cad::RepairedMesh`]).
/// Refuses tampered files or requests referencing any other unverified input path.
pub fn slice_repaired(
    binary: &Path,
    repaired: &super::cad::RepairedMesh,
    req: &SliceRequest,
    cancelled: impl Fn() -> bool,
) -> Result<SliceResult, SliceError> {
    repaired
        .verify_intact()
        .map_err(|e| SliceError::InvalidRequest(format!("mandatory repair gate: {e}")))?;
    if req.inputs.is_empty() {
        return Err(SliceError::InvalidRequest(
            "mandatory repair gate: SliceRequest has no inputs".into(),
        ));
    }
    let expected_canon = fs::canonicalize(repaired.repaired_path()).ok();
    for input in &req.inputs {
        let exact = input == repaired.repaired_path();
        let canon = match (&expected_canon, fs::canonicalize(input).ok()) {
            (Some(a), Some(b)) => a == &b,
            _ => false,
        };
        if !exact && !canon {
            return Err(SliceError::InvalidRequest(format!(
                "mandatory repair gate: input `{}` does not match verified repaired mesh `{}`",
                input.display(),
                repaired.repaired_path().display()
            )));
        }
    }
    slice_headless(binary, req, cancelled)
}
