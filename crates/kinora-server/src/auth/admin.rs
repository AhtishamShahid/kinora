//! The administrator at start (`api/v1/auth/bootstrap.py`): made from the environment or from the login of
//! an installation that had no accounts yet, or given a new password when the old one is lost.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::password;
use crate::config::is_truthy;
use crate::db::{self, Db, uuid_db};
use crate::user_config;
use crate::users::{self, NewUser, User};

/// The administrator's login in the environment.
#[derive(Default)]
pub struct Login {
    /// `AUTH_USERNAME`.
    pub username: String,
    /// `AUTH_PASSWORD`.
    pub password: Option<String>,
    /// `RESET_AUTH` or `AUTH_OVERRIDE_FROM_ENV`: also when there is an administrator.
    pub replace: bool,
}

impl Login {
    #[must_use]
    pub fn of(env: &impl Fn(&str) -> Option<String>) -> Self {
        Self {
            username: env("AUTH_USERNAME").unwrap_or_default().trim().to_owned(),
            password: env("AUTH_PASSWORD").filter(|p| !p.is_empty()),
            replace: ["RESET_AUTH", "AUTH_OVERRIDE_FROM_ENV"].iter().any(|name| env(name).is_some_and(|v| is_truthy(&v))),
        }
    }
}

/// The hash of a new password.
async fn hashed(new: String) -> Result<String> {
    if new.chars().count() < 8 {
        bail!("AUTH_PASSWORD must be at least 8 characters");
    }
    password::hash_in_turn(new).await
}

/// `bootstrap_database_admin`: the administrator, if there is one.
pub async fn prepare(db: &Db, config_path: &Path, login: Login) -> Result<Option<uuid::Uuid>> {
    if !login.username.is_empty() && login.username.chars().count() < 3 {
        bail!("AUTH_USERNAME must be at least 3 characters");
    }
    let all = users::list(db).await?;
    if let Some(admin) = all.iter().find(|u| u.is_superuser) {
        if login.replace {
            let Some(new) = login.password else {
                bail!("RESET_AUTH and AUTH_OVERRIDE_FROM_ENV require AUTH_PASSWORD, so that the account and its data can be kept");
            };
            let name = if login.username.is_empty() { admin.username.clone() } else { login.username };
            replace(db, admin, &name, &hashed(new).await?, config_path).await?;
        }
        adopt(db, admin).await?;
        return Ok(Some(admin.id));
    }
    if !all.is_empty() {
        bail!("User accounts exist but no administrator");
    }

    let config = user_config::read(config_path);
    let saved = |key: &str| config.get(key).and_then(Value::as_str).filter(|v| !v.trim().is_empty()).map(str::to_owned);
    let saved_name = saved("AUTH_USERNAME").map(|name| name.trim().to_owned());
    let of_env = Some(login.username).filter(|name| !name.is_empty());
    let Some(name) = (if login.replace { of_env.or(saved_name) } else { saved_name.or(of_env) }) else { return Ok(None) };
    let hash = match (saved("AUTH_PASSWORD_HASH"), login.password) {
        (Some(hash), None) => hash,
        (Some(hash), Some(_)) if !login.replace => hash,
        (_, Some(new)) => hashed(new).await?,
        (None, None) => return Ok(None),
    };
    let new = NewUser { username: &name, hashed_password: &hash, is_superuser: true, admin_slot: Some("primary") };
    let admin = users::create(db, new).await?.context("another administrator was made meanwhile")?;
    super::persist_admin_credentials(config_path, &name, &hash, false)?;
    tracing::info!("the administrator's account was made from the environment or the login used so far");
    adopt(db, &admin).await?;
    Ok(Some(admin.id))
}

/// Another login for the same account; sessions and API keys end.
async fn replace(db: &Db, admin: &User, name: &str, hash: &str, config_path: &Path) -> Result<()> {
    let mut change = db::begin_write(db).await?;
    sqlx::query("UPDATE user SET username = ?, hashed_password = ?, auth_version = auth_version + 1, admin_slot = 'primary' WHERE id = ?")
        .bind(name)
        .bind(hash)
        .bind(uuid_db(admin.id))
        .execute(&mut *change)
        .await
        .context("changing the administrator's login (is AUTH_USERNAME the name of another account?)")?;
    sqlx::query("DELETE FROM api_keys").execute(&mut *change).await?;
    change.commit().await?;
    super::persist_admin_credentials(config_path, name, hash, true)?;
    tracing::warn!("the administrator has the login of the environment now; remove RESET_AUTH and AUTH_OVERRIDE_FROM_ENV, or it is set at every start");
    Ok(())
}

/// What was made without accounts belongs to the administrator (`_backfill_legacy_ownership`).
/// The built-in templates stay everybody's.
async fn adopt(db: &Db, admin: &User) -> Result<()> {
    const OWNED: &[&str] = &[
        "presentations",
        "slides",
        "async_tasks",
        "async_presentation_generation_tasks",
        "chat_history_messages",
        "imageasset",
        "webhook_subscriptions",
        "template_v2",
    ];
    let mut change = db::begin_write(db).await?;
    for table in OWNED {
        let own = if *table == "template_v2" { " AND NOT is_default" } else { "" };
        sqlx::query(&format!("UPDATE {table} SET owner_id = ? WHERE owner_id IS NULL{own}")).bind(uuid_db(admin.id)).execute(&mut *change).await?;
    }
    change.commit().await?;
    Ok(())
}
