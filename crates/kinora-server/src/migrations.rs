//! The old stack's alembic chain, ported: brings an existing SQLite database
//! to [`HEAD`] exactly as `migrations.py` + `alembic upgrade head` would.
//!
//! * A database with no tables gets `schema/sqlite.sql` (the head schema,
//!   identical to what the chain produces from scratch).
//! * A database at a known revision runs every later step, in order. Each step
//!   mirrors its alembic script, including the script's "skip if the table /
//!   column / index already exists" checks, its data backfills, and SQLite
//!   batch-mode table rebuilds (see [`batch`], which reproduces the
//!   `CREATE TABLE` text SQLAlchemy renders from the reflected table).
//! * `migrations.py` extras: a database stamped with a revision that once
//!   shipped and was later folded away ("orphan") is re-stamped from its
//!   schema, and a database with app tables but no `alembic_version` row
//!   (created by `SQLModel.metadata.create_all` before alembic, or with
//!   `MIGRATE_DATABASE_ON_STARTUP=false`) is stamped with the revision its
//!   schema matches, then upgraded.
//! * Any other revision (most likely written by a newer Kinora) is refused
//!   before anything is written ([`UnknownDatabaseRevision`]).
//!
//! Safety: before the first write the database is copied with `VACUUM INTO`
//! to `<db>.bak-<revision>` (`<db>.bak-unversioned` for a legacy database;
//! `.1`, `.2`, ... is appended if that name is taken by a copy that differs). All steps then run in
//! one transaction with foreign-key enforcement off (as alembic runs them;
//! with it on, `DROP TABLE` during a rebuild would cascade-delete child
//! rows). `alembic_version` is updated after every step inside that
//! transaction. If any step fails the transaction is rolled back, so the
//! database is left exactly as it was (unlike the old stack, whose steps
//! commit one by one); the backup is kept either way.

mod batch;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sqlx::{Connection, Executor, SqliteConnection};

use batch::{Affinity, Batch, ColumnType, ForeignKey, NewColumn};

/// The alembic head this build understands.
pub const HEAD: &str = "026c0ba8b35c";

/// The alembic chain, oldest first.
pub const REVISIONS: [&str; 24] = [
    "00b3c27a13bc", // init
    "f42ad4074449", // presentations.theme
    "82abdbc476a7", // (empty)
    "95b5127e93cd", // template_create_infos
    "c7b70d0f31b1", // chat_history_messages
    "6e4a1b2c3d5f", // template_v2, presentations.version (+ backfill, rebuild)
    "7f5b2c3d4e6a", // slides.ui
    "8a6c4d2e1f30", // template_v2.merged_components
    "9b2d1c4e5f6a", // presentations.fonts
    "1d9a4c7b8e2f", // chat_history_messages.template_v2_id (rebuild)
    "2c8f4a1b9d7e", // template_v2.layouts nullable (rebuild)
    "5d7e9a1b2c3f", // font_uploads
    "3f2a1b4c5d6e", // template_v2 ids to strings (rebuilds + id backfill)
    "4b7c9d0e1f2a", // template_v2.is_default
    "a7d4c9e2f1b3", // async_tasks
    "b8e2f4a7c9d1", // async task status backfill
    "c9f1a2b3d4e5", // user, access_tokens, owner_id everywhere (rebuilds)
    "d0a2b4c6e8f1", // provider_settings, drop user.email
    "e1b3c5d7f9a2", // user.admin_slot (+ primary admin backfill)
    "f3a7c1d9e5b2", // presentations.generation_mode, community_design_ids
    "c6e8f1a3b5d7", // SERVICE_TABLE
    "d2f4a6b8c0e1", // smart generation_mode backfill
    "e4c7a9b2d6f1", // template_v2.theme
    "026c0ba8b35c", // api_keys, drop access_tokens, async_tasks.payload
];

/// Revisions that once shipped and were later folded into others
/// (`migrations.HISTORICAL_ORPHAN_REVISIONS`).
const ORPHAN_REVISIONS: [&str; 11] = [
    "fd2ab04834cc",
    "2d7c8f9a0b1c",
    "4b2c5d6e7f8a",
    "9f1a2b3c4d5e",
    "a4b6c8d0e2f4",
    "a4c6e8f0b2d4",
    "b5d7f9a1c3e5",
    "a7b9d1e3f5c8",
    "b9d3e5f7a1c2",
    "f5b8d1c3a7e9",
    "f6a8c2e4b1d9",
];

const SCHEMA: &str = include_str!("../schema/sqlite.sql");

/// `migrations.UnknownDatabaseRevisionError`.
#[derive(Debug, thiserror::Error)]
#[error(
    "The database is at migration revision {}, which this version of Kinora does not recognize. \
     It was most likely upgraded by a newer Kinora release. The database has not been modified. \
     Update Kinora to the latest version to keep using this data, or point this version at a \
     different database (DATABASE_URL / app data directory).",
    .revisions.iter().map(|r| format!("'{r}'")).collect::<Vec<_>>().join(", ")
)]
pub struct UnknownDatabaseRevision {
    pub revisions: Vec<String>,
}

/// What [`migrate`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Empty database: the head schema was created.
    Created,
    /// Already at head; nothing written.
    UpToDate,
    /// Upgraded in place.
    Upgraded {
        /// Revision found in `alembic_version` (`None`: no row).
        from: Option<String>,
        /// Revision the chain started from after orphan repair / legacy stamping.
        start: Option<String>,
        backup: Option<PathBuf>,
    },
}

/// Bring the database on `conn` to [`HEAD`]. `db_path` is the database file,
/// used for the safety copy (`None` skips it, e.g. for in-memory databases).
pub async fn migrate(conn: &mut SqliteConnection, db_path: Option<&Path>) -> Result<Outcome> {
    let tables = table_names(conn).await?;
    if tables.is_empty() {
        let mut tx = conn.begin().await?;
        tx.execute(SCHEMA).await.context("creating schema")?;
        tx.commit().await?;
        tracing::info!(revision = HEAD, "created database schema");
        return Ok(Outcome::Created);
    }

    let plan = plan(conn, &tables).await?;
    if plan.start.as_deref() == Some(HEAD) && plan.writes.is_empty() {
        return Ok(Outcome::UpToDate);
    }
    let backup = match db_path {
        Some(path) => Some(backup(conn, path, plan.found.as_deref()).await?),
        None => None,
    };

    let fk_on: i64 = sqlx::query_scalar("PRAGMA foreign_keys").fetch_one(&mut *conn).await?;
    conn.execute("PRAGMA foreign_keys = OFF").await?;
    let result = apply(conn, &plan).await;
    if fk_on != 0 {
        conn.execute("PRAGMA foreign_keys = ON").await?;
    }
    if let Err(e) = result {
        let at = plan.found.as_deref().unwrap_or("none");
        return Err(e.context(match &backup {
            Some(b) => format!(
                "database migration failed; the database was left unchanged at revision {at} (backup: {})",
                b.display()
            ),
            None => format!("database migration failed; the database was left unchanged at revision {at}"),
        }));
    }
    tracing::info!(from = ?plan.found, start = ?plan.start, to = HEAD, "migrated database");
    Ok(Outcome::Upgraded { from: plan.found.clone(), start: plan.start.clone(), backup })
}

/// Writes to `alembic_version` decided before the chain runs.
#[derive(Debug)]
enum StampWrite {
    /// `_repair_orphan_alembic_revision`: `UPDATE alembic_version SET version_num = ...`.
    Repair(&'static str),
    /// `_stamp_legacy_database_if_needed`: `alembic stamp <rev>` on an unversioned database.
    Stamp { create_table: bool, revision: &'static str },
}

#[derive(Debug)]
struct Plan {
    found: Option<String>,
    writes: Vec<StampWrite>,
    /// Revision the chain starts after (`None`: from the beginning).
    start: Option<String>,
    /// Whether `alembic_version` exists before any step runs.
    has_version_table: bool,
}

async fn plan(conn: &mut SqliteConnection, tables: &BTreeSet<String>) -> Result<Plan> {
    let has_version_table = tables.contains("alembic_version");
    let (rows, versions): (i64, Vec<String>) = if has_version_table {
        let all: Vec<Option<String>> =
            sqlx::query_scalar("SELECT version_num FROM alembic_version").fetch_all(&mut *conn).await?;
        let rows = i64::try_from(all.len())?;
        (rows, all.into_iter().flatten().filter(|v| !v.is_empty()).collect())
    } else {
        (0, Vec::new())
    };

    // _repair_orphan_alembic_revision
    let mut unknown: Vec<String> = versions
        .iter()
        .filter(|v| !REVISIONS.contains(&v.as_str()) && !ORPHAN_REVISIONS.contains(&v.as_str()))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        unknown.sort();
        return Err(UnknownDatabaseRevision { revisions: unknown }.into());
    }
    if versions.len() > 1 {
        bail!("alembic_version holds several revisions ({}); refusing to migrate", versions.join(", "));
    }
    if rows > 0 && versions.is_empty() {
        bail!("alembic_version holds an empty revision; refusing to migrate");
    }
    let found = versions.first().cloned();
    let mut writes = Vec::new();
    let mut start = found.clone();
    if let Some(v) = &found
        && !REVISIONS.contains(&v.as_str())
    {
        let target = infer_revision(conn, tables).await?;
        tracing::warn!(orphan = %v, target, "alembic revision is no longer in the chain; re-stamping from the schema");
        writes.push(StampWrite::Repair(target));
        start = Some(target.to_string());
    }

    // _stamp_legacy_database_if_needed
    if rows == 0 && tables.iter().any(|t| KNOWN_APP_TABLES.contains(&t.as_str())) {
        let target = infer_revision(conn, tables).await?;
        tracing::warn!(target, "database has app tables but no alembic revision; stamping before upgrading");
        writes.push(StampWrite::Stamp { create_table: !has_version_table, revision: target });
        start = Some(target.to_string());
    }
    Ok(Plan { found, writes, start, has_version_table })
}

const KNOWN_APP_TABLES: [&str; 17] = [
    "presentations",
    "slides",
    "templates",
    "keyvaluesqlmodel",
    "imageasset",
    "presentation_layout_codes",
    "async_presentation_generation_tasks",
    "async_tasks",
    "webhook_subscriptions",
    "template_create_infos",
    "chat_history_messages",
    "template_v2",
    "font_uploads",
    "user",
    "access_tokens",
    "provider_settings",
    crate::upstream::SERVICE_TABLE,
];

const ALEMBIC_VERSION_TABLE: &str = "CREATE TABLE alembic_version (\n\tversion_num VARCHAR(32) NOT NULL, \n\tCONSTRAINT alembic_version_pkc PRIMARY KEY (version_num)\n)";

async fn apply(conn: &mut SqliteConnection, plan: &Plan) -> Result<()> {
    let mut tx = conn.begin().await?;
    let mut has_version_table = plan.has_version_table;
    for write in &plan.writes {
        match write {
            StampWrite::Repair(target) => {
                sqlx::query("UPDATE alembic_version SET version_num = ?").bind(*target).execute(&mut *tx).await?;
            }
            StampWrite::Stamp { create_table, revision } => {
                if *create_table {
                    tx.execute(ALEMBIC_VERSION_TABLE).await?;
                    has_version_table = true;
                }
                sqlx::query("INSERT INTO alembic_version (version_num) VALUES (?)")
                    .bind(*revision)
                    .execute(&mut *tx)
                    .await?;
            }
        }
    }
    let first = match plan.start.as_deref() {
        None => 0,
        Some(rev) => REVISIONS.iter().position(|r| *r == rev).context("start revision not in chain")? + 1,
    };
    if first < REVISIONS.len() && !has_version_table {
        tx.execute(ALEMBIC_VERSION_TABLE).await?;
    }
    let mut current = plan.start.clone();
    for (i, revision) in REVISIONS.iter().enumerate().skip(first) {
        tracing::info!(revision, "running migration step");
        step(&mut tx, i).await.with_context(|| format!("migration step {revision}"))?;
        match &current {
            None => {
                sqlx::query("INSERT INTO alembic_version (version_num) VALUES (?)")
                    .bind(*revision)
                    .execute(&mut *tx)
                    .await?;
            }
            Some(old) => {
                sqlx::query("UPDATE alembic_version SET version_num = ? WHERE alembic_version.version_num = ?")
                    .bind(*revision)
                    .bind(old)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        current = Some((*revision).to_string());
    }
    tx.commit().await?;
    Ok(())
}

/// `VACUUM INTO` a fresh `<db>.bak-<revision>[.<n>]`.
async fn backup(conn: &mut SqliteConnection, db: &Path, revision: Option<&str>) -> Result<PathBuf> {
    let label = revision.unwrap_or("unversioned");
    let base = format!("{}.bak-{label}", db.display());
    let mut path = PathBuf::from(&base);
    let mut earlier = Vec::new();
    let mut n = 0;
    while path.exists() {
        n += 1;
        earlier.push(path);
        path = PathBuf::from(format!("{base}.{n}"));
    }
    let target = path.to_str().context("backup path is not valid UTF-8")?;
    if let Err(e) = sqlx::query("VACUUM INTO ?").bind(target).execute(&mut *conn).await {
        // Half a copy, for example of a full disk.
        let _ = std::fs::remove_file(&path);
        return Err(e).with_context(|| format!("writing backup {}", path.display()));
    }
    // Each start after a migration that failed makes the same copy again.
    for old in earlier {
        if same_content(&old, &path).unwrap_or(false) {
            std::fs::remove_file(&path)?;
            tracing::info!(backup = %old.display(), "the database is backed up already");
            return Ok(old);
        }
    }
    tracing::info!(backup = %path.display(), "backed up database before migrating");
    Ok(path)
}

fn same_content(one: &Path, other: &Path) -> std::io::Result<bool> {
    use std::io::{BufRead, BufReader};
    if std::fs::metadata(one)?.len() != std::fs::metadata(other)?.len() {
        return Ok(false);
    }
    let [mut one, mut other] = [BufReader::new(std::fs::File::open(one)?), BufReader::new(std::fs::File::open(other)?)];
    loop {
        let (left, right) = (one.fill_buf()?, other.fill_buf()?);
        let n = left.len().min(right.len());
        if n == 0 {
            return Ok(left.len() == right.len());
        }
        if left[..n] != right[..n] {
            return Ok(false);
        }
        one.consume(n);
        other.consume(n);
    }
}

// ---------------------------------------------------------------------------
// inspection helpers (SQLAlchemy inspector equivalents)

async fn table_names(conn: &mut SqliteConnection) -> Result<BTreeSet<String>> {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM main.sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite~_%' ESCAPE '~'",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(names.into_iter().collect())
}

async fn has_table(conn: &mut SqliteConnection, table: &str) -> Result<bool> {
    Ok(table_names(conn).await?.contains(table))
}

/// `column in {c["name"] for c in inspector.get_columns(table)}`; false for a missing table.
async fn has_column(conn: &mut SqliteConnection, table: &str, column: &str) -> Result<bool> {
    Ok(batch::raw_columns(conn, table).await?.iter().any(|c| c.name == column))
}

async fn column_nullable(conn: &mut SqliteConnection, table: &str, column: &str) -> Result<bool> {
    Ok(batch::raw_columns(conn, table).await?.iter().find(|c| c.name == column).is_none_or(|c| !c.notnull))
}

async fn index_names(conn: &mut SqliteConnection, table: &str) -> Result<Vec<String>> {
    let names: Vec<String> = sqlx::query_scalar(&format!("SELECT name FROM pragma_index_list('{}')", table.replace('\'', "''")))
        .fetch_all(&mut *conn)
        .await?;
    Ok(names.into_iter().filter(|n| !n.starts_with("sqlite_autoindex")).collect())
}

async fn has_index(conn: &mut SqliteConnection, table: &str, index: &str) -> Result<bool> {
    Ok(index_names(conn, table).await?.iter().any(|n| n == index))
}

async fn has_foreign_key(conn: &mut SqliteConnection, table: &str, name: &str) -> Result<bool> {
    if !has_table(conn, table).await? {
        return Ok(false);
    }
    Ok(batch::foreign_keys(conn, table).await?.iter().any(|fk| fk.name.as_deref() == Some(name)))
}

async fn is_uuid_storage_column(conn: &mut SqliteConnection, table: &str, column: &str) -> Result<bool> {
    let columns = batch::raw_columns(conn, table).await?;
    let Some(c) = columns.iter().find(|c| c.name == column) else {
        return Ok(false);
    };
    let rendered = batch::resolve_type(&c.declared).map_or_else(|_| "NULL".to_string(), |t| t.sql);
    let rendered = rendered.to_lowercase().replace(' ', "");
    Ok(rendered == "uuid" || rendered == "char(32)")
}

async fn exec(conn: &mut SqliteConnection, sql: &str) -> Result<()> {
    conn.execute(sql).await.with_context(|| sql.to_string())?;
    Ok(())
}

/// `CREATE TABLE` as SQLAlchemy renders it (and SQLite stores it).
fn create_table(name: &str, elements: &[&str]) -> String {
    format!("CREATE TABLE {name} (\n\t{}\n)", elements.join(", \n\t"))
}

fn json(name: &str) -> NewColumn {
    NewColumn::nullable(name, "JSON", Affinity::Json)
}

/// `op.add_column` outside batch mode.
async fn add_column(conn: &mut SqliteConnection, table: &str, spec: &str) -> Result<()> {
    exec(conn, &format!("ALTER TABLE {} ADD COLUMN {spec}", batch::quote(table))).await
}

// ---------------------------------------------------------------------------
// _infer_revision_from_schema

const OWNED_TABLES: [&str; 11] = [
    "presentations",
    "slides",
    "presentation_layout_codes",
    "templates",
    "async_tasks",
    "async_presentation_generation_tasks",
    "chat_history_messages",
    "imageasset",
    "template_create_infos",
    "template_v2",
    "webhook_subscriptions",
];

async fn infer_revision(conn: &mut SqliteConnection, tables: &BTreeSet<String>) -> Result<&'static str> {
    let t = |name: &str| tables.contains(name);
    let mut ownership_ready = true;
    for table in OWNED_TABLES {
        if t(table) && !has_column(conn, table, "owner_id").await? {
            ownership_ready = false;
        }
    }
    if t("provider_settings") && t("user") && ownership_ready {
        if t("template_v2") && has_column(conn, "template_v2", "theme").await? {
            return Ok("e4c7a9b2d6f1");
        }
        if t(crate::upstream::SERVICE_TABLE) {
            return Ok("c6e8f1a3b5d7");
        }
        if t("presentations") && has_column(conn, "presentations", "generation_mode").await? {
            return Ok("f3a7c1d9e5b2");
        }
        if has_column(conn, "user", "admin_slot").await? {
            return Ok("e1b3c5d7f9a2");
        }
        return Ok("d0a2b4c6e8f1");
    }
    if t("user") && ownership_ready {
        return Ok("c9f1a2b3d4e5");
    }
    if t("template_v2") {
        let cols: BTreeSet<String> =
            batch::raw_columns(conn, "template_v2").await?.into_iter().map(|c| c.name).collect();
        let final_columns = ["description", "raw_layouts", "components", "layouts", "assets"];
        let presentation_version_ready = !t("presentations") || has_column(conn, "presentations", "version").await?;
        let slide_ui_ready = !t("slides") || has_column(conn, "slides", "ui").await?;
        let presentation_fonts_ready = !t("presentations") || has_column(conn, "presentations", "fonts").await?;
        let chat_scope_ready =
            !t("chat_history_messages") || has_column(conn, "chat_history_messages", "template_v2_id").await?;
        let font_uploads_ready = t("font_uploads");
        let id_strings_ready = has_template_v2_id_string_columns(conn, tables).await?;
        let is_default_ready = has_column(conn, "template_v2", "is_default").await?;
        let async_tasks_ready = t("async_tasks");
        if final_columns.iter().all(|c| cols.contains(*c))
            && !cols.contains("cluster_candidates")
            && !cols.contains("clusters")
            && presentation_version_ready
        {
            if slide_ui_ready && presentation_fonts_ready && chat_scope_ready {
                if !font_uploads_ready {
                    return Ok("2c8f4a1b9d7e");
                }
                if !id_strings_ready {
                    return Ok("5d7e9a1b2c3f");
                }
                if !is_default_ready {
                    return Ok("3f2a1b4c5d6e");
                }
                return Ok(if async_tasks_ready { "a7d4c9e2f1b3" } else { "4b7c9d0e1f2a" });
            }
            if slide_ui_ready && presentation_fonts_ready {
                return Ok("9b2d1c4e5f6a");
            }
            return Ok(if slide_ui_ready { "8a6c4d2e1f30" } else { "6e4a1b2c3d5f" });
        }
        return Ok("c7b70d0f31b1");
    }
    if t("async_tasks") {
        return Ok("a7d4c9e2f1b3");
    }
    if t("chat_history_messages") {
        return Ok("c7b70d0f31b1");
    }
    if t("template_create_infos") {
        return Ok("95b5127e93cd");
    }
    if t("presentations") && has_column(conn, "presentations", "theme").await? {
        return Ok("82abdbc476a7");
    }
    Ok("00b3c27a13bc")
}

async fn has_template_v2_id_string_columns(conn: &mut SqliteConnection, tables: &BTreeSet<String>) -> Result<bool> {
    if !tables.contains("template_v2") || !has_column(conn, "template_v2", "id").await? {
        return Ok(false);
    }
    if is_uuid_storage_column(conn, "template_v2", "id").await? {
        return Ok(false);
    }
    if tables.contains("chat_history_messages") && has_column(conn, "chat_history_messages", "template_v2_id").await? {
        return Ok(!is_uuid_storage_column(conn, "chat_history_messages", "template_v2_id").await?);
    }
    Ok(true)
}

// ---------------------------------------------------------------------------
// the steps

#[allow(clippy::too_many_lines)] // one arm per revision
async fn step(conn: &mut SqliteConnection, index: usize) -> Result<()> {
    match REVISIONS[index] {
        "00b3c27a13bc" => init(conn).await,
        "f42ad4074449" => {
            // _has_column is false for a missing table; add_column then fails, as upstream.
            if !(has_table(conn, "presentations").await? && has_column(conn, "presentations", "theme").await?) {
                add_column(conn, "presentations", "theme JSON").await?;
            }
            Ok(())
        }
        "82abdbc476a7" => Ok(()),
        "95b5127e93cd" => {
            if !has_table(conn, "template_create_infos").await? {
                exec(conn, &create_table("template_create_infos", &[
                    "id CHAR(32) NOT NULL",
                    "fonts JSON",
                    "pptx_url VARCHAR",
                    "slide_htmls JSON NOT NULL",
                    "slide_image_urls JSON NOT NULL",
                    "created_at DATETIME NOT NULL",
                    "PRIMARY KEY (id)",
                ]))
                .await?;
            }
            Ok(())
        }
        "c7b70d0f31b1" => chat_history_messages(conn).await,
        "6e4a1b2c3d5f" => template_v2_and_presentation_version(conn).await,
        "7f5b2c3d4e6a" => add_json_if_missing(conn, "slides", "ui").await,
        "8a6c4d2e1f30" => add_json_if_missing(conn, "template_v2", "merged_components").await,
        "9b2d1c4e5f6a" => add_json_if_missing(conn, "presentations", "fonts").await,
        "1d9a4c7b8e2f" => template_v2_chat_scope(conn).await,
        "2c8f4a1b9d7e" => {
            if has_table(conn, "template_v2").await? && has_column(conn, "template_v2", "layouts").await? {
                let mut b = Batch::auto("template_v2");
                b.alter_nullable("layouts", true);
                b.flush(conn).await?;
            }
            Ok(())
        }
        "5d7e9a1b2c3f" => font_uploads(conn).await,
        "3f2a1b4c5d6e" => template_v2_ids_to_strings(conn).await,
        "4b7c9d0e1f2a" => {
            if has_table(conn, "template_v2").await? && !has_column(conn, "template_v2", "is_default").await? {
                add_column(conn, "template_v2", "is_default BOOLEAN DEFAULT 0 NOT NULL").await?;
            }
            Ok(())
        }
        "a7d4c9e2f1b3" => async_tasks(conn).await,
        "b8e2f4a7c9d1" => {
            if has_table(conn, "async_tasks").await? {
                exec(conn, "UPDATE async_tasks SET status = 'pending' WHERE status = 'processing'").await?;
            }
            Ok(())
        }
        "c9f1a2b3d4e5" => multi_user_auth_and_ownership(conn).await,
        "d0a2b4c6e8f1" => username_only_provider_settings(conn).await,
        "e1b3c5d7f9a2" => primary_admin_slot(conn).await,
        "f3a7c1d9e5b2" => {
            if !has_table(conn, "presentations").await? {
                return Ok(());
            }
            let mut b = Batch::auto("presentations");
            if !has_column(conn, "presentations", "generation_mode").await? {
                b.add_column(NewColumn {
                    name: "generation_mode".into(),
                    ty: ColumnType::varchar(),
                    nullable: false,
                    default: Some("'standard'".into()),
                });
            }
            if !has_column(conn, "presentations", "community_design_ids").await? {
                b.add_column(json("community_design_ids"));
            }
            b.flush(conn).await
        }
        "c6e8f1a3b5d7" => {
            if !has_table(conn, crate::upstream::SERVICE_TABLE).await? {
                exec(conn, &create_table(crate::upstream::SERVICE_TABLE, &[
                    "id INTEGER NOT NULL",
                    "issuer VARCHAR(512) NOT NULL",
                    "subject VARCHAR(255) NOT NULL",
                    "email VARCHAR(320) NOT NULL",
                    "access_token_encrypted TEXT",
                    "token_expires_at DATETIME",
                    "created_at DATETIME NOT NULL",
                    "updated_at DATETIME NOT NULL",
                    "PRIMARY KEY (id)",
                ]))
                .await?;
            }
            Ok(())
        }
        "d2f4a6b8c0e1" => smart_presentation_mode(conn).await,
        "e4c7a9b2d6f1" => {
            if has_table(conn, "template_v2").await? && !has_column(conn, "template_v2", "theme").await? {
                add_column(conn, "template_v2", "theme JSON").await?;
            }
            Ok(())
        }
        "026c0ba8b35c" => unified_api_keys(conn).await,
        other => bail!("no step for revision {other}"),
    }
}

async fn add_json_if_missing(conn: &mut SqliteConnection, table: &str, column: &str) -> Result<()> {
    if has_table(conn, table).await? && !has_column(conn, table, column).await? {
        add_column(conn, table, &format!("{column} JSON")).await?;
    }
    Ok(())
}

async fn init(conn: &mut SqliteConnection) -> Result<()> {
    let statements = [
        create_table("async_presentation_generation_tasks", &[
            "id VARCHAR NOT NULL",
            "status VARCHAR NOT NULL",
            "message VARCHAR",
            "error JSON",
            "created_at DATETIME NOT NULL",
            "updated_at DATETIME NOT NULL",
            "data JSON",
            "PRIMARY KEY (id)",
        ]),
        create_table("imageasset", &[
            "id CHAR(32) NOT NULL",
            "created_at DATETIME NOT NULL",
            "is_uploaded BOOLEAN NOT NULL",
            "path VARCHAR NOT NULL",
            "extras JSON",
            "PRIMARY KEY (id)",
        ]),
        create_table("keyvaluesqlmodel", &["id CHAR(32) NOT NULL", "\"key\" VARCHAR NOT NULL", "value JSON", "PRIMARY KEY (id)"]),
        "CREATE INDEX ix_keyvaluesqlmodel_key ON keyvaluesqlmodel (\"key\")".into(),
        create_table("ollamapullstatus", &["id VARCHAR NOT NULL", "last_updated DATETIME", "status JSON", "PRIMARY KEY (id)"]),
        create_table("presentation_layout_codes", &[
            "id INTEGER NOT NULL",
            "presentation CHAR(32) NOT NULL",
            "layout_id VARCHAR NOT NULL",
            "layout_name VARCHAR NOT NULL",
            "layout_code TEXT",
            "fonts JSON",
            "created_at DATETIME NOT NULL",
            "updated_at DATETIME NOT NULL",
            "PRIMARY KEY (id)",
        ]),
        "CREATE INDEX ix_presentation_layout_codes_presentation ON presentation_layout_codes (presentation)".into(),
        create_table("presentations", &[
            "id CHAR(32) NOT NULL",
            "content VARCHAR NOT NULL",
            "n_slides INTEGER NOT NULL",
            "language VARCHAR NOT NULL",
            "title VARCHAR",
            "file_paths JSON",
            "outlines JSON",
            "created_at DATETIME NOT NULL",
            "updated_at DATETIME NOT NULL",
            "layout JSON",
            "structure JSON",
            "instructions VARCHAR",
            "tone VARCHAR",
            "verbosity VARCHAR",
            "include_table_of_contents BOOLEAN",
            "include_title_slide BOOLEAN",
            "web_search BOOLEAN",
            "PRIMARY KEY (id)",
        ]),
        create_table("templates", &[
            "id CHAR(32) NOT NULL",
            "name VARCHAR NOT NULL",
            "description VARCHAR",
            "created_at DATETIME NOT NULL",
            "PRIMARY KEY (id)",
        ]),
        create_table("webhook_subscriptions", &[
            "id VARCHAR NOT NULL",
            "created_at DATETIME NOT NULL",
            "url VARCHAR NOT NULL",
            "secret VARCHAR",
            "event VARCHAR NOT NULL",
            "PRIMARY KEY (id)",
        ]),
        "CREATE INDEX ix_webhook_subscriptions_event ON webhook_subscriptions (event)".into(),
        create_table("slides", &[
            "id CHAR(32) NOT NULL",
            "presentation CHAR(32)",
            "layout_group VARCHAR NOT NULL",
            "layout VARCHAR NOT NULL",
            "\"index\" INTEGER NOT NULL",
            "content JSON",
            "html_content VARCHAR",
            "speaker_note VARCHAR",
            "properties JSON",
            "PRIMARY KEY (id)",
            "FOREIGN KEY(presentation) REFERENCES presentations (id) ON DELETE CASCADE",
        ]),
        "CREATE INDEX ix_slides_presentation ON slides (presentation)".into(),
    ];
    for sql in statements {
        exec(conn, &sql).await?;
    }
    Ok(())
}

async fn chat_history_messages(conn: &mut SqliteConnection) -> Result<()> {
    if !has_table(conn, "chat_history_messages").await? {
        exec(conn, &create_table("chat_history_messages", &[
            "id CHAR(32) NOT NULL",
            "presentation_id CHAR(32) NOT NULL",
            "conversation_id CHAR(32) NOT NULL",
            "position INTEGER NOT NULL",
            "role VARCHAR NOT NULL",
            "content TEXT NOT NULL",
            "created_at DATETIME NOT NULL",
            "tool_calls JSON",
            "PRIMARY KEY (id)",
            "FOREIGN KEY(presentation_id) REFERENCES presentations (id) ON DELETE CASCADE",
        ]))
        .await?;
    }
    for column in ["conversation_id", "position", "presentation_id"] {
        let index = format!("ix_chat_history_messages_{column}");
        if !has_index(conn, "chat_history_messages", &index).await? {
            exec(conn, &format!("CREATE INDEX {index} ON chat_history_messages ({column})")).await?;
        }
    }
    Ok(())
}

async fn template_v2_and_presentation_version(conn: &mut SqliteConnection) -> Result<()> {
    if has_table(conn, "template_v2").await? {
        for (column, ty) in [("description", "VARCHAR"), ("raw_layouts", "JSON"), ("components", "JSON"), ("assets", "JSON")] {
            if !has_column(conn, "template_v2", column).await? {
                add_column(conn, "template_v2", &format!("{column} {ty}")).await?;
            }
        }
        for obsolete in ["cluster_candidates", "clusters"] {
            if has_column(conn, "template_v2", obsolete).await? {
                exec(conn, &format!("ALTER TABLE template_v2 DROP COLUMN {obsolete}")).await?;
            }
        }
    } else {
        exec(conn, &create_table("template_v2", &[
            "id VARCHAR NOT NULL",
            "name VARCHAR NOT NULL",
            "description VARCHAR",
            "raw_layouts JSON",
            "components JSON",
            "layouts JSON NOT NULL",
            "assets JSON",
            "created_at DATETIME NOT NULL",
            "updated_at DATETIME NOT NULL",
            "PRIMARY KEY (id)",
        ]))
        .await?;
    }

    if !has_table(conn, "presentations").await? {
        return Ok(());
    }
    if !has_column(conn, "presentations", "version").await? {
        // The Enum's CHECK constraint is skipped by alembic on SQLite (warning only).
        add_column(conn, "presentations", "version VARCHAR(11)").await?;
    }
    exec(conn, "UPDATE presentations SET version = 'v1-standard' WHERE version IS NULL").await?;
    let mut b = Batch::auto("presentations");
    b.alter_nullable("version", false);
    b.flush(conn).await
}

const FK_TEMPLATE_V2_ID: &str = "fk_chat_history_messages_template_v2_id_template_v2";
const IX_TEMPLATE_V2_ID: &str = "ix_chat_history_messages_template_v2_id";

fn template_v2_fk() -> ForeignKey {
    ForeignKey::named(FK_TEMPLATE_V2_ID, "template_v2_id", "template_v2", "id", "CASCADE")
}

async fn template_v2_chat_scope(conn: &mut SqliteConnection) -> Result<()> {
    const T: &str = "chat_history_messages";
    if !has_table(conn, T).await? {
        return Ok(());
    }
    let mut b = Batch::auto(T);
    if has_column(conn, T, "presentation_id").await? && !column_nullable(conn, T, "presentation_id").await? {
        b.alter_nullable("presentation_id", true);
    }
    if !has_column(conn, T, "template_v2_id").await? {
        b.add_column(NewColumn::nullable("template_v2_id", "VARCHAR", Affinity::String));
    }
    if !has_foreign_key(conn, T, FK_TEMPLATE_V2_ID).await? {
        b.create_foreign_key(template_v2_fk());
    }
    b.flush(conn).await?;
    if !has_index(conn, T, IX_TEMPLATE_V2_ID).await? {
        exec(conn, &format!("CREATE INDEX {IX_TEMPLATE_V2_ID} ON {T} (template_v2_id)")).await?;
    }
    Ok(())
}

async fn font_uploads(conn: &mut SqliteConnection) -> Result<()> {
    if !has_table(conn, "font_uploads").await? {
        exec(conn, &create_table("font_uploads", &[
            "id CHAR(32) NOT NULL",
            "created_at DATETIME NOT NULL",
            "filename VARCHAR NOT NULL",
            "path VARCHAR NOT NULL",
            "normalized_family_name VARCHAR NOT NULL",
            "family_name VARCHAR",
            "subfamily_name VARCHAR",
            "full_name VARCHAR",
            "postscript_name VARCHAR",
            "weight_class INTEGER",
            "width_class INTEGER",
            "format VARCHAR",
            "size_bytes INTEGER NOT NULL",
            "extras JSON",
            "PRIMARY KEY (id)",
        ]))
        .await?;
    }
    if !has_index(conn, "font_uploads", "ix_font_uploads_normalized_family_name").await? {
        exec(conn, "CREATE INDEX ix_font_uploads_normalized_family_name ON font_uploads (normalized_family_name)").await?;
    }
    Ok(())
}

async fn template_v2_ids_to_strings(conn: &mut SqliteConnection) -> Result<()> {
    const CHAT: &str = "chat_history_messages";
    if !has_table(conn, "template_v2").await? {
        return Ok(());
    }
    // _drop_template_v2_chat_scope
    if has_table(conn, CHAT).await? {
        if has_index(conn, CHAT, IX_TEMPLATE_V2_ID).await? {
            exec(conn, &format!("DROP INDEX {IX_TEMPLATE_V2_ID}")).await?;
        }
        if has_foreign_key(conn, CHAT, FK_TEMPLATE_V2_ID).await? {
            let mut b = Batch::always(CHAT);
            b.drop_constraint(FK_TEMPLATE_V2_ID);
            b.flush(conn).await?;
        }
    }
    // _alter_column_to_string
    for (table, column, nullable) in [("template_v2", "id", false), (CHAT, "template_v2_id", true)] {
        if has_table(conn, table).await? && has_column(conn, table, column).await? {
            let mut b = Batch::always(table);
            b.alter_type(column, ColumnType::varchar(), nullable);
            b.flush(conn).await?;
        }
    }
    // _normalize_sqlite_uuid_strings: 32-char ids without dashes get the dashed, lower-case form
    for (table, column) in [("template_v2", "id"), (CHAT, "template_v2_id")] {
        if has_table(conn, table).await? && has_column(conn, table, column).await? {
            exec(conn, &format!(
                "UPDATE {table} SET {column} = lower(substr({column}, 1, 8) || '-' || substr({column}, 9, 4) || '-' || \
                 substr({column}, 13, 4) || '-' || substr({column}, 17, 4) || '-' || substr({column}, 21)) \
                 WHERE {column} IS NOT NULL AND length({column}) = 32 AND {column} NOT LIKE '%-%'"
            ))
            .await?;
        }
    }
    // _restore_template_v2_chat_scope
    if has_table(conn, CHAT).await? && has_column(conn, CHAT, "template_v2_id").await? && has_table(conn, "template_v2").await? {
        if !has_foreign_key(conn, CHAT, FK_TEMPLATE_V2_ID).await? {
            let mut b = Batch::always(CHAT);
            b.create_foreign_key(template_v2_fk());
            b.flush(conn).await?;
        }
        if !has_index(conn, CHAT, IX_TEMPLATE_V2_ID).await? {
            exec(conn, &format!("CREATE INDEX {IX_TEMPLATE_V2_ID} ON {CHAT} (template_v2_id)")).await?;
        }
    }
    Ok(())
}

async fn async_tasks(conn: &mut SqliteConnection) -> Result<()> {
    if !has_table(conn, "async_tasks").await? {
        exec(conn, &create_table("async_tasks", &[
            "id VARCHAR NOT NULL",
            "type VARCHAR NOT NULL",
            "status VARCHAR NOT NULL",
            "message VARCHAR",
            "error JSON",
            "data JSON",
            "created_at DATETIME NOT NULL",
            "updated_at DATETIME NOT NULL",
            "PRIMARY KEY (id)",
        ]))
        .await?;
    }
    for column in ["type", "status"] {
        let index = format!("ix_async_tasks_{column}");
        if !has_index(conn, "async_tasks", &index).await? {
            exec(conn, &format!("CREATE INDEX {index} ON async_tasks ({column})")).await?;
        }
    }
    Ok(())
}

async fn multi_user_auth_and_ownership(conn: &mut SqliteConnection) -> Result<()> {
    let existing = table_names(conn).await?;
    if !existing.contains("user") {
        exec(conn, &create_table("user", &[
            "username VARCHAR(128) NOT NULL",
            "created_at DATETIME",
            "auth_version INTEGER DEFAULT 1 NOT NULL",
            "id CHAR(32) NOT NULL",
            "hashed_password VARCHAR(1024) NOT NULL",
            "is_active BOOLEAN NOT NULL",
            "is_superuser BOOLEAN NOT NULL",
            "is_verified BOOLEAN NOT NULL",
            "PRIMARY KEY (id)",
        ]))
        .await?;
        exec(conn, "CREATE UNIQUE INDEX ix_user_username ON user (username)").await?;
    }
    if !existing.contains("access_tokens") {
        exec(conn, &create_table("access_tokens", &[
            "token VARCHAR NOT NULL",
            "user_id CHAR(32) NOT NULL",
            "created_at DATETIME NOT NULL",
            "PRIMARY KEY (token)",
            "FOREIGN KEY(user_id) REFERENCES user (id) ON DELETE CASCADE",
        ]))
        .await?;
        exec(conn, "CREATE INDEX ix_access_tokens_token ON access_tokens (token)").await?;
        exec(conn, "CREATE INDEX ix_access_tokens_user_id ON access_tokens (user_id)").await?;
    }
    for table in OWNED_TABLES {
        if !existing.contains(table) || has_column(conn, table, "owner_id").await? {
            continue;
        }
        let mut b = Batch::auto(table);
        b.add_column(NewColumn::nullable("owner_id", "CHAR(32)", Affinity::Other));
        b.create_index(&format!("ix_{table}_owner_id"), &["owner_id"]);
        b.create_foreign_key(ForeignKey::named(&format!("fk_{table}_owner_id_user"), "owner_id", "user", "id", "CASCADE"));
        b.flush(conn).await?;
    }
    Ok(())
}

async fn username_only_provider_settings(conn: &mut SqliteConnection) -> Result<()> {
    let tables = table_names(conn).await?;
    if !tables.contains("provider_settings") {
        exec(conn, &create_table("provider_settings", &[
            "id INTEGER NOT NULL",
            "config JSON NOT NULL",
            "updated_at DATETIME NOT NULL",
            "PRIMARY KEY (id)",
        ]))
        .await?;
    }
    if tables.contains("user") && has_column(conn, "user", "email").await? {
        let indexes = index_names(conn, "user").await?;
        let mut b = Batch::auto("user");
        if indexes.iter().any(|i| i == "ix_user_email") {
            b.drop_index("ix_user_email");
        }
        b.drop_column("email");
        b.flush(conn).await?;
    }
    Ok(())
}

async fn primary_admin_slot(conn: &mut SqliteConnection) -> Result<()> {
    if !has_table(conn, "user").await? {
        return Ok(());
    }
    if !has_column(conn, "user", "admin_slot").await? {
        let mut b = Batch::auto("user");
        b.add_column(NewColumn::nullable("admin_slot", "VARCHAR(32)", Affinity::String));
        b.flush(conn).await?;
    }
    // select(user.c.id).where(user.c.is_superuser.is_(True)).limit(1), read
    // through sa.Uuid (uuid.UUID(...)) and written back as uuid.hex.
    let first: Option<sqlx::sqlite::SqliteRow> =
        sqlx::query("SELECT user.id \nFROM user \nWHERE user.is_superuser IS 1\n LIMIT ? OFFSET ?")
            .bind(1_i64)
            .bind(0_i64)
            .fetch_optional(&mut *conn)
            .await?;
    if let Some(row) = first {
        use sqlx::{Row, TypeInfo, ValueRef};
        let raw = row.try_get_raw(0)?;
        if !raw.is_null() {
            let type_name = raw.type_info().name().to_string();
            let id: String = row.try_get(0).with_context(|| format!("superuser id stored as {type_name}"))?;
            let hex = python_uuid_hex(&id).with_context(|| format!("badly formed superuser id {id:?}"))?;
            sqlx::query("UPDATE user SET admin_slot=? WHERE user.id = ?")
                .bind("primary")
                .bind(hex)
                .execute(&mut *conn)
                .await?;
        }
    }
    if !index_names(conn, "user").await?.iter().any(|i| i == "uq_user_admin_slot") {
        exec(conn, "CREATE UNIQUE INDEX uq_user_admin_slot ON user (admin_slot)").await?;
    }
    Ok(())
}

/// `uuid.UUID(s).hex`: accepts `urn:uuid:` prefixes, braces and dashes anywhere.
fn python_uuid_hex(s: &str) -> Option<String> {
    let s = s.replace("urn:", "").replace("uuid:", "");
    let s = s.trim_matches(|c| c == '{' || c == '}').replace('-', "");
    if s.chars().count() != 32 {
        return None;
    }
    // int(s, 16): surrounding whitespace, a sign, a 0x prefix and single
    // underscores between digits are accepted.
    let t = s.trim();
    let t = t.strip_prefix('+').unwrap_or(t);
    let t = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).map_or(t, |r| r.strip_prefix('_').unwrap_or(r));
    if t.is_empty() || t.starts_with('_') || t.ends_with('_') || t.contains("__") {
        return None;
    }
    let digits: String = t.chars().filter(|c| *c != '_').collect();
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let value = u128::from_str_radix(&digits, 16).ok()?;
    Some(format!("{value:032x}"))
}

async fn smart_presentation_mode(conn: &mut SqliteConnection) -> Result<()> {
    let tables = table_names(conn).await?;
    if !tables.contains("presentations") || !tables.contains("slides") {
        return Ok(());
    }
    if !has_column(conn, "presentations", "generation_mode").await?
        || !has_column(conn, "slides", "presentation").await?
        || !has_column(conn, "slides", "html_content").await?
    {
        return Ok(());
    }
    exec(
        conn,
        "UPDATE presentations SET generation_mode = 'smart' WHERE generation_mode <> 'smart' AND EXISTS (\
         SELECT 1 FROM slides WHERE slides.presentation = presentations.id \
         AND slides.html_content IS NOT NULL AND TRIM(slides.html_content) <> '')",
    )
    .await
}

async fn unified_api_keys(conn: &mut SqliteConnection) -> Result<()> {
    exec(conn, &create_table("api_keys", &[
        "id VARCHAR(64) NOT NULL",
        "secret_hash VARCHAR(512) NOT NULL",
        "token_encrypted VARCHAR(1024)",
        "user_id CHAR(32) NOT NULL",
        "created_by_id CHAR(32) NOT NULL",
        "label VARCHAR(120) NOT NULL",
        "created_at DATETIME NOT NULL",
        "expires_at DATETIME NOT NULL",
        "last_used_at DATETIME",
        "revoked_at DATETIME",
        "PRIMARY KEY (id)",
        "FOREIGN KEY(created_by_id) REFERENCES user (id) ON DELETE CASCADE",
        "FOREIGN KEY(user_id) REFERENCES user (id) ON DELETE CASCADE",
    ]))
    .await?;
    for column in ["created_by_id", "expires_at", "revoked_at", "user_id"] {
        exec(conn, &format!("CREATE INDEX ix_api_keys_{column} ON api_keys ({column})")).await?;
    }
    let tables = table_names(conn).await?;
    if tables.contains("access_tokens") {
        exec(conn, "DROP TABLE access_tokens").await?;
    }
    if tables.contains("async_tasks") && !has_column(conn, "async_tasks", "payload").await? {
        add_column(conn, "async_tasks", "payload JSON").await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::python_uuid_hex;

    #[test]
    fn uuid_parsing_matches_python() {
        let hex = "0123456789abcdef0123456789abcdef";
        assert_eq!(python_uuid_hex(hex).as_deref(), Some(hex));
        assert_eq!(python_uuid_hex("{01234567-89AB-CDEF-0123-456789ABCDEF}").as_deref(), Some(hex));
        assert_eq!(python_uuid_hex("urn:uuid:01234567-89ab-cdef-0123-456789abcdef").as_deref(), Some(hex));
        assert_eq!(python_uuid_hex("custom"), None);
        assert_eq!(python_uuid_hex(&"g".repeat(32)), None);
    }
}
