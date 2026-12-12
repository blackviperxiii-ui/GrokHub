use super::*;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nyx-code-files-{name}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The `root` a read of this project folder returns.
fn root_of(ws: &Path) -> String {
    ws.canonicalize().unwrap().to_string_lossy().into_owned()
}

#[test]
fn reads_and_saves_a_file_inside_the_workspace() {
    let ws = temp("rw");
    std::fs::write(ws.join("a.txt"), "one\n").unwrap();
    let got = read(&ws, "a.txt").unwrap();
    assert_eq!(got.text, "one\n");
    assert_eq!(got.root, root_of(&ws));
    let saved = write(&ws, "a.txt", "two\n", &got.root).unwrap();
    assert_eq!(saved.root, root_of(&ws));
    assert_eq!(std::fs::read_to_string(ws.join("a.txt")).unwrap(), "two\n");
    write(&ws, "new.rs", "fn main() {}\n", &got.root).unwrap();
    assert_eq!(
        std::fs::read_to_string(ws.join("new.rs")).unwrap(),
        "fn main() {}\n"
    );
}

#[test]
fn refuses_paths_that_leave_the_workspace() {
    let ws = temp("escape");
    assert_eq!(read(&ws, "../x").unwrap_err(), OUTSIDE);
    assert_eq!(
        write(&ws, "../x", "no", &root_of(&ws)).unwrap_err(),
        OUTSIDE
    );
    assert_eq!(read(&ws, "/etc/hosts").unwrap_err(), OUTSIDE);
    assert_eq!(
        write(&ws, "sub/../../x", "no", &root_of(&ws)).unwrap_err(),
        OUTSIDE
    );
}

#[test]
fn refuses_anything_inside_dot_git() {
    let ws = temp("gitdir");
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    std::fs::write(ws.join(".git/config"), "[core]\n").unwrap();
    assert_eq!(read(&ws, ".git/config").unwrap_err(), GIT_DIR);
    assert_eq!(
        write(&ws, ".git/hooks/pre-push", "x", &root_of(&ws)).unwrap_err(),
        GIT_DIR
    );
    assert_eq!(
        std::fs::read_to_string(ws.join(".git/config")).unwrap(),
        "[core]\n"
    );
}

#[cfg(unix)]
#[test]
fn refuses_a_symlink_that_points_outside() {
    let ws = temp("link");
    let outside = temp("link-outside");
    std::fs::write(outside.join("secret.txt"), "keep\n").unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), ws.join("l.txt")).unwrap();
    assert_eq!(read(&ws, "l.txt").unwrap_err(), OUTSIDE);
    assert_eq!(
        write(&ws, "l.txt", "changed", &root_of(&ws)).unwrap_err(),
        OUTSIDE
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "keep\n"
    );
}

#[test]
fn refuses_binary_big_and_directory_paths() {
    let ws = temp("kinds");
    std::fs::write(ws.join("bin.dat"), [0xff, 0xfe, 0x00, 0x80]).unwrap();
    assert_eq!(read(&ws, "bin.dat").unwrap_err(), NOT_TEXT);
    std::fs::write(ws.join("big.txt"), vec![b'a'; MAX_BYTES + 1]).unwrap();
    assert_eq!(read(&ws, "big.txt").unwrap_err(), TOO_BIG);
    assert_eq!(
        write(&ws, "big2.txt", &"a".repeat(MAX_BYTES + 1), &root_of(&ws)).unwrap_err(),
        TOO_BIG
    );
    std::fs::create_dir_all(ws.join("d")).unwrap();
    assert_eq!(read(&ws, "d").unwrap_err(), NOT_FILE);
    assert_eq!(write(&ws, "d", "x", &root_of(&ws)).unwrap_err(), NOT_FILE);
}

#[cfg(unix)]
#[test]
fn refuses_a_dangling_symlink_out_and_into_dot_git() {
    let ws = temp("dangling");
    let outside = temp("dangling-outside");
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    std::os::unix::fs::symlink(outside.join("new.txt"), ws.join("l.txt")).unwrap();
    assert_eq!(
        write(&ws, "l.txt", "x", &root_of(&ws)).unwrap_err(),
        OUTSIDE
    );
    assert!(!outside.join("new.txt").exists());
    std::os::unix::fs::symlink(".git/commondir", ws.join("build-dir")).unwrap();
    assert_eq!(
        write(&ws, "build-dir", "x", &root_of(&ws)).unwrap_err(),
        OUTSIDE
    );
    assert!(!ws.join(".git/commondir").exists());
    // A link to a name inside the project that isn't there yet is refused too.
    std::os::unix::fs::symlink("later.txt", ws.join("alias.txt")).unwrap();
    assert_eq!(
        write(&ws, "alias.txt", "x", &root_of(&ws)).unwrap_err(),
        OUTSIDE
    );
    assert!(!ws.join("later.txt").exists());
}

#[test]
fn a_save_is_refused_when_the_project_folder_changed() {
    let a = temp("root-a");
    let b = temp("root-b");
    let config = temp("root-config");
    std::fs::write(a.join("README.md"), "# Project A\n").unwrap();
    std::fs::write(b.join("README.md"), "# Project B\n").unwrap();
    let got = read(&a, "README.md").unwrap();
    assert_eq!(
        serde_json::to_value(&got).unwrap()["root"],
        serde_json::Value::String(root_of(&a))
    );
    assert_eq!(
        write(&b, "README.md", "A text", &got.root).unwrap_err(),
        "The project folder changed since this file was opened. Nothing was saved."
    );
    // A name the other project doesn't have isn't created there either.
    assert_eq!(
        write(&b, "only-in-a.md", "A text", &got.root).unwrap_err(),
        ROOT_CHANGED
    );
    assert_eq!(
        write_logged(&config, &b, "README.md", "A text", &got.root, None, 100).unwrap_err(),
        ROOT_CHANGED
    );
    assert_eq!(
        write(&b, "README.md", "A text", "").unwrap_err(),
        ROOT_CHANGED
    );
    assert_eq!(
        std::fs::read_to_string(b.join("README.md")).unwrap(),
        "# Project B\n"
    );
    assert!(!b.join("only-in-a.md").exists());
    assert!(crate::activity::list(&config, 10).is_empty());
    // The same file still saves into the project it was opened in.
    write(&a, "README.md", "A text", &got.root).unwrap();
    assert_eq!(
        std::fs::read_to_string(a.join("README.md")).unwrap(),
        "A text"
    );
}

/// Hands out `left` bytes of `a` and counts them.
struct Counted {
    left: usize,
    given: usize,
}

impl std::io::Read for Counted {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.left);
        buf[..n].fill(b'a');
        self.left -= n;
        self.given += n;
        Ok(n)
    }
}

#[test]
fn a_read_stops_one_byte_past_the_size_limit() {
    let mut grown = Counted {
        left: 4 * MAX_BYTES,
        given: 0,
    };
    assert_eq!(read_capped(&mut grown).unwrap_err(), TOO_BIG);
    assert_eq!(grown.given, MAX_BYTES + 1);
    let mut full = Counted {
        left: MAX_BYTES,
        given: 0,
    };
    assert_eq!(read_capped(&mut full).unwrap().len(), 524_288);
    assert_eq!(read_capped(std::io::repeat(b'a')).unwrap_err(), TOO_BIG);
}

#[cfg(unix)]
#[test]
fn refuses_to_save_into_a_named_pipe() {
    let ws = temp("pipe");
    let made = std::process::Command::new("mkfifo")
        .arg(ws.join("pipe"))
        .status()
        .unwrap();
    assert!(made.success());
    let (tx, rx) = std::sync::mpsc::channel();
    let dir = ws.clone();
    std::thread::spawn(move || {
        let opened = read(&dir, "pipe").map(|f| f.text);
        let saved = write(&dir, "pipe", "x", &root_of(&dir)).map(|f| f.text);
        let _ = tx.send((opened, saved));
    });
    // Nothing reads the pipe, so a save that opens it never comes back.
    let got = rx.recv_timeout(std::time::Duration::from_secs(2));
    assert_eq!(got, Ok((Err(NOT_FILE.into()), Err(NOT_FILE.into()))));
}

#[test]
fn lists_a_folder_dirs_first_without_dot_git() {
    let ws = temp("list");
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(ws.join("b.txt"), "b").unwrap();
    std::fs::write(ws.join("a.txt"), "a").unwrap();
    std::fs::write(ws.join("src/main.rs"), "fn main() {}").unwrap();
    let top = list(&ws, "").unwrap();
    let names: Vec<(&str, &str, bool)> = top
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.path.as_str(), e.dir))
        .collect();
    assert_eq!(
        names,
        vec![
            ("src", "src", true),
            ("a.txt", "a.txt", false),
            ("b.txt", "b.txt", false)
        ]
    );
    assert!(!top.more);
    let sub = list(&ws, "src").unwrap();
    assert_eq!(sub.path, "src");
    assert_eq!(sub.entries.len(), 1);
    assert_eq!(sub.entries[0].path, "src/main.rs");
    assert_eq!(list(&ws, "../").unwrap_err(), OUTSIDE);
    assert_eq!(list(&ws, ".git").unwrap_err(), GIT_DIR);
    assert_eq!(list(&ws, "a.txt").unwrap_err(), "That path isn't a folder.");
}

#[test]
fn a_long_listing_keeps_the_first_names_in_order() {
    let ws = temp("long");
    std::fs::create_dir_all(ws.join("many/zz-dir")).unwrap();
    for n in 0..1500 {
        std::fs::write(ws.join(format!("many/f{n:04}")), "").unwrap();
    }
    let got = list(&ws, "many").unwrap();
    assert_eq!(got.entries.len(), 1000);
    assert!(got.more);
    assert_eq!(got.entries[0].name, "zz-dir");
    assert_eq!(got.entries[0].path, "many/zz-dir");
    assert!(got.entries[0].dir);
    let files: Vec<&str> = got.entries[1..].iter().map(|e| e.name.as_str()).collect();
    let want: Vec<String> = (0..999).map(|n| format!("f{n:04}")).collect();
    assert_eq!(files, want);
    assert!(got.entries[1..].iter().all(|e| !e.dir));
    // Exactly the limit is the whole folder, with nothing more to say.
    std::fs::create_dir_all(ws.join("full")).unwrap();
    for n in 0..1000 {
        std::fs::write(ws.join(format!("full/f{n:04}")), "").unwrap();
    }
    let full = list(&ws, "full").unwrap();
    assert_eq!(full.entries.len(), 1000);
    assert!(!full.more);
}

#[cfg(unix)]
#[test]
fn a_listing_hides_symlinks_that_leave_the_workspace() {
    let ws = temp("list-link");
    let outside = temp("list-link-outside");
    std::fs::write(outside.join("x.txt"), "x").unwrap();
    std::fs::write(ws.join("in.txt"), "in").unwrap();
    std::os::unix::fs::symlink(outside.join("x.txt"), ws.join("out.txt")).unwrap();
    std::os::unix::fs::symlink(ws.join("in.txt"), ws.join("alias.txt")).unwrap();
    let names: Vec<String> = list(&ws, "")
        .unwrap()
        .entries
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, vec!["alias.txt".to_string(), "in.txt".to_string()]);
}

#[test]
fn a_save_is_logged_with_its_path_and_size_but_not_its_text() {
    let ws = temp("logged");
    let config = temp("logged-config");
    write_logged(
        &config,
        &ws,
        "notes.md",
        "hello world\n",
        &root_of(&ws),
        None,
        100,
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(ws.join("notes.md")).unwrap(),
        "hello world\n"
    );
    let rows = crate::activity::list(&config, 10);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, crate::activity::Kind::Edit);
    assert_eq!(rows[0].summary, "Saved notes.md (12 bytes).");
    let raw = std::fs::read_to_string(config.join(crate::activity::FILE)).unwrap();
    assert!(
        !raw.contains("hello world"),
        "the file's text reached the log: {raw}"
    );
    assert_eq!(
        write_logged(&config, &ws, "../x", "no", &root_of(&ws), None, 100).unwrap_err(),
        OUTSIDE
    );
    assert_eq!(crate::activity::list(&config, 10).len(), 1);
}

#[test]
fn lists_large_folder_in_pages() {
    let ws = temp("paged-10k");
    let big = ws.join("big");
    std::fs::create_dir_all(big.join("zz-dir")).unwrap();
    for n in 0..10_000 {
        std::fs::write(big.join(format!("f{n:04}")), "").unwrap();
    }
    let p1 = list_page(&ws, "big", 0, PAGE_DEFAULT).unwrap();
    assert_eq!(p1.entries.len(), PAGE_DEFAULT);
    assert!(p1.more);
    assert_eq!(p1.total, Some(10_001));
    assert_eq!(p1.entries[0].name, "zz-dir");
    assert_eq!(p1.entries[1].name, "f0000");
    assert_eq!(p1.entries[199].name, "f0198");

    let p2 = list_page(&ws, "big", PAGE_DEFAULT, PAGE_DEFAULT).unwrap();
    assert_eq!(p2.entries.len(), PAGE_DEFAULT);
    assert!(p2.more);
    assert_eq!(p2.entries[0].name, "f0199");

    let last = list_page(&ws, "big", 10_000, PAGE_DEFAULT).unwrap();
    assert_eq!(last.entries.len(), 1);
    assert_eq!(last.entries[0].name, "f9999");
    assert!(!last.more);

    let past = list_page(&ws, "big", 20_000, PAGE_DEFAULT).unwrap();
    assert!(past.entries.is_empty());
    assert!(!past.more);
}

#[test]
fn walk_finds_deep_source_past_heavy_and_ignored_folders() {
    let ws = temp("walk");
    for n in 0..300 {
        let pkg = ws.join(format!("node_modules/pkg{n:03}"));
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(pkg.join("index.js"), "").unwrap();
    }
    for skip in WALK_SKIP {
        std::fs::create_dir_all(ws.join(skip)).unwrap();
        std::fs::write(ws.join(skip).join("out.js"), "").unwrap();
    }
    std::fs::create_dir_all(ws.join("src/a/b")).unwrap();
    std::fs::write(ws.join("src/a/b/c.ts"), "").unwrap();
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    std::fs::write(ws.join(".git/HEAD"), "").unwrap();
    std::fs::create_dir_all(ws.join("logs")).unwrap();
    std::fs::write(ws.join("logs/run.log"), "").unwrap();
    std::fs::write(ws.join(".gitignore"), "logs/\n").unwrap();

    let got = walk(&ws, 50).unwrap();
    let paths: Vec<&str> = got.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, [".gitignore", "src/a/b/c.ts"]);
    assert_eq!(got.files[1].name, "c.ts");
    assert!(!got.files[1].dir);
    assert!(!got.truncated);
}

#[test]
fn walk_stops_at_max_and_says_so() {
    let ws = temp("walk-cap");
    for name in ["a.rs", "b.rs", "c.rs"] {
        std::fs::write(ws.join(name), "").unwrap();
    }
    let got = walk(&ws, 2).unwrap();
    let paths: Vec<&str> = got.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["a.rs", "b.rs"]);
    assert!(got.truncated);

    let all = walk(&ws, 3).unwrap();
    assert_eq!(all.files.len(), 3);
    assert!(!all.truncated);
}

#[test]
fn a_save_over_text_that_changed_on_disk_is_refused_and_leaves_the_file() {
    let ws = temp("changed");
    let config = temp("changed-config");
    std::fs::write(ws.join("a.txt"), "one\n").unwrap();
    let got = read(&ws, "a.txt").unwrap();
    std::fs::write(ws.join("a.txt"), "agent\n").unwrap();
    assert_eq!(
        write_logged(
            &config,
            &ws,
            "a.txt",
            "mine\n",
            &got.root,
            Some(&got.text),
            100
        )
        .unwrap_err(),
        CHANGED_ON_DISK
    );
    assert_eq!(std::fs::read(ws.join("a.txt")).unwrap(), b"agent\n");
    assert!(crate::activity::list(&config, 10).is_empty());
    // A file removed since it was opened isn't made again either.
    std::fs::remove_file(ws.join("a.txt")).unwrap();
    assert_eq!(
        write_over(&ws, "a.txt", "mine\n", &got.root, Some(&got.text)).unwrap_err(),
        CHANGED_ON_DISK
    );
    assert!(!ws.join("a.txt").exists());
}

#[test]
fn a_save_over_the_text_it_was_made_to_goes_through_and_leaves_no_temp_file() {
    let ws = temp("based");
    std::fs::write(ws.join("a.txt"), "one\r\n").unwrap();
    let got = read(&ws, "a.txt").unwrap();
    write_over(&ws, "a.txt", "two\r\n", &got.root, Some("one\r\n")).unwrap();
    assert_eq!(std::fs::read(ws.join("a.txt")).unwrap(), b"two\r\n");
    // Without a base the save goes over whatever is there.
    write_over(&ws, "a.txt", "three\n", &got.root, None).unwrap();
    assert_eq!(std::fs::read(ws.join("a.txt")).unwrap(), b"three\n");
    let names: Vec<String> = std::fs::read_dir(&ws)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["a.txt".to_string()]);
}

#[cfg(unix)]
#[test]
fn a_save_keeps_the_file_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let ws = temp("perms");
    std::fs::write(ws.join("run.sh"), "echo one\n").unwrap();
    std::fs::set_permissions(ws.join("run.sh"), std::fs::Permissions::from_mode(0o750)).unwrap();
    write(&ws, "run.sh", "echo two\n", &root_of(&ws)).unwrap();
    let mode = std::fs::metadata(ws.join("run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o750);
}

#[cfg(unix)]
#[test]
fn a_save_keeps_the_file_s_other_hard_link_names() {
    let ws = temp("hardlink");
    let ws = ws.as_path();
    std::fs::write(ws.join("a.txt"), "one\n").unwrap();
    std::fs::hard_link(ws.join("a.txt"), ws.join("b.txt")).unwrap();
    write(ws, "a.txt", "two\n", &root_of(ws)).unwrap();
    assert_eq!(std::fs::read(ws.join("b.txt")).unwrap(), b"two\n");
}

#[test]
fn a_save_over_a_file_too_big_to_read_says_so_and_leaves_it() {
    let ws = temp("toobig");
    let ws = ws.as_path();
    let big = vec![b'a'; MAX_BYTES + 1];
    std::fs::write(ws.join("big.txt"), &big).unwrap();
    assert_eq!(
        write_over(ws, "big.txt", "small\n", &root_of(ws), Some("small\n")).unwrap_err(),
        TOO_BIG
    );
    assert_eq!(std::fs::read(ws.join("big.txt")).unwrap(), big);
}

#[cfg(unix)]
#[test]
fn a_save_over_a_read_only_file_is_refused_and_leaves_it() {
    use std::os::unix::fs::PermissionsExt;
    let ws = temp("readonly");
    std::fs::write(ws.join("ro.txt"), "keep\n").unwrap();
    std::fs::set_permissions(ws.join("ro.txt"), std::fs::Permissions::from_mode(0o444)).unwrap();
    // Root may write any file, so there is nothing to refuse.
    if std::fs::OpenOptions::new()
        .write(true)
        .open(ws.join("ro.txt"))
        .is_ok()
    {
        return;
    }
    assert!(write(&ws, "ro.txt", "changed\n", &root_of(&ws)).is_err());
    assert_eq!(std::fs::read(ws.join("ro.txt")).unwrap(), b"keep\n");
}

#[cfg(unix)]
#[test]
fn a_save_keeps_a_private_file_private() {
    use std::os::unix::fs::PermissionsExt;
    let ws = temp("private");
    std::fs::write(ws.join(".env"), "KEY=one\n").unwrap();
    std::fs::set_permissions(ws.join(".env"), std::fs::Permissions::from_mode(0o600)).unwrap();
    write(&ws, ".env", "KEY=two\n", &root_of(&ws)).unwrap();
    let mode = std::fs::metadata(ws.join(".env"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(std::fs::read(ws.join(".env")).unwrap(), b"KEY=two\n");
}
