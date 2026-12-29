//! Database access. The schema is the old stack's, byte for byte, so an
//! existing `fastapi.db` keeps working and the old stack can still open a
//! database this server created.
//!
//! Conventions inherited from SQLAlchemy: UUIDs are `CHAR(32)` lowercase hex
//! without dashes, datetimes are naive UTC text (see [`crate::time`]), JSON
//! columns are text, booleans are 0/1.

use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::SqlitePool;

pub type Db = SqlitePool;

/// Alembic revision of the schema in `schema/sqlite.sql`.
pub const ALEMBIC_HEAD: &str = "026c0ba8b35c";


/// Open (creating if needed) and bring the database to the current schema.
pub async fn connect(url: &str) -> Result<Db> {
    let Some(path) = url.strip_prefix("sqlite://") else {
        // Without the address: it may have a password.
        let scheme = url.split_once("://").map_or("no scheme", |(scheme, _)| scheme);
        bail!("DATABASE_URL must begin with sqlite://, the only database that Kinora supports (found: {scheme})");
    };
    let path = path.trim_start_matches('/');
    // On Windows an absolute path starts with a drive instead of a slash.
    let path = if std::path::Path::new(path).is_absolute() { path.to_owned() } else { format!("/{path}") };
    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{path}"))?;
    let path = opts.get_filename().to_owned();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let opts = opts
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new().max_connections(8).connect_with(opts).await?;
    migrate(&pool, &path).await?;
    Ok(pool)
}

/// Create the schema in an empty database, or upgrade an older one through
/// the old stack's alembic chain (see [`crate::migrations`]).
async fn migrate(pool: &Db, path: &std::path::Path) -> Result<()> {
    let mut conn = pool.acquire().await?;
    let outcome = crate::migrations::migrate(&mut conn, Some(path)).await;
    if outcome.is_err() {
        // The connection may have been left with foreign keys off; don't reuse it.
        conn.close_on_drop();
    }
    outcome?;
    Ok(())
}

/// A transaction that reads before it writes. It takes the write lock at once: one that asks for it
/// after reading fails with "database is locked" as soon as somebody else has written.
pub async fn begin_write(db: &Db) -> sqlx::Result<sqlx::Transaction<'static, sqlx::Sqlite>> {
    let db = db.clone();
    // Its own task runs to the end: given up halfway (the client is gone), sqlx would put the
    // connection back with the transaction open. Finished, it is rolled back when nobody takes it.
    tokio::spawn(async move { db.begin_with("BEGIN IMMEDIATE").await }).await.map_err(|_| sqlx::Error::WorkerCrashed)?
}

/// `uuid.UUID` as SQLAlchemy stores it on SQLite.
#[must_use]
pub fn uuid_db(u: uuid::Uuid) -> String {
    u.simple().to_string()
}

/// Parse a stored `CHAR(32)` id (or a dashed one).
#[must_use]
pub fn uuid_from_db(s: &str) -> Option<uuid::Uuid> {
    uuid::Uuid::parse_str(s).ok()
}

/// Lowercase hex, as Python's `bytes.hex()` / `secrets.token_hex`.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
        s
    })
}
