//! The `finances_sql::Sql` executor for the server: a local SQLite file (WAL), the system of
//! record, or an in-memory database in tests. SQLCipher encrypts the file with `DATABASE_ENCRYPTION_KEY`.

use anyhow::{Context, Result as AnyResult, ensure};
use finances_sql::{Row, Sql, SqlError, SqlValue, Stmt};
use rusqlite::types::{ToSqlOutput, Value, ValueRef};
use rusqlite::{Connection, OpenFlags, ToSql};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// The key the database file is encrypted with.
#[derive(Clone)]
pub struct DbKey(String);

impl DbKey {
    /// The format `finances secrets init` writes: 64 hex characters.
    pub fn from_hex(s: &str) -> AnyResult<DbKey> {
        let s = s.trim();
        ensure!(
            s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()),
            "DATABASE_ENCRYPTION_KEY must be 32 bytes as 64 hex characters"
        );
        Ok(DbKey(s.into()))
    }

    /// As SQLCipher takes a key that is used as it is, not as a password.
    pub fn literal(&self) -> String {
        format!("x'{}'", self.0)
    }
}

/// Opens the database file at `path`. `None`: it isn't encrypted.
pub fn connect(path: &Path, key: Option<&DbKey>, flags: OpenFlags) -> AnyResult<Connection> {
    let conn = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    if let Some(key) = key {
        conn.pragma_update(None, "key", key.literal())?;
    }
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    // Any key is accepted until the first read.
    conn.query_row("SELECT COUNT(*) FROM sqlite_schema", [], |_| Ok(()))
        .with_context(|| match key {
            Some(_) => "DATABASE_ENCRYPTION_KEY doesn't open it",
            None => "it isn't a database, or it's encrypted and needs DATABASE_ENCRYPTION_KEY",
        })?;
    Ok(conn)
}

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
}

struct Param<'a>(&'a SqlValue);

impl ToSql for Param<'_> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(match self.0 {
            SqlValue::Null => ToSqlOutput::Owned(Value::Null),
            SqlValue::Int(n) => ToSqlOutput::Owned(Value::Integer(*n)),
            SqlValue::Real(f) => ToSqlOutput::Owned(Value::Real(*f)),
            SqlValue::Text(s) => ToSqlOutput::Borrowed(ValueRef::Text(s.as_bytes())),
        })
    }
}

fn db_err(e: rusqlite::Error) -> SqlError {
    SqlError::Db(e.to_string())
}

impl Db {
    pub fn open(path: &Path, key: Option<&DbKey>) -> AnyResult<Self> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
        Ok(Self::init(connect(path, key, flags)?)?)
    }

    #[cfg(test)]
    pub fn in_memory() -> Result<Self, SqlError> {
        Self::init(Connection::open_in_memory().map_err(db_err)?)
    }

    fn init(conn: Connection) -> Result<Self, SqlError> {
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(db_err)?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(db_err)?;
        // 64 MB, which holds the whole database: decrypting a page again on every read makes the
        // larger queries several times slower.
        conn.pragma_update(None, "cache_size", -65536)
            .map_err(db_err)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn run_query(conn: &Connection, stmt: &Stmt) -> Result<Vec<Row>, SqlError> {
        let mut st = conn.prepare(&stmt.sql).map_err(db_err)?;
        let n = st.column_count();
        let params: Vec<Param> = stmt.params.iter().map(Param).collect();
        let mut rows = st
            .query(rusqlite::params_from_iter(params.iter()))
            .map_err(db_err)?;
        let mut out = Vec::new();
        while let Some(r) = rows.next().map_err(db_err)? {
            let mut row = Vec::with_capacity(n);
            for i in 0..n {
                row.push(match r.get_ref(i).map_err(db_err)? {
                    ValueRef::Null => SqlValue::Null,
                    ValueRef::Integer(v) => SqlValue::Int(v),
                    ValueRef::Real(v) => SqlValue::Real(v),
                    ValueRef::Text(t) => SqlValue::Text(String::from_utf8_lossy(t).into_owned()),
                    ValueRef::Blob(_) => {
                        return Err(SqlError::Column {
                            index: i,
                            msg: "blobs aren't supported".into(),
                        });
                    }
                });
            }
            out.push(Row(row));
        }
        Ok(out)
    }
}

impl Sql for Db {
    async fn query(&self, stmt: Stmt) -> Result<Vec<Row>, SqlError> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        Self::run_query(&conn, &stmt)
    }

    async fn batch(&self, stmts: Vec<Stmt>) -> Result<Vec<u64>, SqlError> {
        let mut conn = self.conn.lock().expect("sqlite mutex poisoned");
        let tx = conn.transaction().map_err(db_err)?;
        let mut changes = Vec::with_capacity(stmts.len());
        for s in &stmts {
            let params: Vec<Param> = s.params.iter().map(Param).collect();
            let n = tx
                .execute(&s.sql, rusqlite::params_from_iter(params.iter()))
                .map_err(db_err)?;
            changes.push(n as u64);
        }
        tx.commit().map_err(db_err)?;
        Ok(changes)
    }
}
