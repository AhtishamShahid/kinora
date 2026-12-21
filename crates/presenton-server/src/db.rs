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
use sqlx::{Executor, SqlitePool};

pub type Db = SqlitePool;

/// Alembic revision of the schema in `schema/sqlite.sql`.
pub const ALEMBIC_HEAD: &str = "026c0ba8b35c";

const SCHEMA: &str = include_str!("../schema/sqlite.sql");

/// Open (creating if needed) and bring the database to the current schema.
pub async fn connect(url: &str) -> Result<Db> {
    let Some(path) = url.strip_prefix("sqlite://") else {
        bail!("unsupported DATABASE_URL scheme (only sqlite:// is supported so far): {url}");
    };
    let path = path.trim_start_matches('/');
    let path = format!("/{path}");
    if let Some(parent) = std::path::Path::new(&path).parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{path}"))?
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new().max_connections(8).connect_with(opts).await?;
    migrate(&pool).await?;
    Ok(pool)
}

async fn migrate(pool: &Db) -> Result<()> {
    let has_version: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='alembic_version')",
    )
    .fetch_one(pool)
    .await?;
    if !has_version {
        let tables: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE type='table'")
            .fetch_one(pool)
            .await?;
        if tables > 0 {
            bail!("database has tables but no alembic_version; refusing to adopt it");
        }
        let mut tx = pool.begin().await?;
        tx.execute(SCHEMA).await.context("creating schema")?;
        tx.commit().await?;
        tracing::info!(revision = ALEMBIC_HEAD, "created database schema");
        return Ok(());
    }
    let version: Option<String> = sqlx::query_scalar("SELECT version_num FROM alembic_version")
        .fetch_optional(pool)
        .await?;
    match version.as_deref() {
        Some(ALEMBIC_HEAD) => Ok(()),
        other => bail!(
            "database is at alembic revision {other:?}, expected {ALEMBIC_HEAD}; \
             older databases are not migrated yet (start the previous Presenton once to upgrade it)"
        ),
    }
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
