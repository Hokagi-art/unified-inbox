//! Opening and migrating the database file.

use std::path::Path;
use std::sync::Arc;

use rusqlite::Connection;

use unified_core::{Error, Result};

use crate::at_rest::BodyCipher;
use crate::migrations;

/// Translate a `rusqlite` failure into the project error type.
pub fn map_sql(error: rusqlite::Error) -> Error {
    // A constraint violation is the caller's problem, not a broken database: keep it as its own
    // kind so a duplicate provider message id can be handled instead of logged as storage damage.
    if let rusqlite::Error::SqliteFailure(failure, _) = &error {
        if failure.code == rusqlite::ErrorCode::ConstraintViolation {
            return Error::Conflict(error.to_string());
        }
    }
    Error::Storage(error.to_string())
}

/// A device database: one SQLite file, one connection, an optional body cipher.
///
/// SQLite is opened in WAL mode with foreign keys on. The connection is not `Sync`, which
/// is why the Android bridge owns one `Store` per thread and serializes access through it.
pub struct Database {
    conn: Connection,
    cipher: Option<Arc<dyn BodyCipher>>,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("cipher", &self.cipher.is_some())
            .finish()
    }
}

impl Database {
    /// An in-memory database, for tests and for the first run before a file exists.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().map_err(map_sql)?;
        let db = Self { conn, cipher: None };
        db.tune()?;
        Ok(db)
    }

    /// Open or create a database file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path).map_err(map_sql)?;
        let db = Self { conn, cipher: None };
        db.tune()?;
        Ok(db)
    }

    /// Open a database file encrypted with SQLCipher.
    ///
    /// Only available with the `sqlcipher` feature. The key is a hex string of 64
    /// characters, which is what the Android keystore hands over.
    #[cfg(feature = "sqlcipher")]
    pub fn open_encrypted(path: impl AsRef<Path>, hex_key: &str) -> Result<Self> {
        let conn = Connection::open(path).map_err(map_sql)?;
        crate::at_rest::apply_sqlcipher_key(&conn, hex_key)?;
        // Deleted rows are overwritten instead of being left in free pages, where a copy of the
        // file could still contain them. Only meaningful on an encrypted file, which is why it is
        // not set on the plain open.
        conn.execute_batch("PRAGMA secure_delete = ON;")
            .map_err(map_sql)?;
        let db = Self { conn, cipher: None };
        db.tune()?;
        Ok(db)
    }

    /// Open an encrypted database, or explain that this build cannot.
    #[cfg(not(feature = "sqlcipher"))]
    pub fn open_encrypted(_path: impl AsRef<Path>, _hex_key: &str) -> Result<Self> {
        Err(Error::Unsupported(
            "this build has no SQLCipher support; rebuild with --features sqlcipher".to_owned(),
        ))
    }

    /// Attach a cipher, so message bodies are sealed inside the file as well as by it.
    pub fn with_cipher(mut self, cipher: Arc<dyn BodyCipher>) -> Self {
        self.cipher = Some(cipher);
        self
    }

    /// The body cipher, when one is configured.
    pub fn cipher(&self) -> Option<Arc<dyn BodyCipher>> {
        self.cipher.clone()
    }

    /// Borrow the connection, for a repository that needs it.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Mutably borrow the connection, which migrations need.
    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Run pending migrations and return the resulting schema version.
    pub fn migrate(&mut self) -> Result<u32> {
        migrations::apply(&mut self.conn)
    }

    /// Fold the write-ahead log back into the database file.
    ///
    /// Worth doing after a heavy sync and when the app goes idle: the WAL grows while messages
    /// are written, and a device that is left alone should not carry a large one.
    pub fn checkpoint(&self) -> Result<()> {
        self.conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(map_sql)
    }

    /// The schema version of the file.
    pub fn schema_version(&self) -> Result<u32> {
        self.conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(map_sql)
    }

    fn tune(&self) -> Result<()> {
        self.conn
            .execute_batch(
                "PRAGMA foreign_keys = ON;\n\
                 PRAGMA journal_mode = WAL;\n\
                 PRAGMA synchronous = NORMAL;\n\
                 PRAGMA busy_timeout = 5000;",
            )
            .map_err(map_sql)
    }
}
