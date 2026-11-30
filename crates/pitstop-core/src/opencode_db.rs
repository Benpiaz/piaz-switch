//! OpenCode's database, `opencode.db` in its data folder
//! (`~/.local/share/opencode`, or under `XDG_DATA_HOME`), where it keeps the
//! API key of a provider in the `credential` table (seen on OpenCode 2.2.5,
//! 2026-11): one row per saved key, `integration_id` naming the provider
//! (`deepseek`), `value` JSON `{type, key}`, `active` 1 on the row in use.
//! OpenCode reads the key when a session starts.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use crate::error::{Error, Result};

const BUSY: Duration = Duration::from_secs(3);

/// The row OpenCode uses for an integration: the active one, else the newest.
const IN_USE: &str = "SELECT id, value FROM credential WHERE integration_id = ?1 \
                      ORDER BY active DESC, time_updated DESC LIMIT 1";

/// Where OpenCode keeps its database for a user whose home is `home`.
/// `xdg_data_home` is `XDG_DATA_HOME`, which OpenCode follows when it is set.
pub fn path(home: &Path, xdg_data_home: Option<&Path>) -> PathBuf {
    xdg_data_home
        .filter(|dir| dir.is_absolute())
        .map_or_else(|| home.join(".local").join("share"), Path::to_path_buf)
        .join("opencode")
        .join("opencode.db")
}

fn db_err(db: &Path, e: rusqlite::Error) -> Error {
    Error::InvalidData(format!("{}: {e}", db.display()))
}

fn open(db: &Path, flags: OpenFlags) -> Result<Connection> {
    let conn = Connection::open_with_flags(db, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| db_err(db, e))?;
    conn.busy_timeout(BUSY).map_err(|e| db_err(db, e))?;
    Ok(conn)
}

/// The `value` of `integration`'s credential in use; None when there is no
/// database or no such credential.
pub fn get(db: &Path, integration: &str) -> Result<Option<String>> {
    if !db.is_file() {
        return Ok(None);
    }
    let conn = open(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.query_row(IN_USE, [integration], |row| row.get::<_, String>(1))
        .optional()
        .map_err(|e| db_err(db, e))
}

/// Make `value` the credential `integration` uses, by rewriting the row in
/// use. A database without one is refused rather than given a row OpenCode
/// never made: the user adds the key in OpenCode once first.
pub fn put(db: &Path, integration: &str, value: &str) -> Result<()> {
    if !db.is_file() {
        return Err(Error::InvalidData(format!(
            "{} is not there; add a key in OpenCode once first",
            db.display()
        )));
    }
    let mut conn = open(db, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    // Taken for writing from the start: a read that later turns into a write
    // can be refused as busy while OpenCode writes too.
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| db_err(db, e))?;
    let in_use: Option<String> = tx
        .query_row(IN_USE, [integration], |row| row.get(0))
        .optional()
        .map_err(|e| db_err(db, e))?;
    let Some(id) = in_use else {
        return Err(Error::InvalidData(format!(
            "OpenCode holds no {integration} key; add one in OpenCode once first"
        )));
    };
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    tx.execute(
        "UPDATE credential SET value = ?1, time_updated = ?2 WHERE id = ?3",
        rusqlite::params![value, now_ms, id],
    )
    .map_err(|e| db_err(db, e))?;
    tx.commit().map_err(|e| db_err(db, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("opencode.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE credential (id text PRIMARY KEY, integration_id text, label text NOT NULL, \
             value text NOT NULL, connector_id text, method_id text, active integer, \
             time_created integer NOT NULL, time_updated integer NOT NULL);",
        )
        .unwrap();
        (dir, db)
    }

    #[test]
    fn put_rewrites_the_row_in_use_and_leaves_others_alone() {
        let (_dir, db) = database();
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "INSERT INTO credential VALUES ('a','deepseek','DeepSeek','OLD',NULL,NULL,1,1,1), \
             ('b','deepseek','Spare','SPARE',NULL,NULL,0,1,1), \
             ('c','openai','OpenAI','GPT',NULL,NULL,1,1,1);",
        )
        .unwrap();
        put(&db, "deepseek", "NEW").unwrap();
        assert_eq!(get(&db, "deepseek").unwrap().as_deref(), Some("NEW"));
        let value = |id: &str| -> String {
            conn.query_row("SELECT value FROM credential WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!((value("b"), value("c")), ("SPARE".into(), "GPT".into()));
    }

    #[test]
    fn put_adds_no_row_of_its_own() {
        let (_dir, db) = database();
        assert_eq!(get(&db, "deepseek").unwrap(), None);
        assert!(put(&db, "deepseek", "KEY").is_err());
        let rows: i64 = Connection::open(&db)
            .unwrap()
            .query_row("SELECT count(*) FROM credential", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn a_missing_database_is_nobody_signed_in_and_takes_no_key() {
        let missing = Path::new("/no/such/opencode.db");
        assert_eq!(get(missing, "deepseek").unwrap(), None);
        assert!(put(missing, "deepseek", "KEY").is_err());
    }

    #[test]
    fn the_database_is_under_xdg_data_home_when_that_is_set() {
        let home = Path::new("/home/u");
        assert_eq!(
            path(home, None),
            Path::new("/home/u/.local/share/opencode/opencode.db")
        );
        let xdg = std::env::temp_dir().join("xdg");
        assert_eq!(
            path(home, Some(&xdg)),
            xdg.join("opencode").join("opencode.db")
        );
        // A relative one is not a place: the default stands.
        assert_eq!(path(home, Some(Path::new("rel"))), path(home, None));
    }
}
