//! The `async_tasks` table: progress and results of background work, read
//! back by `/api/v1/async-tasks`.

use chrono::NaiveDateTime;
use serde_json::{Value, json};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::auth::principal::Owner;
use crate::db::Db;
use crate::time;

pub const STATUSES: &[&str] = &["pending", "completed", "error"];

/// `secrets.token_hex(32)` with a prefix.
#[must_use]
pub fn token_id(prefix: &str) -> String {
    let mut b = [0u8; 32];
    rand::fill(&mut b);
    format!("{prefix}-{}", crate::db::hex(&b))
}

fn json_col(r: &SqliteRow, name: &str) -> Value {
    r.try_get::<Option<String>, _>(name).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

fn json_bind(v: &Value) -> Option<String> {
    (!v.is_null()).then(|| v.to_string())
}

#[derive(Debug, Clone)]
pub struct AsyncTask {
    pub id: String,
    pub owner_id: Option<String>,
    pub kind: String,
    pub status: String,
    pub message: Option<String>,
    pub error: Value,
    pub data: Value,
    pub payload: Value,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

impl AsyncTask {
    #[must_use]
    pub fn new(owner: Owner, kind: &str, status: &str, message: Option<String>) -> Self {
        let now = time::now();
        Self {
            id: token_id("task"),
            owner_id: owner.db(),
            kind: kind.to_owned(),
            status: status.to_owned(),
            message,
            error: Value::Null,
            data: Value::Null,
            payload: Value::Null,
            created_at: now,
            updated_at: now,
        }
    }

    fn from_row(r: &SqliteRow) -> Option<Self> {
        let ts = |n: &str| r.try_get::<String, _>(n).ok().and_then(|s| time::from_db(&s)).unwrap_or_default();
        Some(Self {
            id: r.try_get("id").ok()?,
            owner_id: r.try_get("owner_id").ok()?,
            kind: r.try_get("type").ok()?,
            status: r.try_get("status").ok()?,
            message: r.try_get("message").ok()?,
            error: json_col(r, "error"),
            data: json_col(r, "data"),
            payload: json_col(r, "payload"),
            created_at: ts("created_at"),
            updated_at: ts("updated_at"),
        })
    }

    /// `AsyncTaskModel` as returned by the API (owner and payload excluded).
    #[must_use]
    pub fn model(&self) -> Value {
        json!({
            "id": self.id,
            "type": self.kind,
            "status": self.status,
            "message": self.message,
            "error": self.error,
            "data": self.data,
            "created_at": time::isoformat(self.created_at),
            "updated_at": time::isoformat(self.updated_at),
        })
    }
}

pub async fn insert(db: &Db, t: &AsyncTask) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO async_tasks (id, type, status, message, error, data, created_at, updated_at, owner_id, payload) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&t.id)
    .bind(&t.kind)
    .bind(&t.status)
    .bind(&t.message)
    .bind(json_bind(&t.error))
    .bind(json_bind(&t.data))
    .bind(time::to_db(t.created_at))
    .bind(time::to_db(t.updated_at))
    .bind(&t.owner_id)
    .bind(json_bind(&t.payload))
    .execute(db)
    .await?;
    Ok(())
}

/// Save status/message/error/data/payload, bumping `updated_at`.
pub async fn save(db: &Db, t: &mut AsyncTask) -> sqlx::Result<()> {
    t.updated_at = time::now();
    sqlx::query("UPDATE async_tasks SET status = ?, message = ?, error = ?, data = ?, payload = ?, updated_at = ? WHERE id = ?")
        .bind(&t.status)
        .bind(&t.message)
        .bind(json_bind(&t.error))
        .bind(json_bind(&t.data))
        .bind(json_bind(&t.payload))
        .bind(time::to_db(t.updated_at))
        .bind(&t.id)
        .execute(db)
        .await?;
    Ok(())
}

/// `fail_interrupted_async_tasks`: background work does not survive a
/// restart, so pending rows left by an earlier process are failed at startup.
pub async fn fail_interrupted(db: &Db) -> sqlx::Result<u64> {
    let error = json!({
        "status_code": 503,
        "detail": "The server restarted before this background task completed. Please start a new job.",
    });
    let r = sqlx::query("UPDATE async_tasks SET status = 'error', message = ?, error = ?, updated_at = ? WHERE status = 'pending'")
        .bind("Background task interrupted by server restart")
        .bind(error.to_string())
        .bind(time::to_db(time::now()))
        .execute(db)
        .await?;
    if r.rows_affected() > 0 {
        tracing::warn!("Marked {} interrupted background task(s) as failed", r.rows_affected());
    }
    Ok(r.rows_affected())
}

pub async fn get(db: &Db, owner: Owner, id: &str) -> sqlx::Result<Option<AsyncTask>> {
    let row = sqlx::query("SELECT * FROM async_tasks WHERE id = ? AND (? IS NULL OR owner_id = ?)")
        .bind(id)
        .bind(owner.db())
            .bind(owner.db())
        .fetch_optional(db)
        .await?;
    Ok(row.as_ref().and_then(AsyncTask::from_row))
}

/// List filters (`/api/v1/async-tasks` query).
#[derive(Debug, Default)]
pub struct Filter {
    pub kind: Option<String>,
    pub status: Option<String>,
    pub created_from: Option<NaiveDateTime>,
    pub created_to: Option<NaiveDateTime>,
    pub order_by_updated: bool,
    pub ascending: bool,
    pub limit: i64,
    pub offset: i64,
}

pub async fn list(db: &Db, owner: Owner, f: &Filter) -> sqlx::Result<Vec<AsyncTask>> {
    let col = if f.order_by_updated { "updated_at" } else { "created_at" };
    let dir = if f.ascending { "ASC" } else { "DESC" };
    let sql = format!(
        "SELECT * FROM async_tasks WHERE (? IS NULL OR owner_id = ?) AND (? IS NULL OR type = ?) AND (? IS NULL OR status = ?) \
         AND (? IS NULL OR created_at >= ?) AND (? IS NULL OR created_at <= ?) ORDER BY {col} {dir} LIMIT ? OFFSET ?"
    );
    let from = f.created_from.map(time::to_db);
    let to = f.created_to.map(time::to_db);
    let rows = sqlx::query(&sql)
        .bind(owner.db())
        .bind(owner.db())
        .bind(&f.kind)
        .bind(&f.kind)
        .bind(&f.status)
        .bind(&f.status)
        .bind(&from)
        .bind(&from)
        .bind(&to)
        .bind(&to)
        .bind(f.limit)
        .bind(f.offset)
        .fetch_all(db)
        .await?;
    Ok(rows.iter().filter_map(AsyncTask::from_row).collect())
}

/// Webhook subscriptions (`webhook_subscriptions`).
pub mod webhooks {
    use super::{Db, Owner, time, token_id};
    use sqlx::Row;

    pub const EVENTS: &[&str] = &["presentation.generation.completed", "presentation.generation.failed"];

    #[derive(Debug, Clone)]
    pub struct Subscription {
        pub id: String,
        pub url: String,
        pub secret: Option<String>,
        pub event: String,
    }

    pub async fn subscribe(db: &Db, owner: Owner, url: &str, secret: Option<&str>, event: &str) -> sqlx::Result<String> {
        let id = token_id("webhook");
        sqlx::query("INSERT INTO webhook_subscriptions (id, created_at, url, secret, event, owner_id) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(time::to_db(time::now()))
            .bind(url)
            .bind(secret)
            .bind(event)
            .bind(owner.db())
            .execute(db)
            .await?;
        Ok(id)
    }

    pub async fn unsubscribe(db: &Db, owner: Owner, id: &str) -> sqlx::Result<bool> {
        let r = sqlx::query("DELETE FROM webhook_subscriptions WHERE id = ? AND (? IS NULL OR owner_id = ?)")
            .bind(id)
            .bind(owner.db())
            .bind(owner.db())
            .execute(db)
            .await?;
        Ok(r.rows_affected() > 0)
    }

    /// The owner's subscribers to `event`.
    pub async fn for_event(db: &Db, owner: Owner, event: &str) -> sqlx::Result<Vec<Subscription>> {
        let rows = sqlx::query("SELECT id, url, secret, event FROM webhook_subscriptions WHERE event = ? AND (? IS NULL OR owner_id = ?)")
            .bind(event)
            .bind(owner.db())
            .bind(owner.db())
            .fetch_all(db)
            .await?;
        Ok(rows
            .iter()
            .filter_map(|r| {
                Some(Subscription {
                    id: r.try_get("id").ok()?,
                    url: r.try_get("url").ok()?,
                    secret: r.try_get("secret").ok()?,
                    event: r.try_get("event").ok()?,
                })
            })
            .collect())
    }
}
