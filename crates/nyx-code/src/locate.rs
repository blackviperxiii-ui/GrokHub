//! Opens the place a `path:line` in command output points to: the lines
//! around it for the app to show, or the file in the person's own editor.
//! Both only read, so neither asks first.

use nyx_core::proc_util::command;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// The most of a file the app reads to show a few lines of it.
const FILE_MAX: u64 = 8 * 1024 * 1024;
/// Lines shown above and below the one asked for.
const AROUND: usize = 8;
/// The most characters shown of one line, for minified files.
const LINE_MAX: usize = 400;

/// A few lines of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Excerpt {
    /// The file from the project's root, or its full path outside it.
    pub path: String,
    /// The number of the first line in `lines`, from 1.
    pub start: usize,
    pub lines: Vec<String>,
    /// How many lines the file has now. Fewer than the line asked for when
    /// the file changed since the output was written.
    pub total: usize,
}

/// The lines around `line` in the file `raw` names.
pub fn excerpt(workspace: &Path, raw: &str, line: usize) -> Result<Excerpt, String> {
    let file = resolve(workspace, raw)?;
    let size = std::fs::metadata(&file).map(|m| m.len());
    if size.map_err(|e| format!("Can't read {raw}: {e}"))? > FILE_MAX {
        return Err(format!("{raw} is too large to show here."));
    }
    let bytes = std::fs::read(&file).map_err(|e| format!("Can't read {raw}: {e}"))?;
    if bytes.contains(&0) {
        return Err(format!("{raw} is not a text file."));
    }
    let text = String::from_utf8_lossy(&bytes);
    let total = text.lines().count();
    let at = line.clamp(1, total.max(1));
    let first = at.saturating_sub(AROUND + 1);
    let lines = text
        .lines()
        .skip(first)
        .take(at + AROUND - first)
        .map(|l| l.chars().take(LINE_MAX).collect())
        .collect();
    let root = workspace.canonicalize().unwrap_or_default();
    let shown = file.strip_prefix(&root).unwrap_or(&file);
    Ok(Excerpt {
        path: plain(shown).to_string_lossy().replace('\\', "/"),
        start: first + 1,
        lines,
        total,
    })
}

/// Opens the file `raw` names in the person's editor, at the line.
pub fn open_in_editor(
    workspace: &Path,
    raw: &str,
    line: usize,
    column: Option<usize>,
) -> Result<(), String> {
    let file = plain(&resolve(workspace, raw)?);
    let wanted = ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .collect::<Vec<_>>();
    let (program, args) = match pick(&wanted, &find) {
        Some((program, style)) => (program, style.args(&file, line.max(1), column)),
        None => system_editor(&file)?,
    };
    let mut child = command(&program)
        .args(args)
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Can't start {}: {e}", program.display()))?;
    // Reaps it when it ends, which for some editors is when the window closes.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The file `raw` names: a full path, a path from the project's root, or the
/// end of one, as Go's test output and tools run in a subfolder print it.
fn resolve(workspace: &Path, raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    let mut path = match raw.strip_prefix("file://") {
        Some(url) => percent_decoded(url),
        None => raw.to_string(),
    };
    // `file:///C:/x` holds a slash before the drive.
    if cfg!(windows) && path.starts_with('/') && path.as_bytes().get(2) == Some(&b':') {
        path.remove(0);
    }
    // Windows signs in to the computer a `\\host\share` path names, and this
    // text can come from anywhere.
    let mut head = path.chars();
    let slash = |c: Option<char>| matches!(c, Some('/' | '\\'));
    if path.is_empty() || (slash(head.next()) && slash(head.next())) {
        return Err(format!("{raw} is not a file on this computer."));
    }
    let direct = workspace.join(&path);
    if direct.is_file() {
        return direct
            .canonicalize()
            .map_err(|e| format!("Can't open {raw}: {e}"));
    }
    let end = path.replace('\\', "/");
    let end = end.trim_start_matches("./");
    let suffix = format!("/{end}");
    let files = nyx_agent::edit_verify::project_files(workspace).unwrap_or_default();
    let mut matches = files.iter().filter(|f| f.ends_with(&suffix));
    match (matches.next(), matches.next()) {
        (Some(one), None) if !end.is_empty() => workspace
            .join(one)
            .canonicalize()
            .map_err(|e| format!("Can't open {raw}: {e}")),
        (Some(_), Some(_)) => Err(format!("More than one file in this project ends in {raw}.")),
        _ => Err(format!("{raw} is not in this project any more.")),
    }
}

fn percent_decoded(url: &str) -> String {
    let mut out = Vec::with_capacity(url.len());
    let mut rest = url.as_bytes();
    while let [first, tail @ ..] = rest {
        let hex = tail
            .get(..2)
            .filter(|_| *first == b'%')
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(*first));
        rest = if hex.is_some() { &tail[2..] } else { tail };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Without the `\\?\` that Windows puts before a canonical path, which many
/// editors can't open.
fn plain(path: &Path) -> PathBuf {
    match path.to_string_lossy().strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// How an editor takes a line number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    /// `-g file:line:column`
    Goto,
    /// `file:line:column`
    Colon,
    /// `--line line file`
    LineFlag,
    /// `-l line file`
    ShortLine,
    /// `+line file`
    Plus,
    /// `-nline file`
    Notepad,
}

impl Style {
    fn args(self, file: &Path, line: usize, column: Option<usize>) -> Vec<String> {
        let file = file.to_string_lossy().into_owned();
        let place = format!("{file}:{line}:{}", column.unwrap_or(1).max(1));
        match self {
            Style::Goto => vec!["-g".into(), place],
            Style::Colon => vec![place],
            Style::LineFlag => vec!["--line".into(), line.to_string(), file],
            Style::ShortLine => vec!["-l".into(), line.to_string(), file],
            Style::Plus => vec![format!("+{line}"), file],
            Style::Notepad => vec![format!("-n{line}"), file],
        }
    }
}

/// Editors with a window of their own, by command. A terminal editor has no
/// terminal to run in here.
const EDITORS: &[(&str, Style)] = &[
    ("code", Style::Goto),
    ("cursor", Style::Goto),
    ("windsurf", Style::Goto),
    ("codium", Style::Goto),
    ("code-insiders", Style::Goto),
    ("zed", Style::Colon),
    ("zeditor", Style::Colon),
    ("subl", Style::Colon),
    ("rustrover", Style::LineFlag),
    ("idea", Style::LineFlag),
    ("webstorm", Style::LineFlag),
    ("pycharm", Style::LineFlag),
    ("goland", Style::LineFlag),
    ("clion", Style::LineFlag),
    ("rider", Style::LineFlag),
    ("phpstorm", Style::LineFlag),
    ("mate", Style::ShortLine),
    ("kate", Style::ShortLine),
    ("gedit", Style::Plus),
    ("gvim", Style::Plus),
    ("notepad++", Style::Notepad),
];

/// The editor the person set in `wanted` (`$VISUAL`, then `$EDITOR`) when it
/// has a window, else the first one installed.
fn pick(wanted: &[String], find: &dyn Fn(&str) -> Option<PathBuf>) -> Option<(PathBuf, Style)> {
    let named = |setting: &String| {
        // `code --wait`, or a full path that may hold spaces.
        let whole = Path::new(setting.trim());
        let program = if whole.is_file() {
            whole.to_path_buf()
        } else {
            PathBuf::from(setting.split_whitespace().next()?)
        };
        let stem = program.file_stem()?.to_string_lossy().to_ascii_lowercase();
        let (name, style) = EDITORS.iter().find(|(name, _)| *name == stem)?;
        let path = if program.is_file() {
            program
        } else {
            find(name)?
        };
        Some((path, *style))
    };
    wanted.iter().find_map(named).or_else(|| {
        EDITORS
            .iter()
            .find_map(|(name, style)| Some((find(name)?, *style)))
    })
}

/// Finds an editor's command on `PATH` and where its installer puts it. An
/// app opened from a dock or start menu often has a shorter `PATH` than a
/// terminal.
fn find(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let env_dir = |var: &str| std::env::var_os(var).map(PathBuf::from);
    if cfg!(windows) {
        if let Some(apps) = env_dir("LOCALAPPDATA").map(|d| d.join("Programs")) {
            dirs.push(apps.join("Microsoft VS Code").join("bin"));
            dirs.push(apps.join("cursor/resources/app/bin"));
        }
        if let Some(apps) = env_dir("ProgramFiles") {
            dirs.push(apps.join("Microsoft VS Code").join("bin"));
            dirs.push(apps.join("Sublime Text"));
            dirs.push(apps.join("Notepad++"));
        }
    } else {
        dirs.extend(["/usr/local/bin", "/opt/homebrew/bin", "/snap/bin"].map(PathBuf::from));
        let home = env_dir("HOME");
        dirs.extend(home.map(|h| h.join(".local/bin")));
    }
    if cfg!(target_os = "macos") {
        dirs.extend(
            [
                "Visual Studio Code.app/Contents/Resources/app/bin",
                "Cursor.app/Contents/Resources/app/bin",
                "Windsurf.app/Contents/Resources/app/bin",
                "VSCodium.app/Contents/Resources/app/bin",
                "Sublime Text.app/Contents/SharedSupport/bin",
            ]
            .map(|app| Path::new("/Applications").join(app)),
        );
    }
    let endings: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    dirs.iter().find_map(|dir| {
        endings
            .iter()
            .map(|end| dir.join(format!("{name}{end}")))
            .find(|p| p.is_file())
    })
}

/// The text editor every computer of this kind has. Never the file type's
/// default app: for a script that can be the one that runs it.
fn system_editor(file: &Path) -> Result<(PathBuf, Vec<String>), String> {
    let file = file.to_string_lossy().into_owned();
    if cfg!(target_os = "macos") {
        Ok(("open".into(), vec!["-t".into(), file]))
    } else if cfg!(windows) {
        Ok(("notepad.exe".into(), vec![file]))
    } else {
        Err("No code editor was found. Install one, such as VS Code or Kate, or set VISUAL to its command.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(tag: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nyx-locate-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, text) in files {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        dir
    }

    #[test]
    fn shows_the_lines_around_a_place() {
        let text: String = (1..=40).map(|n| format!("line {n}\n")).collect();
        let dir = project("around", &[("src/my app.rs", &text)]);
        let got = excerpt(&dir, "src/my app.rs", 20).unwrap();
        assert_eq!(got.path, "src/my app.rs");
        assert_eq!((got.start, got.total, got.lines.len()), (12, 40, 17));
        assert_eq!(got.lines[8], "line 20");

        let top = excerpt(&dir, "./src/my app.rs", 1).unwrap();
        assert_eq!((top.start, top.lines.len()), (1, 9));
        // The file got shorter: its end, with a total that tells.
        let past = excerpt(&dir, "src/my app.rs", 90).unwrap();
        assert_eq!((past.start, past.total, past.lines.len()), (32, 40, 9));

        let full = dir.join("src/my app.rs");
        assert_eq!(excerpt(&dir, &full.to_string_lossy(), 20).unwrap(), got);
        let slash = if cfg!(windows) { "/" } else { "" };
        let url = full
            .to_string_lossy()
            .replace('\\', "/")
            .replace(' ', "%20");
        assert_eq!(
            excerpt(&dir, &format!("file://{slash}{url}"), 20).unwrap(),
            got
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_a_file_by_the_end_of_its_path_when_only_one_matches() {
        let dir = project(
            "suffix",
            &[
                ("pkg/store/store_test.go", "package store\n"),
                ("a/mod.go", ""),
                ("b/mod.go", ""),
            ],
        );
        assert_eq!(
            excerpt(&dir, "store_test.go", 1).unwrap().path,
            "pkg/store/store_test.go"
        );
        assert_eq!(
            excerpt(&dir, "mod.go", 1).unwrap_err(),
            "More than one file in this project ends in mod.go."
        );
        assert_eq!(
            excerpt(&dir, "gone.go", 1).unwrap_err(),
            "gone.go is not in this project any more."
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leaves_other_computers_and_binary_files_alone() {
        let dir = project("refused", &[("logo.rs", "a\0b")]);
        for path in [
            r"\\host\share\a.rs",
            "//host/share/a.rs",
            r"/\host\a.rs",
            "",
        ] {
            assert_eq!(
                excerpt(&dir, path, 1).unwrap_err(),
                format!("{path} is not a file on this computer.")
            );
        }
        assert_eq!(
            excerpt(&dir, "logo.rs", 1).unwrap_err(),
            "logo.rs is not a text file."
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn opens_the_editor_the_person_set_or_one_that_is_installed() {
        let installed = |name: &str| {
            ["zed", "kate"]
                .contains(&name)
                .then(|| PathBuf::from("/bin").join(name))
        };
        let pick = |wanted: &[&str]| {
            let wanted: Vec<String> = wanted.iter().map(|w| w.to_string()).collect();
            pick(&wanted, &installed)
        };
        let zed = Some((PathBuf::from("/bin/zed"), Style::Colon));
        let kate = Some((PathBuf::from("/bin/kate"), Style::ShortLine));
        assert_eq!(pick(&["kate --block", "zed"]), kate);
        // vim needs a terminal, and code is not installed.
        assert_eq!(pick(&["vim", "code --wait"]), zed);
        assert_eq!(pick(&[]), zed);
        assert_eq!(super::pick(&[], &|_| None), None);
    }

    #[test]
    fn each_editor_gets_the_line_its_own_way() {
        let args = |style: Style| style.args(Path::new("/p/a b.rs"), 12, Some(4));
        assert_eq!(args(Style::Goto), ["-g", "/p/a b.rs:12:4"]);
        assert_eq!(args(Style::Colon), ["/p/a b.rs:12:4"]);
        assert_eq!(args(Style::LineFlag), ["--line", "12", "/p/a b.rs"]);
        assert_eq!(args(Style::ShortLine), ["-l", "12", "/p/a b.rs"]);
        assert_eq!(args(Style::Plus), ["+12", "/p/a b.rs"]);
        assert_eq!(args(Style::Notepad), ["-n12", "/p/a b.rs"]);
    }
}
