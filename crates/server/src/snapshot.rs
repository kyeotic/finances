//! Copies of the database file: the hourly snapshot for restic, `finances copy`, and the one that
//! encrypts a database from before `DATABASE_ENCRYPTION_KEY`.
//!
//! Copying a live SQLite file can capture a torn database, so SQLite writes the copy: `VACUUM INTO`
//! a temp file (a read on its own connection, so it never blocks the store), fsync, then rename, so
//! a file under its final name is always complete. A copy has the database's own key.

use crate::sqlexec::{DbKey, connect};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Writes one snapshot of `db_path` into `dir` and returns its path.
pub fn snapshot(db_path: &Path, key: Option<&DbKey>, dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = db_path
        .file_name()
        .context("DATABASE_PATH must name a file")?;
    let dest = dir.join(name);
    // Never overwrite the live database (SNAPSHOT_DIR set to the database's own directory).
    if let (Ok(a), Ok(b)) = (db_path.canonicalize(), dir.canonicalize()) {
        ensure!(
            a != b.join(name),
            "SNAPSHOT_DIR {} would overwrite the database itself",
            dir.display()
        );
    }
    write(&dest, |tmp| vacuum_into(db_path, key, tmp))?;
    Ok(dest)
}

/// `finances copy`: a checked copy at `dest`, which must not exist yet. `plain`: without encryption.
pub fn copy(db_path: &Path, key: Option<&DbKey>, dest: &Path, plain: bool) -> Result<()> {
    ensure!(!dest.exists(), "{} exists already", dest.display());
    write(dest, |tmp| {
        if plain && key.is_some() {
            let conn = connect(db_path, key, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            export(&conn, tmp, None)?;
            check(&connect(tmp, None, OpenFlags::SQLITE_OPEN_READ_ONLY)?)
        } else {
            vacuum_into(db_path, key, tmp)?;
            check(&connect(tmp, key, OpenFlags::SQLITE_OPEN_READ_ONLY)?)
        }
    })
}

/// Encrypts the database at `path` if it's still a plain one. Returns whether it was. Nothing else
/// may have it open. The plain file is replaced only once the encrypted one is complete and checked.
pub fn encrypt_in_place(path: &Path, key: &DbKey) -> Result<bool> {
    if !is_plain(path)? {
        return Ok(false);
    }
    let conn = connect(path, None, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    // Folds the WAL into the file and deletes it: left behind, it would be plain text next to a
    // database it doesn't belong to. SQLite refuses while another connection is open.
    let mode: String = conn
        .pragma_update_and_check(None, "journal_mode", "DELETE", |r| r.get(0))
        .context("the database is in use")?;
    ensure!(mode == "delete", "the database is in use");
    write(path, |tmp| {
        export(&conn, tmp, Some(key))?;
        let encrypted = connect(tmp, Some(key), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        check(&encrypted)?;
        ensure!(
            row_counts(&encrypted)? == row_counts(&conn)?,
            "the encrypted copy doesn't have the same rows"
        );
        Ok(())
    })?;
    Ok(true)
}

/// Has `fill` write a temp file next to `dest`, then puts it in `dest`'s place.
fn write(dest: &Path, fill: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let name = dest.file_name().context("the copy needs a file name")?;
    let dir = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = dir.join(format!(".{}.snapshot-tmp", name.to_string_lossy()));
    let _ = std::fs::remove_file(&tmp); // VACUUM INTO refuses an existing file
    if let Err(e) = fill(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::File::open(&tmp)?.sync_all()?;
    std::fs::rename(&tmp, dest).with_context(|| format!("replacing {}", dest.display()))?;
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?; // make the rename itself durable
    Ok(())
}

fn vacuum_into(db_path: &Path, key: Option<&DbKey>, dest: &Path) -> Result<()> {
    let conn = connect(db_path, key, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.execute("VACUUM INTO ?1", [utf8(dest)?])
        .context("VACUUM INTO")?;
    Ok(())
}

/// Copies `conn`'s database into a new file with another key, or with none.
fn export(conn: &Connection, dest: &Path, key: Option<&DbKey>) -> Result<()> {
    // ATTACH creates a file only on a connection that may create its own database too.
    let mut new = std::fs::OpenOptions::new();
    new.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut new, 0o600);
    new.open(dest)
        .with_context(|| format!("creating {}", dest.display()))?;
    let key = key.map(DbKey::literal).unwrap_or_default();
    conn.execute("ATTACH DATABASE ?1 AS copy KEY ?2", [utf8(dest)?, &key])?;
    // One transaction, so a write in between can't tear the copy.
    conn.execute_batch("BEGIN")?;
    conn.query_row("SELECT sqlcipher_export('copy')", [], |_| Ok(()))
        .context("sqlcipher_export")?;
    conn.execute_batch("COMMIT; DETACH DATABASE copy")?;
    Ok(())
}

fn utf8(path: &Path) -> Result<&str> {
    path.to_str().context("the path must be valid UTF-8")
}

fn check(conn: &Connection) -> Result<()> {
    let found: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    ensure!(
        found == "ok",
        "the copy failed its integrity check: {found}"
    );
    Ok(())
}

fn row_counts(conn: &Connection) -> Result<Vec<(String, i64)>> {
    let names: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    names
        .into_iter()
        .map(|name| {
            let sql = format!("SELECT COUNT(*) FROM \"{name}\"");
            let rows = conn.query_row(&sql, [], |r| r.get(0))?;
            Ok((name, rows))
        })
        .collect()
}

/// Whether there's an unencrypted database at `path`. An encrypted one starts with random bytes.
fn is_plain(path: &Path) -> Result<bool> {
    use std::io::Read;
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let mut start = Vec::new();
    file.take(16).read_to_end(&mut start)?;
    Ok(start == b"SQLite format 3\0")
}

/// Snapshots now and then every `every`, in the background. Failures are logged, never fatal.
pub fn spawn(db_path: PathBuf, key: Option<DbKey>, dir: PathBuf, every: Duration) {
    tracing::info!(dir = %dir.display(), every_secs = every.as_secs(), "snapshots on");
    tokio::spawn(async move {
        loop {
            let (db, k, d) = (db_path.clone(), key.clone(), dir.clone());
            let started = Instant::now();
            match tokio::task::spawn_blocking(move || snapshot(&db, k.as_ref(), &d)).await {
                Ok(Ok(path)) => tracing::info!(
                    path = %path.display(),
                    ms = started.elapsed().as_millis() as u64,
                    "snapshot written"
                ),
                Ok(Err(e)) => tracing::error!(error = %format!("{e:#}"), "snapshot failed"),
                Err(e) => tracing::error!(error = %e, "snapshot task panicked"),
            }
            tokio::time::sleep(every).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlexec::Db;
    use crate::store::Database;
    use finances_sql::{Sql, Stmt, params};

    const READ: OpenFlags = OpenFlags::SQLITE_OPEN_READ_ONLY;

    fn temp_dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("finances-snapshot-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn key(byte: &str) -> DbKey {
        DbKey::from_hex(&byte.repeat(32)).unwrap()
    }

    async fn add_user(db: &Db, id: &str) {
        db.batch(vec![Stmt::new(
            "INSERT INTO users (id, email) VALUES (?, 'someone@example.test')",
            params![id],
        )])
        .await
        .unwrap();
    }

    fn users(conn: &Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))
            .unwrap()
    }

    fn holds(path: &Path, text: &str) -> bool {
        let bytes = std::fs::read(path).unwrap();
        bytes.windows(text.len()).any(|w| w == text.as_bytes())
    }

    #[tokio::test]
    async fn a_snapshot_has_the_rows_and_the_databases_key() {
        let dir = temp_dir();
        let db_path = dir.join("finances.db");
        let key = key("a1");
        let db = Db::open(&db_path, Some(&key)).unwrap();
        let _database = Database::open(db.clone()).await.unwrap(); // migrations
        add_user(&db, "u1").await;

        let backup = dir.join("backup");
        let path = snapshot(&db_path, Some(&key), &backup).unwrap();
        assert_eq!(path, backup.join("finances.db"));
        // A second run replaces the first.
        add_user(&db, "u2").await;
        snapshot(&db_path, Some(&key), &backup).unwrap();

        let snap = connect(&path, Some(&key), READ).unwrap();
        check(&snap).unwrap();
        assert_eq!(users(&snap), 2);
        for file in [&path, &db_path, &dir.join("finances.db-wal")] {
            assert!(!holds(file, "someone@example.test"), "{}", file.display());
        }
        let leftovers: Vec<_> = std::fs::read_dir(&backup)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("finances.db")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_plain_database_is_encrypted_once_with_its_unfolded_writes() {
        let dir = temp_dir();
        let live = dir.join("live.db");
        let db = Db::open(&live, None).unwrap();
        let _database = Database::open(db.clone()).await.unwrap();
        add_user(&db, "u1").await;
        // As after a crash: the last writes are only in the WAL.
        let path = dir.join("finances.db");
        std::fs::copy(&live, &path).unwrap();
        std::fs::copy(dir.join("live.db-wal"), dir.join("finances.db-wal")).unwrap();

        let key = key("a1");
        assert!(encrypt_in_place(&path, &key).unwrap());
        assert!(!holds(&path, "someone@example.test"));
        assert!(!dir.join("finances.db-wal").exists());
        assert!(!encrypt_in_place(&path, &key).unwrap(), "only once");

        let db = Db::open(&path, Some(&key)).unwrap();
        Database::open(db.clone()).await.unwrap();
        add_user(&db, "u2").await;
        assert_eq!(users(&connect(&path, Some(&key), READ).unwrap()), 2);
        for wrong in [Some(self::key("b2")), None] {
            let err = Db::open(&path, wrong.as_ref()).err().unwrap();
            assert!(
                format!("{err:#}").contains("DATABASE_ENCRYPTION_KEY"),
                "{err:#}"
            );
        }

        let plain = dir.join("plain.db");
        copy(&path, Some(&key), &plain, true).unwrap();
        assert_eq!(users(&connect(&plain, None, READ).unwrap()), 2);
        assert!(copy(&path, Some(&key), &plain, true).is_err(), "exists");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_database_in_use_is_left_as_it_is() {
        let dir = temp_dir();
        let path = dir.join("finances.db");
        let db = Db::open(&path, None).unwrap();
        let _database = Database::open(db.clone()).await.unwrap();
        assert!(encrypt_in_place(&path, &key("a1")).is_err());
        add_user(&db, "u1").await;
        assert_eq!(users(&connect(&path, None, READ).unwrap()), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refuses_to_overwrite_the_database() {
        let dir = temp_dir();
        let db_path = dir.join("finances.db");
        Connection::open(&db_path)
            .unwrap()
            .execute_batch("CREATE TABLE t (x)")
            .unwrap();
        let err = snapshot(&db_path, None, &dir).unwrap_err();
        assert!(err.to_string().contains("overwrite the database"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
