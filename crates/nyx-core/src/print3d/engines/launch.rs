//! Start an engine the way its package needs: an AppImage without FUSE, a
//! Flatpak that sees only the folders it is given, CuraEngine out of its app,
//! and a computer without a screen.

use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::build::refusal;
use super::{headless_switch, EngineId};
use crate::proc_util::{command, no_window};
use crate::runtime_download::system_lib_found;

/// A command that runs `program` with `args`, headless: no console window on
/// Windows, and the engine's own switch for command-line mode comes first.
/// `folder` is the one the engine reads its inputs from and writes to, and
/// unpacks itself into. It runs there too, as some leave a log in the folder
/// they start in.
pub(in crate::print3d) fn command_for<A: AsRef<OsStr>>(
    id: EngineId,
    program: &Path,
    folder: Option<&Path>,
    args: &[A],
) -> Result<Command, String> {
    if let Some(why) = refusal(id, program) {
        return Err(why);
    }
    Ok(assemble(id, program, folder, args))
}

fn assemble<A: AsRef<OsStr>>(
    id: EngineId,
    program: &Path,
    folder: Option<&Path>,
    args: &[A],
) -> Command {
    let mut cmd = launcher(id, program, folder);
    no_window(&mut cmd);
    let args = args.iter().map(AsRef::as_ref);
    match headless_switch(id, program) {
        Some(switch) => cmd.arg(switch).args(args.filter(|a| *a != switch)),
        None => cmd.args(args),
    };
    cmd
}

fn launcher(id: EngineId, program: &Path, folder: Option<&Path>) -> Command {
    // Its exported launcher can't be told to share a folder.
    if let (Some(app), Some(folder)) = (flatpak_app(program), folder) {
        let mut cmd = command("flatpak");
        let mut share = std::ffi::OsString::from("--filesystem=");
        share.push(folder);
        cmd.args(["run", "--die-with-parent"]).arg(share).arg(app);
        cmd.current_dir(folder);
        return cmd;
    }
    let dir = program.parent().unwrap_or(Path::new(""));
    // An AppImage that was unpacked beside its file.
    let unpacked = dir.join("squashfs-root/AppRun");
    let unpacked = unpacked.is_file().then_some(unpacked);
    let mut cmd = command(unpacked.as_deref().unwrap_or(program));
    if let Some(folder) = folder {
        cmd.current_dir(folder);
    }
    if unpacked.is_some() {
        return cmd;
    }
    if id == EngineId::CuraEngine && dir.ancestors().any(|d| d.ends_with("squashfs-root")) {
        // Out of its AppImage it names its loader by a relative path, which
        // only leads to the system's from `/`. Its libraries sit beside it.
        cmd.current_dir("/").env("LD_LIBRARY_PATH", dir);
    }
    if is_appimage(program) && !can_mount_appimages() {
        cmd.env("APPIMAGE_EXTRACT_AND_RUN", "1");
        if let Some(folder) = folder {
            // So a slice that is stopped leaves no unpacked copy behind.
            cmd.env("TMPDIR", folder);
        }
    }
    cmd
}

/// The app id behind an exported Flatpak launcher.
fn flatpak_app(program: &Path) -> Option<&OsStr> {
    program
        .parent()?
        .ends_with("flatpak/exports/bin")
        .then(|| program.file_name())
        .flatten()
}

/// AppImages carry `AI` at byte 8.
pub(super) fn is_appimage(path: &Path) -> bool {
    let mut head = [0u8; 10];
    File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok_and(|()| &head[8..] == b"AI")
}

fn can_mount_appimages() -> bool {
    Path::new("/dev/fuse").exists() && system_lib_found("libfuse.so.2")
}

/// Whether this computer can show a window, and what stands in when it can't.
#[derive(Debug, Clone)]
pub(in crate::print3d) struct Screen {
    pub present: bool,
    /// `xvfb-run`, which gives a program a screen nobody sees.
    pub xvfb: Option<PathBuf>,
}

impl Screen {
    pub(in crate::print3d) fn current() -> Self {
        let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
        let path = std::env::var_os("PATH").unwrap_or_default();
        Self {
            // Only Linux programs run without a screen session.
            present: !cfg!(target_os = "linux") || set("DISPLAY") || set("WAYLAND_DISPLAY"),
            xvfb: std::env::split_paths(&path)
                .map(|dir| dir.join("xvfb-run"))
                .find(|p| p.is_file()),
        }
    }
}

/// `cmd` again, on a screen nobody sees. It stays in one process group, so
/// stopping the slice stops the screen too.
pub(in crate::print3d) fn on_hidden_screen(xvfb: &Path, cmd: &Command) -> Command {
    let mut wrapped = command(xvfb);
    no_window(&mut wrapped);
    wrapped
        .arg("-a")
        .arg(cmd.get_program())
        .args(cmd.get_args());
    for (key, value) in cmd.get_envs() {
        match value {
            Some(value) => wrapped.env(key, value),
            None => wrapped.env_remove(key),
        };
    }
    if let Some(dir) = cmd.get_current_dir() {
        wrapped.current_dir(dir);
    }
    wrapped
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const NONE: &[&str] = &[];

    fn parts(cmd: &Command) -> Vec<String> {
        std::iter::once(cmd.get_program())
            .chain(cmd.get_args())
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_flatpak_is_given_only_the_job_folder() {
        let launcher =
            Path::new("/home/user/.local/share/flatpak/exports/bin/com.prusa3d.PrusaSlicer");
        let cmd = assemble(
            EngineId::PrusaSlicer,
            launcher,
            Some(Path::new("/tmp/job 1")),
            &["--export-gcode"],
        );
        assert_eq!(
            parts(&cmd),
            [
                "flatpak",
                "run",
                "--die-with-parent",
                "--filesystem=/tmp/job 1",
                "com.prusa3d.PrusaSlicer",
                "--export-gcode"
            ]
        );
    }

    #[test]
    fn curaengine_out_of_its_appimage_starts_from_the_root_with_its_libraries() {
        let program = Path::new("/opt/slicers/cura/squashfs-root/CuraEngine");
        let cmd = assemble(EngineId::CuraEngine, program, None, NONE);
        assert_eq!(cmd.get_current_dir(), Some(Path::new("/")));
        let libraries = cmd
            .get_envs()
            .find(|(key, _)| *key == "LD_LIBRARY_PATH")
            .and_then(|(_, value)| value);
        assert_eq!(
            libraries,
            Some(OsStr::new("/opt/slicers/cura/squashfs-root"))
        );
        let installed = assemble(
            EngineId::CuraEngine,
            Path::new("/usr/bin/CuraEngine"),
            None,
            NONE,
        );
        assert_eq!(installed.get_current_dir(), None);
    }

    #[test]
    fn an_appimage_unpacked_beside_its_file_runs_from_there() {
        let dir = crate::print3d::plate::Scratch::new().unwrap();
        let program = dir.0.join("orca-slicer");
        fs::write(&program, "").unwrap();
        fs::create_dir(dir.0.join("squashfs-root")).unwrap();
        let run = dir.0.join("squashfs-root/AppRun");
        fs::write(&run, "").unwrap();
        let cmd = assemble(EngineId::OrcaSlicer, &program, None, NONE);
        assert_eq!(cmd.get_program(), run.as_os_str());
    }

    #[test]
    fn creality_print_always_starts_with_cli_for_help_and_slicing() {
        let program = Path::new("/opt/custom/slicer");
        let help = assemble(EngineId::CrealityPrint, program, None, &["--help"]);
        assert_eq!(parts(&help), ["/opt/custom/slicer", "--cli", "--help"]);
        let job = Path::new("/job");
        let slice = assemble(
            EngineId::CrealityPrint,
            program,
            Some(job),
            &["--slice", "0"],
        );
        assert_eq!(
            parts(&slice),
            ["/opt/custom/slicer", "--cli", "--slice", "0"]
        );
        let again = assemble(
            EngineId::CrealityPrint,
            program,
            Some(job),
            &["--slice", "0", "--cli"],
        );
        assert_eq!(
            parts(&again),
            ["/opt/custom/slicer", "--cli", "--slice", "0"]
        );
        let wrapped = on_hidden_screen(Path::new("xvfb-run"), &slice);
        assert_eq!(
            parts(&wrapped),
            [
                "xvfb-run",
                "-a",
                "/opt/custom/slicer",
                "--cli",
                "--slice",
                "0"
            ]
        );
    }

    #[test]
    fn creality_print_keeps_cli_out_of_an_unpacked_appimage_and_under_another_engine() {
        let dir = crate::print3d::plate::Scratch::new().unwrap();
        let program = dir.0.join("CrealityPrint.AppImage");
        fs::write(&program, "").unwrap();
        fs::create_dir(dir.0.join("squashfs-root")).unwrap();
        fs::write(dir.0.join("squashfs-root/AppRun"), "").unwrap();
        let cmd = assemble(EngineId::CrealityPrint, &program, None, &["--help"]);
        assert_eq!(parts(&cmd)[1..], ["--cli", "--help"]);

        let exe = Path::new(r"C:\Program Files\Creality\CrealityPrint.exe");
        let cmd = assemble(EngineId::OrcaSlicer, exe, None, &["--slice=0"]);
        assert_eq!(parts(&cmd)[1..], ["--cli", "--slice=0"]);

        let orca = assemble(
            EngineId::OrcaSlicer,
            Path::new("orca-slicer.exe"),
            None,
            &["--slice=0"],
        );
        assert_eq!(parts(&orca), ["orca-slicer.exe", "--slice=0"]);
    }

    #[test]
    fn an_older_creality_print_is_never_started() {
        let dir = crate::print3d::plate::Scratch::new().unwrap();
        let program = dir.0.join("CrealityPrint");
        fs::write(&program, b"\0Creality_Print V7.2.1.5476\0").unwrap();
        let why = "Creality Print 7.2.1.5476 can't slice in the background, and Print Lab won't open its window. It needs 7.3.0 or newer. Install Creality Print 8.0.0 or choose OrcaSlicer under Slicer engines in Settings.";
        for id in [EngineId::CrealityPrint, EngineId::OrcaSlicer] {
            assert_eq!(
                command_for(id, &program, None, &["--slice"]).unwrap_err(),
                why
            );
        }
        fs::write(&program, b"\0Creality_Print V7.3.0.6149\0\0").unwrap();
        let cmd = command_for(EngineId::CrealityPrint, &program, None, &["--slice"]).unwrap();
        assert_eq!(parts(&cmd)[1..], ["--cli", "--slice"]);
    }

    #[test]
    fn slicer_starts_use_the_windows_no_window_flag() {
        struct Recorder(Option<u32>);
        impl crate::proc_util::CreationFlags for Recorder {
            fn set_creation_flags(&mut self, flags: u32) {
                self.0 = Some(flags);
            }
        }
        let mut flags = Recorder(None);
        no_window(&mut flags);
        assert_eq!(flags.0, Some(crate::proc_util::CREATE_NO_WINDOW));
        assert_eq!(flags.0, Some(0x0800_0000));
    }

    #[test]
    fn creality_print_cli_always_hides_the_windows_console() {
        // Every Creality spawn goes through assemble → no_window; the GUI is
        // never opened because --cli is first.
        let exe = Path::new(r"C:\Program Files\Creality\Creality Print 8.0\CrealityPrint.exe");
        let cmd = assemble(EngineId::CrealityPrint, exe, None, &["--slice", "0"]);
        assert_eq!(
            parts(&cmd),
            [
                r"C:\Program Files\Creality\Creality Print 8.0\CrealityPrint.exe",
                "--cli",
                "--slice",
                "0"
            ]
        );
        let under_orca = assemble(EngineId::OrcaSlicer, exe, None, &["--help"]);
        assert_eq!(parts(&under_orca)[1], "--cli");
    }

    #[test]
    fn a_hidden_screen_keeps_the_arguments_folder_and_environment() {
        let mut cmd = command("/opt/slicer");
        cmd.args(["--slice", "0"])
            .env("TMPDIR", "/tmp/job")
            .current_dir("/");
        let wrapped = on_hidden_screen(Path::new("/usr/bin/xvfb-run"), &cmd);
        assert_eq!(
            parts(&wrapped),
            ["/usr/bin/xvfb-run", "-a", "/opt/slicer", "--slice", "0"]
        );
        assert_eq!(wrapped.get_current_dir(), Some(Path::new("/")));
        assert!(wrapped
            .get_envs()
            .any(|(k, v)| k == "TMPDIR" && v == Some(OsStr::new("/tmp/job"))));
    }
}
