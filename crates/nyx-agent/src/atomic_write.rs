//! Replace a file whole or not at all: the bytes go to a temp file in the
//! same folder, reach the disk, and are renamed over the target. A crash or a
//! full disk leaves the old file or the new one, never a cut one.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static SEQ: AtomicU64 = AtomicU64::new(0);

/// Write `bytes` to `path`, through a symlink to the file it names. The
/// folder must exist and take new files. On Unix a file already there keeps
/// its mode (and its owner, when the user may set it); on Windows it takes the
/// folder's access rules. Another hard link to it keeps the old bytes. A file
/// that can't be written to is refused, as an in-place write would refuse it:
/// a rename alone would replace a read-only file or a device.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let target = crate::tools::canonical_prefix(path);
    let old = match fs::metadata(&target) {
        Ok(meta) if !meta.is_file() => return Err(io::Error::other("not a regular file")),
        Ok(meta) => {
            OpenOptions::new().write(true).open(&target)?;
            Some(meta)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => return Err(err),
    };
    let (file, tmp) = create_beside(&target, old.is_some())?;
    fill(file, bytes, old.as_ref())
        .and_then(|()| rename_over(&tmp, &target))
        .inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })
}

/// A new temp file in `target`'s folder. `private` keeps it to this user
/// until it gets the old file's permissions.
fn create_beside(target: &Path, private: bool) -> io::Result<(File, PathBuf)> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = target.with_file_name(format!(".nyx-{}-{nanos}-{seq}.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let file = options.open(&tmp).map_err(|err| {
        io::Error::new(
            err.kind(),
            format!("no temp file could be made in its folder: {err}"),
        )
    })?;
    Ok((file, tmp))
}

/// Closes the file on return: Windows can't rename an open one.
fn fill(mut file: File, bytes: &[u8], old: Option<&Metadata>) -> io::Result<()> {
    file.write_all(bytes)?;
    #[cfg(unix)]
    if let Some(old) = old {
        use std::os::unix::fs::{fchown, MetadataExt, PermissionsExt};
        let new = file.metadata()?;
        if (new.uid(), new.gid()) != (old.uid(), old.gid()) {
            // Only root may give a file away; the bytes matter more.
            let _ = fchown(&file, Some(old.uid()), Some(old.gid()));
        }
        file.set_permissions(fs::Permissions::from_mode(old.mode() & 0o777))?;
    }
    #[cfg(not(unix))]
    let _ = old;
    file.sync_all()
}

fn rename_over(tmp: &Path, target: &Path) -> io::Result<()> {
    // Windows refuses a replace while another reader holds the file for a moment.
    let retries = if cfg!(windows) { 5 } else { 0 };
    let mut renamed = fs::rename(tmp, target);
    for _ in 0..retries {
        if renamed.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        renamed = fs::rename(tmp, target);
    }
    renamed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|ent| ent.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    const KILL_TARGET: &str = "NYX_ATOMIC_WRITE_KILL_TARGET";
    const KILL_LEN: usize = 4 * 1024 * 1024;

    /// Not a check of its own: the child that the test below kills. Without
    /// the variable it does nothing.
    #[test]
    fn kill_child_rewrites_the_file_until_killed() {
        let Some(target) = std::env::var_os(KILL_TARGET).map(PathBuf::from) else {
            return;
        };
        for fill in b"ab".iter().copied().cycle() {
            atomic_write(&target, &vec![fill; KILL_LEN]).unwrap();
            fs::write(target.with_extension("started"), "").unwrap();
        }
    }

    #[test]
    fn a_killed_write_leaves_the_old_or_the_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.txt");
        let started = target.with_extension("started");
        for round in 0..12u64 {
            fs::write(&target, vec![b'a'; KILL_LEN]).unwrap();
            let _ = fs::remove_file(&started);
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "atomic_write::tests::kill_child_rewrites_the_file_until_killed",
                ])
                .env(KILL_TARGET, &target)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while !started.exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(started.exists(), "the child never wrote");
            std::thread::sleep(Duration::from_millis(round * 3));
            child.kill().unwrap();
            child.wait().unwrap();
            let now = fs::read(&target).unwrap();
            assert_eq!(now.len(), KILL_LEN, "round {round}: cut file");
            assert!(
                now.iter().all(|b| *b == b'a') || now.iter().all(|b| *b == b'b'),
                "round {round}: mixed bytes"
            );
        }
    }

    #[test]
    fn a_write_replaces_the_bytes_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        atomic_write(&file, b"one").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"one");
        atomic_write(&file, b"").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"");
        assert_eq!(names(dir.path()), ["a.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_rewrite_keeps_the_mode_and_goes_through_a_link() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("run.sh");
        fs::write(&file, "old").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        let link = dir.path().join("link.sh");
        symlink(&file, &link).unwrap();
        atomic_write(&link, b"new").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"new");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn a_target_that_is_no_regular_file_is_refused_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let err = atomic_write(&socket, b"x").unwrap_err();
        assert_eq!(err.to_string(), "not a regular file");
        assert_eq!(names(dir.path()), ["s"]);
    }
}
