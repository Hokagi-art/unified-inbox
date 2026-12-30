//! Forward only schema migrations, tracked in SQLite's `user_version`.

use rusqlite::Connection;

use unified_core::{Error, Result};

use crate::db::map_sql;

/// One migration step.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    /// Version this step brings the database to.
    pub version: u32,
    /// Name, for the log.
    pub name: &'static str,
    /// SQL to run.
    pub sql: &'static str,
}

/// Every migration, in order. Never edit a shipped step; add a new one.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "init",
        sql: include_str!("../migrations/0001_init.sql"),
    },
    Migration {
        version: 2,
        name: "outbox_client_ref",
        sql: include_str!("../migrations/0002_outbox_client_ref.sql"),
    },
    Migration {
        version: 3,
        name: "thread_read_receipts",
        sql: include_str!("../migrations/0003_thread_read_receipts.sql"),
    },
    Migration {
        version: 4,
        name: "platform_read_receipts",
        sql: include_str!("../migrations/0004_platform_read_receipts.sql"),
    },
    Migration {
        version: 5,
        name: "folders",
        sql: include_str!("../migrations/0005_folders.sql"),
    },
    Migration {
        version: 6,
        name: "drafts",
        sql: include_str!("../migrations/0006_drafts.sql"),
    },
    Migration {
        version: 7,
        name: "attachment_preview",
        sql: include_str!("../migrations/0007_attachment_preview.sql"),
    },
];

/// The newest schema version this build knows.
pub fn latest_version() -> u32 {
    MIGRATIONS.last().map(|step| step.version).unwrap_or(0)
}

/// Bring a database up to [`latest_version`].
///
/// Each step runs inside a transaction together with the `user_version` bump, so a failed
/// migration leaves the file at the previous version.
pub fn apply(conn: &mut Connection) -> Result<u32> {
    let current: u32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(map_sql)?;

    for migration in MIGRATIONS.iter().filter(|step| step.version > current) {
        let tx = conn.transaction().map_err(map_sql)?;
        tx.execute_batch(migration.sql).map_err(map_sql)?;
        tx.pragma_update(None, "user_version", migration.version)
            .map_err(map_sql)?;
        tx.commit().map_err(map_sql)?;
        tracing_version(migration);
    }

    let version: u32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(map_sql)?;
    if version > latest_version() {
        return Err(Error::Storage(format!(
            "database is at schema version {version} but this build knows {}",
            latest_version()
        )));
    }
    Ok(version)
}

fn tracing_version(_migration: &Migration) {
    // Deliberately silent: the storage crate does not depend on a logging framework.
    // Callers log the returned version.
}
