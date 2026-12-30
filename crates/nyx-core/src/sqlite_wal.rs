//! Opening the SQLite files that more than one part of the app uses at once.

use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{Connection, ErrorCode};

const WAIT: Duration = Duration::from_secs(5);

/// Open (or create) `path` in WAL mode, waiting up to five seconds for a lock.
///
/// A transaction that will write should start with `BEGIN IMMEDIATE`. In WAL
/// mode one that reads first (an FTS5 delete does) fails at once, with no
/// wait, if another connection commits in between.
pub fn open_wal(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(WAIT)?;
    let deadline = Instant::now() + WAIT;
    // The first switch to WAL needs the file to itself, and SQLite can report
    // it busy without using the timeout above.
    loop {
        match conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;") {
            Err(e)
                if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
            Ok(()) => return Ok(conn),
        }
    }
}
