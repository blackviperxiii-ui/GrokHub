use image::ImageEncoder;
use std::fs::{Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

use base64::Engine;
use serde_json::{json, Value};

use super::{reach, str_field, u32_field, ToolOutput};

const DEFAULT_LIMIT: u32 = 2000;
const MAX_LIMIT: u32 = 5000;
const IMAGE_MAX_BYTES: usize = 1_500_000;
const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;
/// Historical ceiling for one read. The live budget
/// ([`super::output_budget::current_chars`]) may be lower on small windows.
const READ_CHARS: usize = 50_000;
/// A single line longer than this (minified code, a base64 blob) is cut.
const LINE_CHARS: usize = crate::text_edit::READ_LINE_CHARS;

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": "read_file",
        "description": "Read a text file or PDF, or return a PNG or JPEG as an input_image.",
        "parameters": {
            "type": "object",
            "properties": {
                "target_file": {"type": "string", "description": "Relative to the workspace, or full."},
                "offset": {"type": "integer", "description": "1-based line to start at."},
                "limit": {"type": "integer", "description": "How many lines to return. Default 2000, max 5000."}
            },
            "required": ["target_file"],
            "additionalProperties": false
        }
    })
}

fn check_read_size(len: u64) -> Result<(), String> {
    if len > MAX_READ_BYTES {
        return Err(format!(
            "file is too large to read ({} MB, limit {} MB)",
            len / (1024 * 1024),
            MAX_READ_BYTES / (1024 * 1024)
        ));
    }
    Ok(())
}

/// Refuse an edit whose file, or whose new text, is `len` bytes long when that
/// is past what `read_file` could show again.
pub(super) fn check_edit_size(len: u64) -> Result<(), String> {
    if len > MAX_READ_BYTES {
        const MB: u64 = 1024 * 1024;
        return Err(format!(
            "file is too large to edit ({} MB, limit {} MB). Nothing was changed.",
            len.div_ceil(MB),
            MAX_READ_BYTES / MB
        ));
    }
    Ok(())
}

/// What an edit may replace: nothing yet, or a regular file under the cap.
pub(super) fn check_edit_target(path: &Path) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_file() => Err("not a regular file".into()),
        Ok(meta) => check_edit_size(meta.len()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("could not read file: {err}")),
    }
}

fn check_regular(meta: &Metadata) -> io::Result<()> {
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    check_read_size(meta.len()).map_err(io::Error::other)
}

fn read_bounded(reader: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(MAX_READ_BYTES + 1).read_to_end(&mut bytes)?;
    check_read_size(bytes.len() as u64).map_err(io::Error::other)?;
    Ok(bytes)
}

pub(super) fn read_regular_file(path: &Path) -> io::Result<Vec<u8>> {
    // Check before opening: special files need not have a meaningful length.
    check_regular(&std::fs::metadata(path)?)?;
    let mut options = OpenOptions::new();
    options.read(true);
    // A FIFO can replace the file after the metadata check. Don't wait for
    // a writer on Unix; verify the opened descriptor before reading it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    check_regular(&file.metadata()?)?;
    // A regular file can grow during the read, so metadata alone is not a cap.
    read_bounded(file)
}

pub fn run(workspace: &Path, session: Option<&str>, args: &Value) -> ToolOutput {
    let raw = str_field(args, "target_file");
    if raw.is_empty() {
        return ToolOutput::err("target_file is required");
    }
    // A long shell output or the full text of a summarized result this
    // workspace's chat saved, named in its answer's marker. Everything else stays inside the workspace.
    let spooled = super::spool::find(workspace, &raw).or_else(|| {
        session
            .and_then(super::project_folder::initial_workspace)
            .filter(|init| init.as_path() != workspace)
            .and_then(|init| super::spool::find(&init, &raw))
    });
    let mut fallback_ws: Option<std::path::PathBuf> = None;
    let mut path = match &spooled {
        Some((path, _)) => path.clone(),
        None => match reach(workspace, &raw) {
            Ok(p) => p,
            Err(e) => return ToolOutput::err(e),
        },
    };
    let bytes = match read_regular_file(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let norm = raw.replace('\\', "/");
            let norm = norm.strip_prefix("./").unwrap_or(&norm);
            let is_compact_spool = norm.starts_with(crate::compact::TOOL_OUTPUT_SPOOL_DIR)
                && !Path::new(&raw).is_absolute();
            let fallback = if spooled.is_none() && is_compact_spool {
                session
                    .and_then(super::project_folder::initial_workspace)
                    .filter(|init| init.as_path() != workspace)
                    .and_then(|init| {
                        let p = reach(&init, &raw).ok()?;
                        let b = read_regular_file(&p).ok()?;
                        Some((init, p, b))
                    })
            } else {
                None
            };
            if let Some((init, p, b)) = fallback {
                path = p;
                fallback_ws = Some(init);
                b
            } else {
                return ToolOutput::err_kind(
                    format!("read {}: {e}", path.display()),
                    super::ToolErrorKind::NotFound,
                    "Check the path or create the file.",
                );
            }
        }
        Err(e) => return ToolOutput::err(format!("read {}: {e}", path.display())),
    };
    let ws_for_fence = fallback_ws.as_deref().unwrap_or(workspace);
    // What the chat now knows of the file: an edit of it is refused once it
    // changes on disk, until the chat reads it again.
    super::seen::note(session, &path, &bytes);
    if let Some(mime) = image_mime(&bytes) {
        return encode_image(&bytes, mime);
    }
    let is_pdf = nyx_core::pdf_text::is_pdf(&bytes);
    let text = if is_pdf {
        match nyx_core::pdf_text::pages(&bytes) {
            Ok(pages) => page_lines(&pages),
            Err(e) => return ToolOutput::err(e.to_string()),
        }
    } else {
        match String::from_utf8(bytes) {
            Ok(t) => t,
            Err(err) => {
                let legacy = session
                    .filter(|s| crate::code_guard::is_project_chat(s))
                    .and_then(|_| legacy_encoding(err.as_bytes()));
                return ToolOutput::err(match legacy {
                    Some(kind) => format!(
                        "this text file is not UTF-8 (it looks like {kind}), so read_file can't show it. Convert a copy to UTF-8 to read it, and leave the original as it is."
                    ),
                    None => "file is binary and not a PDF, PNG or JPEG".to_string(),
                });
            }
        }
    };
    let offset = u32_field(args, "offset").unwrap_or(1).max(1);
    let limit = u32_field(args, "limit")
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_LIMIT);
    let lines: Vec<&str> = text
        .strip_prefix('\u{feff}')
        .unwrap_or(&text)
        .lines()
        .collect();
    let start = (offset as usize).saturating_sub(1);
    if start >= lines.len() {
        return ToolOutput::ok(format!(
            "(no lines at offset {offset}; file has {} lines)",
            lines.len()
        ));
    }
    let end = (start + limit as usize).min(lines.len());
    let sparse = crate::diet::current().sparse_line_numbers;
    let out = {
        let _labels = (spooled.is_none() && !is_pdf)
            .then(|| crate::local_harness::hashline::Labels::for_session(session));
        numbered_lines(&lines, start, end, sparse)
    };
    // A saved output reads back as the tool's answer did: plain, or fenced
    // when it held outside text.
    if let Some((saved, fetched)) = &spooled {
        if *fetched {
            let source = if super::spool::is_kept(saved) {
                "read_file:stored"
            } else {
                "read_file:shell"
            };
            return ToolOutput::ok(super::fence::fence(source, &out));
        }
        return ToolOutput::ok(out);
    }
    // Workspace reads stay plain for coding. Outside-workspace text (if a
    // future path allows it) is fenced as untrusted data, and so is a file
    // the agent wrote from outside text (a stored-injection mark).
    if super::taint::is_tainted(ws_for_fence, &path) {
        return ToolOutput::ok(super::fence::fence("read_file:stored", &out));
    }
    ToolOutput::ok(super::fence::fence_if_outside(
        ws_for_fence,
        &path,
        "read_file",
        &out,
    ))
}

/// The likely encoding of text that isn't UTF-8, or `None` for binary data.
fn legacy_encoding(bytes: &[u8]) -> Option<&'static str> {
    if (bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]))
        && bytes.len().is_multiple_of(2)
    {
        return Some("UTF-16");
    }
    let head = &bytes[..bytes.len().min(64 * 1024)];
    let control =
        |b: &u8| (*b < 0x20 && !matches!(b, b'\t' | b'\n' | 0x0C | b'\r' | 0x1B)) || *b == 0x7F;
    if head.iter().any(control) {
        return None;
    }
    let high = head.iter().filter(|b| **b >= 0x80).count();
    if high * 2 > head.len() {
        return None;
    }
    let valid: usize = head
        .utf8_chunks()
        .map(|c| c.valid().bytes().filter(|b| *b >= 0x80).count())
        .sum();
    Some(if valid * 2 > high {
        "UTF-8 with a few stray bytes"
    } else {
        "Windows-1252 or Latin-1"
    })
}

/// `n|line` rows from `start` to `end`, stopping early at [`READ_CHARS`] with a
/// note naming the offset that continues. `sparse` numbers only the first row
/// and every tenth line; the rest read `|line`.
pub(super) fn numbered_lines(lines: &[&str], start: usize, end: usize, sparse: bool) -> String {
    let budget = super::output_budget::for_tool(READ_CHARS);
    let anchors = crate::local_harness::hashline::active();
    let mut out = String::new();
    let mut used = 0usize;
    for (i, line) in lines[start..end].iter().enumerate() {
        let n = start + i + 1;
        let label = if anchors {
            crate::local_harness::hashline::label(n, line)
        } else if !sparse || i == 0 || n.is_multiple_of(10) {
            n.to_string()
        } else {
            String::new()
        };
        let row = match line.char_indices().nth(LINE_CHARS) {
            Some((cut, _)) => format!(
                "{label}|{} …[line cut at {LINE_CHARS} of {} chars]\n",
                &line[..cut],
                line.chars().count()
            ),
            None => format!("{label}|{line}\n"),
        };
        let len = row.chars().count();
        if i > 0 && used + len > budget {
            out.push_str(&format!(
                "(stopped at line {} of {} to keep this read small; read again with offset {n} to continue)\n",
                n - 1,
                lines.len()
            ));
            return out;
        }
        used += len;
        out.push_str(&row);
    }
    out
}

/// A PDF's text with a line ahead of each page saying which it is, so an
/// answer can name the page and a scanned one isn't taken for a blank one.
fn page_lines(pages: &[String]) -> String {
    let of = pages.len();
    pages
        .iter()
        .enumerate()
        .map(|(i, text)| match text.is_empty() {
            true => format!("[page {} of {of}: no text, maybe a scan]\n", i + 1),
            false => format!("[page {} of {of}]\n{text}\n", i + 1),
        })
        .collect()
}

fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else {
        None
    }
}

/// The tool result's text for an image. The picture itself goes in
/// `image_data_url` (the native loop sends it once, as an input_image after
/// this result); repeating its base64 here doubled its size in the context
/// and in what each turn sent.
fn image_note(mime: &str, width: u32, height: u32, bytes: usize) -> String {
    format!("[image {mime} {width}x{height}, {bytes} bytes]")
}

fn encode_image(bytes: &[u8], mime: &str) -> ToolOutput {
    let decoded = match image::load_from_memory(bytes) {
        Ok(img) => img,
        Err(e) => return ToolOutput::err(format!("image decode failed: {e}")),
    };
    let (nw, nh) = nyx_core::desktop_mcp::fit_downscale(decoded.width(), decoded.height());
    let within_pixels = nw == decoded.width() && nh == decoded.height();
    if within_pixels && bytes.len() <= IMAGE_MAX_BYTES {
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        return ToolOutput {
            text: image_note(mime, decoded.width(), decoded.height(), bytes.len()),
            image_data_url: Some(format!("data:{mime};base64,{b64}")),
            failed: false,
            mcp_app: None,
            ..Default::default()
        };
    }
    let scaled = if within_pixels {
        decoded
    } else {
        decoded.resize(nw, nh, image::imageops::FilterType::Triangle)
    };
    match jpeg_under_budget(&scaled) {
        Ok(jpg) => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&jpg);
            ToolOutput {
                text: image_note("image/jpeg", scaled.width(), scaled.height(), jpg.len()),
                image_data_url: Some(format!("data:image/jpeg;base64,{b64}")),
                failed: false,
                mcp_app: None,
                ..Default::default()
            }
        }
        Err(e) => ToolOutput::err(e),
    }
}

fn jpeg_under_budget(img: &image::DynamicImage) -> Result<Vec<u8>, String> {
    let rgb = img.to_rgb8();
    let mut quality = 85u8;
    loop {
        let mut buf = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
        enc.write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())?;
        if buf.len() <= IMAGE_MAX_BYTES || quality <= 40 {
            return Ok(buf);
        }
        quality = quality.saturating_sub(10);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::execute;
    use image::ImageEncoder;
    use std::fs;

    #[test]
    fn sparse_numbers_label_the_first_row_and_every_tenth_line() {
        let lines: Vec<String> = (1..=25).map(|n| format!("l{n}")).collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let full = numbered_lines(&lines, 0, 25, false);
        assert!(full.starts_with("1|l1\n2|l2\n"));
        let sparse = numbered_lines(&lines, 0, 25, true);
        let rows: Vec<&str> = sparse.lines().collect();
        assert_eq!(rows[0], "1|l1");
        assert_eq!(rows[1], "|l2");
        assert_eq!(rows[9], "10|l10");
        assert_eq!(rows[19], "20|l20");
        assert_eq!(rows[24], "|l25");
        assert!(sparse.len() < full.len());
        let from_seven = numbered_lines(&lines, 6, 11, true);
        assert_eq!(from_seven, "7|l7\n|l8\n|l9\n10|l10\n|l11\n");
    }

    #[test]
    fn the_diet_switch_turns_sparse_numbers_on_for_read_file() {
        let ws = std::env::temp_dir().join(format!("gh-read-sparse-{}", std::process::id()));
        let cfg = ws.join(".cfg");
        std::fs::create_dir_all(&cfg).expect("cfg");
        std::fs::write(ws.join("a.txt"), "one\ntwo\nthree\n").expect("file");
        let _pin = crate::perm::ConfigGuard::set(&cfg);
        let args = serde_json::json!({"target_file": "a.txt"});
        assert_eq!(run(&ws, None, &args).text, "1|one\n2|two\n3|three\n");
        std::fs::write(
            cfg.join(crate::diet::CONFIG_NAME),
            "sparse_line_numbers = true\n",
        )
        .expect("on");
        assert_eq!(run(&ws, None, &args).text, "1|one\n|two\n|three\n");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn a_big_file_reads_in_capped_pages_that_reach_the_end() {
        let _budget = super::super::output_budget::bind(131_072);
        let dir = crate::harness::test_dir("read-capped");
        let body: String = (1..=3000)
            .map(|i| {
                format!(
                    "2026-10-31 INFO service heartbeat ok seq={i:05} {}\n",
                    "x".repeat(40)
                )
            })
            .collect();
        fs::write(dir.join("big.log"), &body).unwrap();
        let first = run(&dir, None, &json!({"target_file": "big.log"}));
        assert!(!first.failed);
        assert!(
            first.text.chars().count() <= READ_CHARS + 200,
            "{}",
            first.text.len()
        );
        assert!(first.text.starts_with("1|"), "{}", &first.text[..40]);
        let note = first.text.lines().last().unwrap();
        assert!(note.contains("read again with offset"), "{note}");
        let next: u32 = note
            .split("offset ")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .unwrap()
            .parse()
            .unwrap();
        // Paging on from the offset the note names reaches the last line.
        let mut offset = next;
        let mut last = String::new();
        for _ in 0..20 {
            let page = run(
                &dir,
                None,
                &json!({"target_file": "big.log", "offset": offset}),
            );
            last = page.text.clone();
            match page
                .text
                .lines()
                .last()
                .and_then(|l| l.split("offset ").nth(1))
            {
                Some(rest) => offset = rest.split_whitespace().next().unwrap().parse().unwrap(),
                None => break,
            }
        }
        assert!(last.contains("seq=03000"), "{last}");
    }

    #[test]
    fn a_huge_single_line_is_cut_and_says_so() {
        let dir = crate::harness::test_dir("read-long-line");
        fs::write(dir.join("min.js"), format!("{}\nend\n", "é".repeat(10_000))).unwrap();
        let out = run(&dir, None, &json!({"target_file": "min.js"}));
        assert!(
            out.text.contains("[line cut at 2000 of 10000 chars]"),
            "{}",
            &out.text[..80]
        );
        assert!(out.text.contains("2|end"), "{}", out.text);
    }

    #[test]
    fn a_small_file_reads_whole_with_no_note() {
        let dir = crate::harness::test_dir("read-small");
        fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        let out = run(&dir, None, &json!({"target_file": "a.txt"}));
        assert_eq!(out.text, "1|one\n2|two\n");
    }

    #[test]
    fn workspace_read_is_not_fenced() {
        let dir = crate::harness::test_dir("read-no-fence");
        fs::write(dir.join("notes.txt"), "alpha\nbeta\n").unwrap();
        let out = run(&dir, None, &json!({"target_file": "notes.txt"}));
        assert!(!out.failed, "{}", out.text);
        assert!(out.text.contains("1|alpha"), "{}", out.text);
        assert!(
            !crate::tools::fence::looks_fenced(&out.text),
            "{}",
            out.text
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn read_file_offsets_lines_and_encodes_a_tiny_png() {
        let dir = std::env::temp_dir().join(format!("gh-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        let text = execute(
            &dir,
            "shell-a-b",
            "read_file",
            r#"{"target_file":"a.txt","offset":2,"limit":2}"#,
        );
        assert!(!text.failed, "{}", text.text);
        assert!(text.text.contains("2|two"), "{}", text.text);
        assert!(text.text.contains("3|three"), "{}", text.text);
        assert!(!text.text.contains("1|one"));

        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[1, 2, 3], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(dir.join("dot.png"), &png).unwrap();
        let img = execute(
            &dir,
            "shell-a-b",
            "read_file",
            r#"{"target_file":"dot.png"}"#,
        );
        assert!(!img.failed, "{}", img.text);
        assert_eq!(
            img.text,
            format!("[image image/png 1x1, {} bytes]", png.len())
        );
        let url = img.image_data_url.as_deref().unwrap();
        assert!(url.starts_with("data:image/png;base64,"), "{url}");
        assert!(!img.text.contains("base64,"), "the picture goes once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two pages, the second a picture only. The text is plain in the file;
    /// packed ones have their tests beside the reader.
    const PDF: &[u8] = b"%PDF-1.4\n1 0 obj <</Type /Catalog /Pages 2 0 R>> endobj\n\
        2 0 obj <</Type /Pages /Kids [3 0 R 5 0 R] /Count 2>> endobj\n\
        3 0 obj <</Type /Page /Contents 4 0 R>> endobj\n\
        4 0 obj <<>>\nstream\n\
        BT /F1 12 Tf 72 700 Td (Bed: 60 C) Tj 0 -14 Td (Nozzle: 220 C) Tj ET\n\
        endstream endobj\n5 0 obj <</Type /Page>> endobj\n\xff\n%%EOF\n";

    #[test]
    fn a_pdf_reads_as_its_pages_and_an_offset_works_on_them() {
        let dir = crate::harness::test_dir("read-pdf");
        fs::write(dir.join("manual.pdf"), PDF).unwrap();
        let out = run(&dir, None, &json!({"target_file": "manual.pdf"}));
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            out.text,
            "1|[page 1 of 2]\n2|Bed: 60 C\n3|Nozzle: 220 C\n4|[page 2 of 2: no text, maybe a scan]\n"
        );
        let args = json!({"target_file": "manual.pdf", "offset": 3, "limit": 1});
        assert_eq!(run(&dir, None, &args).text, "3|Nozzle: 220 C\n");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_pdf_with_no_text_and_another_binary_say_why() {
        let dir = crate::harness::test_dir("read-pdf-scan");
        let scan = b"%PDF-1.4\n1 0 obj <</Type /Page>> endobj\n%%EOF\n";
        fs::write(dir.join("scan.pdf"), scan).unwrap();
        let out = run(&dir, None, &json!({"target_file": "scan.pdf"}));
        assert!(
            out.failed && out.text.contains("scanned images"),
            "{}",
            out.text
        );
        fs::write(dir.join("part.stl"), [0xff_u8; 90]).unwrap();
        let out = run(&dir, None, &json!({"target_file": "part.stl"}));
        assert!(
            out.failed && out.text.contains("file is binary"),
            "{}",
            out.text
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_directory_and_oversize_regular_file() {
        let dir = crate::harness::test_dir("read-regular");
        let result = run(&dir, None, &json!({"target_file": "."}));
        assert!(result.failed && result.text.contains("not a regular file"));
        let path = dir.join("oversize");
        fs::File::create(&path)
            .unwrap()
            .set_len(MAX_READ_BYTES + 1)
            .unwrap();
        let result = run(&dir, None, &json!({"target_file": "oversize"}));
        assert!(result.failed && result.text.contains("file is too large"));
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_fifo_without_a_writer() {
        use std::os::unix::ffi::OsStrExt;
        let dir = crate::harness::test_dir("read-fifo");
        let path = dir.join("fifo");
        let raw = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: raw is a valid NUL-terminated path in the test directory.
        assert_eq!(unsafe { libc::mkfifo(raw.as_ptr(), 0o600) }, 0);
        let result = run(&dir, None, &json!({"target_file": "fifo"}));
        assert!(result.failed && result.text.contains("not a regular file"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn bounded_reader_stops_at_one_byte_past_limit() {
        let exactly = io::repeat(b'x').take(MAX_READ_BYTES);
        assert_eq!(read_bounded(exactly).unwrap().len() as u64, MAX_READ_BYTES);
        let mut growing = io::repeat(b'x').take(MAX_READ_BYTES + 100);
        let err = read_bounded(&mut growing).unwrap_err();
        assert!(err.to_string().contains("file is too large"));
        assert_eq!(growing.limit(), 99);
    }

    #[test]
    fn check_read_size_enforces_cap() {
        assert!(check_read_size(MAX_READ_BYTES).is_ok());
        assert!(check_read_size(MAX_READ_BYTES + 1).is_err());
    }

    #[test]
    fn a_kept_result_reads_back_as_it_was_saved_even_after_a_switch() {
        let root = crate::harness::test_dir("read-kept");
        let _cfg = crate::perm::ConfigGuard::set(root.join("cfg"));
        let (initial_ws, bound_ws) = (root.join("initial"), root.join("bound"));
        fs::create_dir_all(&initial_ws).unwrap();
        fs::create_dir_all(&bound_ws).unwrap();
        let session = format!("read-kept-{}", std::process::id());
        super::super::project_folder::set_initial_workspace(&session, &initial_ws);
        let save = |key: &str, outside: bool| {
            let keep = super::super::spool::Keep {
                workspace: &initial_ws,
                session: Some(&session),
                outside,
            };
            super::super::spool::save_kept(&keep, key, "saved line\n").unwrap()
        };
        let read = |path: String| run(&bound_ws, Some(&session), &json!({"target_file": path}));
        assert_eq!(read(save("s.to-a", false)).text, "1|saved line\n");
        let fenced = read(save("s.to-b", true)).text;
        assert!(
            fenced.starts_with("<<<UNTRUSTED source=read_file:stored "),
            "{fenced}"
        );
        super::super::fence::reset_run_nonce_for_tests();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn reads_compact_spool_from_initial_workspace_after_switch() {
        let root = crate::harness::test_dir("read-spool-fallback");
        let initial_ws = root.join("initial");
        let bound_ws = root.join("bound");
        let rel = format!(
            "{}/sess-fallback/call-1.txt",
            crate::compact::TOOL_OUTPUT_SPOOL_DIR
        );
        let spool_path = initial_ws.join(&rel);
        fs::create_dir_all(spool_path.parent().unwrap()).unwrap();
        fs::create_dir_all(&bound_ws).unwrap();
        fs::write(&spool_path, "saved line one\nsaved line two\n").unwrap();
        let session = format!("read-spool-fallback-{}", std::process::id());
        super::super::project_folder::set_initial_workspace(&session, &initial_ws);

        let result = run(&bound_ws, Some(&session), &json!({"target_file": rel}));
        assert!(!result.failed, "{}", result.text);
        assert!(result.text.contains("saved line one"), "{}", result.text);
        assert!(result.text.contains("saved line two"), "{}", result.text);
        let _ = fs::remove_dir_all(root);
    }
}
