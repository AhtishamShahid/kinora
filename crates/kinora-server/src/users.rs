//! The `user` table.

use chrono::NaiveDateTime;
use serde_json::{Value, json};
use sqlx::Row;

use crate::db::{Db, uuid_db, uuid_from_db};
use crate::time;

#[derive(Debug, Clone)]
pub struct User {
    pub id: uuid::Uuid,
    pub username: String,
    pub hashed_password: String,
    pub is_active: bool,
    pub is_superuser: bool,
    pub created_at: Option<NaiveDateTime>,
    pub auth_version: i64,
}

impl User {
    fn from_row(r: &sqlx::sqlite::SqliteRow) -> Option<Self> {
        Some(Self {
            id: uuid_from_db(&r.try_get::<String, _>("id").ok()?)?,
            username: r.try_get("username").ok()?,
            hashed_password: r.try_get("hashed_password").ok()?,
            is_active: r.try_get("is_active").ok()?,
            is_superuser: r.try_get("is_superuser").ok()?,
            created_at: r.try_get::<Option<String>, _>("created_at").ok().flatten().and_then(|s| time::from_db(&s)),
            auth_version: r.try_get("auth_version").ok()?,
        })
    }

    #[must_use]
    pub fn role(&self) -> &'static str {
        if self.is_superuser { "admin" } else { "user" }
    }

    /// `serialize_user` / `PublicUser`.
    #[must_use]
    pub fn public(&self) -> Value {
        json!({
            "id": self.id.hyphenated().to_string(),
            "username": self.username,
            "role": self.role(),
            "created_at": self.created_at.map(time::isoformat),
        })
    }
}

pub async fn count(db: &Db) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM user").fetch_one(db).await
}

pub async fn get(db: &Db, id: uuid::Uuid) -> sqlx::Result<Option<User>> {
    let row = sqlx::query("SELECT * FROM user WHERE id = ?").bind(uuid_db(id)).fetch_optional(db).await?;
    Ok(row.as_ref().and_then(User::from_row))
}

/// The user of this name, whatever the case (Python's `casefold()`). `SQLite` knows only the cases of
/// ASCII letters, so names are compared here.
pub async fn by_username(db: &Db, username: &str) -> sqlx::Result<Option<User>> {
    let exact = sqlx::query("SELECT * FROM user WHERE username = ?").bind(username).fetch_optional(db).await?;
    if let Some(row) = exact {
        return Ok(User::from_row(&row));
    }
    let folded = username.to_lowercase();
    let names: Vec<String> = sqlx::query_scalar("SELECT username FROM user ORDER BY created_at").fetch_all(db).await?;
    let Some(name) = names.into_iter().find(|name| name.to_lowercase() == folded) else { return Ok(None) };
    let row = sqlx::query("SELECT * FROM user WHERE username = ?").bind(name).fetch_optional(db).await?;
    Ok(row.as_ref().and_then(User::from_row))
}

/// Newest first, then by name (the admin list order).
pub async fn list(db: &Db) -> sqlx::Result<Vec<User>> {
    let rows = sqlx::query("SELECT * FROM user ORDER BY created_at DESC, username ASC").fetch_all(db).await?;
    Ok(rows.iter().filter_map(User::from_row).collect())
}

pub struct NewUser<'a> {
    pub username: &'a str,
    pub hashed_password: &'a str,
    pub is_superuser: bool,
    pub admin_slot: Option<&'a str>,
}

/// Insert; `Ok(None)` on a uniqueness conflict.
pub async fn create(db: &Db, u: NewUser<'_>) -> sqlx::Result<Option<User>> {
    let id = uuid::Uuid::new_v4();
    let res = sqlx::query(
        "INSERT INTO user (username, created_at, auth_version, id, hashed_password, is_active, is_superuser, is_verified, admin_slot) \
         VALUES (?, ?, 1, ?, ?, 1, ?, 1, ?)",
    )
    .bind(u.username)
    .bind(time::to_db(time::now()))
    .bind(uuid_db(id))
    .bind(u.hashed_password)
    .bind(u.is_superuser)
    .bind(u.admin_slot)
    .execute(db)
    .await;
    match res {
        Ok(_) => get(db, id).await,
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Ok(None),
        Err(e) => Err(e),
    }
}

pub async fn set_password(db: &Db, id: uuid::Uuid, hash: &str, bump_version: bool) -> sqlx::Result<()> {
    sqlx::query("UPDATE user SET hashed_password = ?, auth_version = auth_version + ? WHERE id = ?")
        .bind(hash)
        .bind(i64::from(bump_version))
        .bind(uuid_db(id))
        .execute(db)
        .await?;
    Ok(())
}

pub async fn delete(db: &Db, id: uuid::Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM user WHERE id = ?").bind(uuid_db(id)).execute(db).await?;
    Ok(())
}
