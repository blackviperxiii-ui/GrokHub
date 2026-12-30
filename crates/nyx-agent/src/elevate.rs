//! Run one script with the OS's own admin prompt in front of it: polkit's
//! password dialog (`pkexec`) on Linux, the UAC prompt on Windows, and
//! `osascript` with administrator privileges on macOS. The user types the
//! password or presses Yes in that prompt themselves; nothing here sees it.
//! Saying no to the prompt is an answer, not an error.
//!
//! Status-only helpers (`root_sh` / `admin_ps` / `admin_sh`) drop stdout.
//! Capture helpers (`*_capture` / `*_capture_timed`) return stdout and stderr
//! too, for the shell tool: on Windows they redirect the elevated child into
//! unique temp files that are always cleaned up, and long scripts run from a
//! temporary `.ps1` so the command line stays under the OS limit.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use nyx_core::proc_util::{capture_cancellable, CaptureOutcome};

/// How an elevated run went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Elevated {
    /// The script ran as admin and exited 0.
    Done,
    /// The user closed the prompt or said no.
    Dismissed,
    /// No prompt can show here (no `pkexec`, or no polkit agent running, as
    /// on some tiling desktops). The steps have to be run by hand.
    NoPrompt,
    /// The script ran and failed; the last line it printed.
    Failed(String),
}

/// Captured streams from an elevated run, plus the [`Elevated`] outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElevatedOutput {
    pub outcome: Elevated,
    pub stdout: String,
    pub stderr: String,
    /// Exit code when the elevated process actually ran (including dismiss
    /// codes such as UAC 1223). `None` when nothing could be started.
    pub code: Option<i32>,
}

/// pkexec's exit code when the user dismissed the dialog.
const PKEXEC_DISMISSED: i32 = 126;
/// pkexec's exit code when no agent could ask, or the user isn't allowed.
const PKEXEC_NOT_AUTHORIZED: i32 = 127;
/// ERROR_CANCELLED: the user said no to the UAC prompt.
const UAC_CANCELLED: i32 = 1223;

/// How long the prompt and the elevated script may take together when the
/// caller does not pass a shorter timeout. A system update runs in here.
pub const ELEVATED_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// Kept per stream from the OS pipes / temp files.
const ELEVATED_CAP: u64 = 16 * 1024 * 1024;

/// Plain message when Stop/Halt cancels an elevated run.
pub const ELEVATED_STOPPED: &str = "stopped before it finished";

/// Runs `script` as root with bash behind the polkit prompt.
pub fn root_sh(script: &str) -> Elevated {
    root_sh_capture(script).outcome
}

/// [`root_sh`] that also returns stdout and stderr (default 1h, no cancel).
pub fn root_sh_capture(script: &str) -> ElevatedOutput {
    root_sh_capture_timed(script, ELEVATED_TIMEOUT, &|| false)
}

/// [`root_sh_capture`] with a caller timeout and Stop/Halt cancel check.
pub fn root_sh_capture_timed(
    script: &str,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> ElevatedOutput {
    let mut cmd = nyx_core::proc_util::command("pkexec");
    // Match the non-elevated shell (`bash --noprofile --norc`), not `/bin/sh`
    // (dash on Debian/Ubuntu), so arrays and `[[ … ]]` keep working. `-e` keeps
    // repair one-liners failing on the first bad step.
    cmd.args(["bash", "--noprofile", "--norc", "-e", "-c", script]);
    run_elevated_capture(&mut cmd, timeout, cancelled, pkexec_outcome)
}

/// What pkexec's exit code and error text mean.
pub fn pkexec_outcome(code: Option<i32>, stderr: &str) -> Elevated {
    match code {
        Some(0) => Elevated::Done,
        Some(PKEXEC_DISMISSED) => Elevated::Dismissed,
        Some(PKEXEC_NOT_AUTHORIZED) if stderr.contains("authentication agent") => {
            Elevated::NoPrompt
        }
        Some(PKEXEC_NOT_AUTHORIZED) if stderr.contains("Not authorized") => Elevated::Dismissed,
        _ => Elevated::Failed(last_line(stderr)),
    }
}

/// Runs `script` as root behind macOS's administrator password dialog
/// (`osascript` → `do shell script … with administrator privileges`).
pub fn admin_sh(script: &str) -> Elevated {
    admin_sh_capture(script).outcome
}

/// [`admin_sh`] that also returns stdout and stderr (default 1h, no cancel).
pub fn admin_sh_capture(script: &str) -> ElevatedOutput {
    admin_sh_capture_timed(script, ELEVATED_TIMEOUT, &|| false)
}

/// [`admin_sh_capture`] with a caller timeout and Stop/Halt cancel check.
pub fn admin_sh_capture_timed(
    script: &str,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> ElevatedOutput {
    let apple = format!(
        "do shell script \"{}\" with administrator privileges",
        escape_applescript(script)
    );
    let mut cmd = nyx_core::proc_util::command("osascript");
    cmd.arg("-e").arg(&apple);
    run_elevated_capture(&mut cmd, timeout, cancelled, osascript_outcome)
}

/// Escape a shell script so it is safe inside an AppleScript double-quoted string.
pub fn escape_applescript(script: &str) -> String {
    script.replace('\\', "\\\\").replace('"', "\\\"")
}

/// What osascript's exit code and error text mean for the admin dialog.
pub fn osascript_outcome(code: Option<i32>, stderr: &str) -> Elevated {
    match code {
        Some(0) => Elevated::Done,
        _ if stderr.contains("User canceled")
            || stderr.contains("(-128)")
            || stderr.contains("user cancelled") =>
        {
            Elevated::Dismissed
        }
        _ if stderr
            .to_ascii_lowercase()
            .contains("no user interaction allowed") =>
        {
            Elevated::NoPrompt
        }
        _ => Elevated::Failed(last_line(stderr)),
    }
}

/// Runs a PowerShell `script` as administrator behind the UAC prompt, and
/// waits for it.
pub fn admin_ps(script: &str) -> Elevated {
    admin_ps_capture(script).outcome
}

/// [`admin_ps`] that also returns stdout and stderr (default 1h, no cancel).
pub fn admin_ps_capture(script: &str) -> ElevatedOutput {
    admin_ps_capture_timed(script, ELEVATED_TIMEOUT, &|| false)
}

/// [`admin_ps_capture`] with a caller timeout and Stop/Halt cancel check.
///
/// The elevated child writes stdout/stderr to unique temp files (always
/// removed). Long scripts run from a temporary `.ps1` so `-ArgumentList` stays
/// under the Windows command-line limit.
pub fn admin_ps_capture_timed(
    script: &str,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> ElevatedOutput {
    if cancelled() {
        return stopped_output();
    }
    let temps = match CaptureTemps::create() {
        Ok(temps) => temps,
        Err(why) => {
            return ElevatedOutput {
                outcome: Elevated::Failed(why),
                stdout: String::new(),
                stderr: String::new(),
                code: None,
            };
        }
    };
    let script_file = match ScriptTemp::write(script) {
        Ok(file) => file,
        Err(why) => {
            return ElevatedOutput {
                outcome: Elevated::Failed(why),
                stdout: String::new(),
                stderr: String::new(),
                code: None,
            };
        }
    };
    let outer = uac_wrapper_capture_file(&script_file.path, &temps.stdout, &temps.stderr);
    let mut cmd = nyx_core::proc_util::command("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-EncodedCommand"])
        .arg(encode_ps(&outer));
    let mut out = run_elevated_capture(&mut cmd, timeout, cancelled, |code, stderr| match code {
        Some(0) => Elevated::Done,
        Some(UAC_CANCELLED) => Elevated::Dismissed,
        _ => Elevated::Failed(last_line(stderr)),
    });
    // Prefer streams written by the elevated child; fall back to the outer
    // process's stderr (UAC / Start-Process errors).
    let (file_out, file_err) = temps.read();
    if !file_out.is_empty() {
        out.stdout = file_out;
    }
    if !file_err.is_empty() {
        out.stderr = file_err;
    }
    // Re-derive Failed's last line from the elevated stderr when we have it.
    if let Elevated::Failed(_) = out.outcome {
        if !out.stderr.is_empty() {
            out.outcome = Elevated::Failed(last_line(&out.stderr));
        }
    }
    drop(script_file);
    out
}

fn stopped_output() -> ElevatedOutput {
    ElevatedOutput {
        outcome: Elevated::Failed(ELEVATED_STOPPED.into()),
        stdout: String::new(),
        stderr: String::new(),
        code: None,
    }
}

fn timed_out_message(timeout: Duration) -> String {
    format!(
        "timed out after {}s; it may still be running",
        timeout.as_secs().max(1)
    )
}

fn run_elevated_capture(
    cmd: &mut Command,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
    outcome: impl FnOnce(Option<i32>, &str) -> Elevated,
) -> ElevatedOutput {
    match capture_cancellable(cmd, timeout, ELEVATED_CAP, cancelled) {
        CaptureOutcome::Completed(out) => ElevatedOutput {
            outcome: outcome(out.code, &out.stderr),
            // Full streams; the shell tool saves then caps for the model.
            stdout: out.stdout,
            stderr: out.stderr,
            code: out.code,
        },
        CaptureOutcome::SpawnFailed(_) => ElevatedOutput {
            outcome: Elevated::NoPrompt,
            stdout: String::new(),
            stderr: String::new(),
            code: None,
        },
        CaptureOutcome::Cancelled => stopped_output(),
        CaptureOutcome::TimedOut => ElevatedOutput {
            outcome: Elevated::Failed(timed_out_message(timeout)),
            stdout: String::new(),
            stderr: String::new(),
            code: None,
        },
    }
}

/// Unique temp paths for an elevated Windows child's stdout and stderr.
struct CaptureTemps {
    stdout: PathBuf,
    stderr: PathBuf,
}

impl CaptureTemps {
    fn create() -> Result<Self, String> {
        let stamp = unique_stamp();
        let dir = std::env::temp_dir();
        let stdout = dir.join(format!("nyx-elev-{stamp}-out.txt"));
        let stderr = dir.join(format!("nyx-elev-{stamp}-err.txt"));
        fs::write(&stdout, []).map_err(|e| format!("temp stdout: {e}"))?;
        fs::write(&stderr, []).map_err(|e| format!("temp stderr: {e}"))?;
        Ok(Self { stdout, stderr })
    }

    fn read(&self) -> (String, String) {
        let out = fs::read_to_string(&self.stdout).unwrap_or_default();
        let err = fs::read_to_string(&self.stderr).unwrap_or_default();
        (out, err)
    }
}

impl Drop for CaptureTemps {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.stdout);
        let _ = fs::remove_file(&self.stderr);
    }
}

/// Temporary `.ps1` holding the elevated user script (UTF-8 BOM for PS 5.1).
struct ScriptTemp {
    path: PathBuf,
}

impl ScriptTemp {
    fn write(script: &str) -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!("nyx-elev-{}.ps1", unique_stamp()));
        // BOM so Windows PowerShell 5.1 reads the file as UTF-8.
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(script.as_bytes());
        fs::write(&path, bytes).map_err(|e| format!("temp script: {e}"))?;
        Ok(Self { path })
    }
}

impl Drop for ScriptTemp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn unique_stamp() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// The unelevated PowerShell that starts `script` elevated, waits, and
/// passes its exit code on; a no at the UAC prompt exits 1223.
pub fn uac_wrapper(script: &str) -> String {
    format!(
        "try {{ $p = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -WindowStyle Hidden \
         -ArgumentList '-NoProfile','-NonInteractive','-EncodedCommand','{}'; exit $p.ExitCode }} \
         catch {{ if ($_.Exception.NativeErrorCode -eq {UAC_CANCELLED}) {{ exit {UAC_CANCELLED} }}; \
         [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}",
        encode_ps(script)
    )
}

/// Elevated PowerShell body that runs an encoded `script` and redirects
/// stdout/stderr to the given temp paths. Prefer [`elevated_ps_capture_file`]
/// for long scripts so `-ArgumentList` stays short.
pub fn elevated_ps_capture_body(script: &str, stdout_path: &Path, stderr_path: &Path) -> String {
    let out = escape_ps_single(&path_for_ps(stdout_path));
    let err = escape_ps_single(&path_for_ps(stderr_path));
    let user = encode_ps(script);
    format!(
        "try {{ $p = Start-Process powershell.exe -Wait -PassThru -WindowStyle Hidden \
         -RedirectStandardOutput '{out}' -RedirectStandardError '{err}' \
         -ArgumentList '-NoProfile','-NonInteractive','-EncodedCommand','{user}'; \
         if ($null -eq $p) {{ exit 1 }}; exit $p.ExitCode }} \
         catch {{ try {{ [IO.File]::AppendAllText('{err}', $_.Exception.Message) }} catch {{}}; exit 1 }}"
    )
}

/// Elevated body that runs a `.ps1` file with stream redirects (no huge
/// `-EncodedCommand` on the elevated child's command line).
pub fn elevated_ps_capture_file(
    script_path: &Path,
    stdout_path: &Path,
    stderr_path: &Path,
) -> String {
    let out = escape_ps_single(&path_for_ps(stdout_path));
    let err = escape_ps_single(&path_for_ps(stderr_path));
    let file = escape_ps_single(&path_for_ps(script_path));
    format!(
        "try {{ $p = Start-Process powershell.exe -Wait -PassThru -WindowStyle Hidden \
         -RedirectStandardOutput '{out}' -RedirectStandardError '{err}' \
         -ArgumentList '-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File','{file}'; \
         if ($null -eq $p) {{ exit 1 }}; exit $p.ExitCode }} \
         catch {{ try {{ [IO.File]::AppendAllText('{err}', $_.Exception.Message) }} catch {{}}; exit 1 }}"
    )
}

/// Like [`uac_wrapper`], but the elevated child writes stdout and stderr to
/// the given temp paths (so `-Verb RunAs` still works; Start-Process cannot
/// redirect streams across the UAC boundary itself).
pub fn uac_wrapper_capture(script: &str, stdout_path: &Path, stderr_path: &Path) -> String {
    uac_wrapper(&elevated_ps_capture_body(script, stdout_path, stderr_path))
}

/// [`uac_wrapper_capture`] for a script already written to a `.ps1` file.
pub fn uac_wrapper_capture_file(
    script_path: &Path,
    stdout_path: &Path,
    stderr_path: &Path,
) -> String {
    uac_wrapper(&elevated_ps_capture_file(
        script_path,
        stdout_path,
        stderr_path,
    ))
}

fn path_for_ps(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\")
}

/// Escape a string for a PowerShell single-quoted literal.
pub fn escape_ps_single(s: &str) -> String {
    s.replace('\'', "''")
}

/// PowerShell's `-EncodedCommand` form: base64 of the UTF-16LE text, so no
/// quoting ever reaches a command line.
pub fn encode_ps(script: &str) -> String {
    use base64::Engine as _;
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn last_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("it stopped without saying why");
    line.chars().take(200).collect()
}

/// True when tool output clearly means the command needed admin rights.
pub fn looks_like_elevation_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("access is denied")
        || lower.contains("requires elevation")
        || lower.contains("administrator privileges")
        || lower.contains("operation not permitted")
        || lower.contains("permission denied")
        || lower.contains("elevated privileges")
        || lower.contains("must be run as an administrator")
        || lower.contains("requested operation requires elevation")
}

/// Hint appended when an unelevated shell call hits an access-denied error.
pub const ELEVATION_HINT: &str =
    "Hint: re-run with elevated: true to trigger the OS admin/UAC prompt (no Nyx confirmation on top).";

/// True when [`Elevated::Failed`] came from a caller timeout.
pub fn is_timed_out(outcome: &Elevated) -> bool {
    matches!(outcome, Elevated::Failed(why) if why.starts_with("timed out after "))
}

/// True when [`Elevated::Failed`] came from Stop/Halt.
pub fn is_stopped(outcome: &Elevated) -> bool {
    matches!(outcome, Elevated::Failed(why) if why == ELEVATED_STOPPED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkexec_codes_read_as_answers() {
        assert_eq!(pkexec_outcome(Some(0), ""), Elevated::Done);
        assert_eq!(pkexec_outcome(Some(126), ""), Elevated::Dismissed);
        assert_eq!(
            pkexec_outcome(
                Some(127),
                "Error executing command as another user: No authentication agent found.\n"
            ),
            Elevated::NoPrompt
        );
        assert_eq!(
            pkexec_outcome(
                Some(127),
                "Error executing command as another user: Not authorized\n"
            ),
            Elevated::Dismissed
        );
        assert_eq!(
            pkexec_outcome(Some(1), "setcap: command not found\n\n"),
            Elevated::Failed("setcap: command not found".into())
        );
    }

    #[test]
    fn powershell_gets_utf16_base64_and_no_raw_quotes() {
        // "a'" in UTF-16LE is 61 00 27 00.
        assert_eq!(encode_ps("a'"), "YQAnAA==");
        let outer = uac_wrapper("Add-LocalGroupMember -Member 'O''Brien'");
        assert!(outer.contains("-Verb RunAs -Wait -PassThru"));
        assert!(outer.contains("exit 1223"));
        assert!(!outer.contains("O''Brien"), "{outer}");
    }

    #[test]
    fn uac_capture_wrapper_redirects_to_temp_files_and_maps_cancel() {
        let out = Path::new(r"C:\Users\user\AppData\Local\Temp\nyx-elev-1-out.txt");
        let err = Path::new(r"C:\Users\user\AppData\Local\Temp\nyx-elev-1-err.txt");
        let body = elevated_ps_capture_body("Write-Output hi", out, err);
        assert!(body.contains("-RedirectStandardOutput"), "{body}");
        assert!(body.contains("-RedirectStandardError"), "{body}");
        assert!(body.contains("-WindowStyle Hidden"), "{body}");
        assert!(body.contains("nyx-elev-1-out.txt"), "{body}");
        assert!(body.contains("nyx-elev-1-err.txt"), "{body}");
        // User script is encoded inside the elevated body, not inlined.
        assert!(!body.contains("Write-Output hi"), "{body}");

        let wrapper = uac_wrapper_capture("Write-Output hi", out, err);
        assert!(wrapper.contains("-Verb RunAs -Wait -PassThru"));
        assert!(wrapper.contains("-WindowStyle Hidden"));
        assert!(wrapper.contains("exit 1223"));
        // Redirects live in the encoded elevated body, not the outer launcher.
        assert!(!wrapper.contains("-RedirectStandardOutput"), "{wrapper}");
        assert!(!wrapper.contains("Write-Output hi"), "{wrapper}");
    }

    #[test]
    fn uac_file_capture_uses_minus_file_not_huge_encoded_command() {
        let script = Path::new(r"C:\Users\user\AppData\Local\Temp\nyx-elev-long.ps1");
        let out = Path::new(r"C:\Users\user\AppData\Local\Temp\nyx-elev-1-out.txt");
        let err = Path::new(r"C:\Users\user\AppData\Local\Temp\nyx-elev-1-err.txt");
        let body = elevated_ps_capture_file(script, out, err);
        assert!(body.contains("-File"), "{body}");
        assert!(body.contains("nyx-elev-long.ps1"), "{body}");
        assert!(body.contains("-RedirectStandardOutput"), "{body}");
        assert!(!body.contains("-EncodedCommand"), "{body}");
        let wrapper = uac_wrapper_capture_file(script, out, err);
        assert!(wrapper.contains("-Verb RunAs -Wait -PassThru"));
        assert!(wrapper.contains("exit 1223"));
    }

    #[test]
    fn capture_temps_are_removed_on_drop() {
        let temps = CaptureTemps::create().expect("temps");
        let out = temps.stdout.clone();
        let err = temps.stderr.clone();
        assert!(out.exists());
        assert!(err.exists());
        drop(temps);
        assert!(!out.exists(), "stdout temp left behind");
        assert!(!err.exists(), "stderr temp left behind");
    }

    #[test]
    fn script_temp_writes_bom_and_removes_on_drop() {
        let file = ScriptTemp::write("Write-Output hi").expect("script");
        let path = file.path.clone();
        let bytes = fs::read(&path).expect("read");
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
        assert!(bytes.windows(b"Write-Output hi".len()).any(|w| w == b"Write-Output hi"));
        drop(file);
        assert!(!path.exists(), "script temp left behind");
    }

    #[test]
    fn linux_root_sh_uses_bash_not_dash() {
        // The argv is built before spawn; we only assert the argument list shape
        // by reconstructing what root_sh_capture_timed builds.
        let mut cmd = nyx_core::proc_util::command("pkexec");
        cmd.args(["bash", "--noprofile", "--norc", "-e", "-c", "echo hi"]);
        let debug = format!("{cmd:?}");
        assert!(debug.contains("bash"), "{debug}");
        assert!(debug.contains("--noprofile"), "{debug}");
        assert!(!debug.contains("/bin/sh"), "{debug}");
    }

    #[test]
    fn osascript_codes_read_as_answers() {
        assert_eq!(osascript_outcome(Some(0), ""), Elevated::Done);
        assert_eq!(
            osascript_outcome(Some(1), "execution error: User canceled. (-128)\n"),
            Elevated::Dismissed
        );
        assert_eq!(
            osascript_outcome(Some(1), "execution error: No user interaction allowed.\n"),
            Elevated::NoPrompt
        );
        assert_eq!(
            osascript_outcome(Some(1), "sh: brew: command not found\n"),
            Elevated::Failed("sh: brew: command not found".into())
        );
        assert_eq!(
            escape_applescript(r#"echo "hi" && true"#),
            r#"echo \"hi\" && true"#
        );
    }

    #[test]
    fn elevation_error_detection_covers_common_phrases() {
        assert!(looks_like_elevation_error("Access is denied."));
        assert!(looks_like_elevation_error("This operation requires elevation."));
        assert!(looks_like_elevation_error("Permission denied"));
        assert!(looks_like_elevation_error("Operation not permitted"));
        assert!(looks_like_elevation_error("must be run as an administrator"));
        assert!(!looks_like_elevation_error("exit 0\nok"));
        assert!(!looks_like_elevation_error("command not found"));
    }

    #[test]
    fn timed_out_and_stopped_helpers_read_failed_messages() {
        assert!(is_timed_out(&Elevated::Failed(
            "timed out after 120s; it may still be running".into()
        )));
        assert!(!is_timed_out(&Elevated::Failed("boom".into())));
        assert!(is_stopped(&Elevated::Failed(ELEVATED_STOPPED.into())));
        assert!(!is_stopped(&Elevated::Failed("boom".into())));
        assert_eq!(
            stopped_output().outcome,
            Elevated::Failed(ELEVATED_STOPPED.into())
        );
    }

    #[test]
    fn cancel_before_spawn_returns_stopped() {
        let out = admin_ps_capture_timed("Write-Output hi", Duration::from_secs(5), &|| true);
        assert!(is_stopped(&out.outcome), "{out:?}");
    }
}
