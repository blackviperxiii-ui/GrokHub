use std::path::PathBuf;

use super::*;

struct Tmp(PathBuf);

impl Tmp {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-amr-index-{label}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn db(&self) -> PathBuf {
        self.0.join(INDEX_FILE)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn node(id: &str, body: &str) -> Node {
    Node::from_markdown(&format!(
        "---\nid: {id}\ntype: fact\ncreated: x\nupdated: x\nsource: s\nconfidence: 0.9\ntags: []\n---\n{body}"
    ))
    .unwrap()
}

/// A v1 index: three columns, no `nodes_meta`, `user_version` 0.
fn write_v1(path: &Path, extra: &str) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(&format!(
        "CREATE VIRTUAL TABLE nodes_fts USING fts5(id UNINDEXED, body, tags);
         INSERT INTO nodes_fts VALUES ('old-1', 'Uses helix editor', 'reflect');
         INSERT INTO nodes_fts VALUES ('old-2', 'Plays chess', '');
         {extra}"
    ))
    .unwrap();
}

fn user_version(conn: &Connection) -> i32 {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn a_file_index_is_wal_with_a_five_second_wait() {
    let tmp = Tmp::new("wal");
    let index = AmrIndex::open(&tmp.db()).unwrap();
    let mode: String = index
        .conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    let wait: i64 = index
        .conn
        .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
        .unwrap();
    assert_eq!((mode.as_str(), wait), ("wal", 5000));
}

#[test]
fn the_v1_move_keeps_every_row_and_marks_v2() {
    let tmp = Tmp::new("move");
    write_v1(&tmp.db(), "");
    let index = AmrIndex::open(&tmp.db()).unwrap();
    assert_eq!(index.ids().unwrap(), ["old-1", "old-2"]);
    assert_eq!(index.search("helix").unwrap(), ["old-1"]);
    assert_eq!(index.meta("old-2").unwrap().unwrap().id, "old-2");
    assert_eq!(user_version(&index.conn), 2);
}

/// The second old row can't be inserted into the new tables: the move has
/// already dropped the old table and written a row by then.
#[test]
fn a_failed_v1_move_rolls_back_to_the_old_rows_and_version() {
    let tmp = Tmp::new("rollback");
    write_v1(&tmp.db(), "");
    let mut conn = Connection::open(tmp.db()).unwrap();
    conn.authorizer(Some({
        let mut meta_inserts = 0;
        move |ctx: rusqlite::hooks::AuthContext<'_>| {
            if let rusqlite::hooks::AuthAction::Insert { table_name } = ctx.action
                && table_name == "nodes_meta"
            {
                meta_inserts += 1;
                if meta_inserts == 2 {
                    return rusqlite::hooks::Authorization::Deny;
                }
            }
            rusqlite::hooks::Authorization::Allow
        }
    }))
    .unwrap();
    let index = AmrIndex { conn };
    index.create().unwrap_err();
    drop(index);

    let conn = Connection::open(tmp.db()).unwrap();
    assert_eq!(user_version(&conn), 0);
    let rows: Vec<(String, String, String)> = conn
        .prepare("SELECT * FROM nodes_fts ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            ("old-1".into(), "Uses helix editor".into(), "reflect".into()),
            ("old-2".into(), "Plays chess".into(), String::new()),
        ]
    );
    drop(conn);

    let index = AmrIndex::open(&tmp.db()).unwrap();
    assert_eq!(
        index.ids().unwrap(),
        ["old-1", "old-2"],
        "the next open finishes the move"
    );
}

#[test]
fn a_failed_replace_all_keeps_the_rows_it_was_replacing() {
    let tmp = Tmp::new("replace");
    let index = AmrIndex::open(&tmp.db()).unwrap();
    index.replace_all(&[node("keep", "Plays chess")]).unwrap();
    index
        .conn
        .execute_batch(
            "CREATE TRIGGER stop BEFORE INSERT ON nodes_meta WHEN NEW.id = 'bad'
             BEGIN SELECT RAISE(ABORT, 'stop'); END;",
        )
        .unwrap();
    index
        .replace_all(&[node("new", "Likes tea"), node("bad", "Likes jam")])
        .unwrap_err();
    assert_eq!(index.ids().unwrap(), ["keep"]);
    assert!(index.meta("keep").unwrap().is_some());

    index.replace_all(&[node("new", "Likes tea")]).unwrap();
    assert_eq!(index.ids().unwrap(), ["new"]);
    assert_eq!(index.meta("keep").unwrap(), None);
}

/// Eight connections open one v1 file at the same time: one moves it, the
/// rest wait, and no row is lost or doubled.
#[test]
fn openers_that_race_on_a_v1_index_all_succeed() {
    let tmp = Tmp::new("race");
    write_v1(&tmp.db(), "");
    let start = std::sync::Barrier::new(8);
    std::thread::scope(|s| {
        for n in 0..8 {
            let (db, start) = (tmp.db(), &start);
            s.spawn(move || {
                start.wait();
                let index = AmrIndex::open(&db).unwrap();
                for _ in 0..20 {
                    index.add(&node(&format!("new-{n}"), "Likes tea")).unwrap();
                }
            });
        }
    });
    let index = AmrIndex::open(&tmp.db()).unwrap();
    assert_eq!(
        index.ids().unwrap(),
        [
            "new-0", "new-1", "new-2", "new-3", "new-4", "new-5", "new-6", "new-7", "old-1",
            "old-2"
        ]
    );
}
