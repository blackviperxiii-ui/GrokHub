//! The `--pipe` progress of Creality Print, OrcaSlicer and Bambu Studio: one JSON object per line on a named pipe,
//! such as `{"message":"Generating walls","plate_percent":15,"total_percent":16}`.
//! Only their Linux builds write it.

use std::path::Path;

use serde::Deserialize;

/// How far one slice is, over all of its plates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceProgress {
    /// 0 to 100.
    pub percent: u8,
    pub message: String,
}

#[derive(Deserialize)]
struct Line {
    message: String,
    total_percent: f64,
}

/// Longer than any real line; junk without a newline can't grow past it.
const MAX_LINE: usize = 16 * 1024;

fn parse(line: &[u8]) -> Option<SliceProgress> {
    let line: Line = serde_json::from_slice(line).ok()?;
    Some(SliceProgress {
        percent: line.total_percent.clamp(0.0, 100.0) as u8,
        message: line.message,
    })
}

/// Hands each complete line of `buffer` to `on` and keeps the rest.
fn take_lines(buffer: &mut Vec<u8>, on: &mut dyn FnMut(SliceProgress)) {
    let Some(end) = buffer.iter().rposition(|b| *b == b'\n') else {
        if buffer.len() > MAX_LINE {
            buffer.clear();
        }
        return;
    };
    for line in buffer[..end].split(|b| *b == b'\n') {
        if let Some(progress) = parse(line) {
            on(progress);
        }
    }
    buffer.drain(..=end);
}

pub(super) struct ProgressPipe {
    path: std::path::PathBuf,
    file: std::fs::File,
    buffer: Vec<u8>,
}

impl ProgressPipe {
    /// `None` when this system has no pipe to offer; the slice runs without
    /// progress then.
    #[cfg(target_os = "linux")]
    pub(super) fn open(dir: &Path) -> Option<Self> {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::OpenOptionsExt;

        let path = dir.join("progress");
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: `name` is a NUL-terminated path that outlives the call.
        if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
            return None;
        }
        // The reader opens first and never blocks: a CLI that ends without
        // writing must not leave this side waiting.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)
            .ok()?;
        Some(Self {
            path,
            file,
            buffer: Vec::new(),
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn open(_dir: &Path) -> Option<Self> {
        None
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Reports what the CLI has written so far, without waiting for more.
    pub(super) fn drain(&mut self, on: &mut dyn FnMut(SliceProgress)) {
        use std::io::Read;
        let mut chunk = [0u8; 4096];
        // An empty read means nobody is writing now; an error, nothing yet.
        while let Ok(n @ 1..) = self.file.read(&mut chunk) {
            self.buffer.extend_from_slice(&chunk[..n]);
            take_lines(&mut self.buffer, on);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_lines_survive_being_split_and_mixed_with_junk() {
        let mut seen = Vec::new();
        let mut buffer = Vec::new();
        for part in [
            "{\"message\":\"Generating walls\",\"plate_count\":1,\"plate_index\":1,\"plate_percent\":15,\"total_",
            "percent\":16}\nnot json\n{\"message\":\"All done, Success\",\"total_percent\":250}\n{\"mess",
        ] {
            buffer.extend_from_slice(part.as_bytes());
            take_lines(&mut buffer, &mut |p| seen.push((p.percent, p.message)));
        }
        assert_eq!(
            seen,
            [
                (16, "Generating walls".to_string()),
                (100, "All done, Success".to_string())
            ]
        );
        assert_eq!(buffer, b"{\"mess");
    }
}
