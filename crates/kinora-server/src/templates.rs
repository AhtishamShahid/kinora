//! Template V2 storage (`template_v2`): bundled defaults shared by everyone
//! (`owner_id IS NULL AND is_default`) plus each owner's custom templates.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::NaiveDateTime;
use serde_json::{Map, Value, json};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::auth::principal::Owner;
use crate::db::Db;
use crate::time;

pub const DEFAULT_ICON_TYPE: &str = "bold";
pub const ICON_TYPES: &[&str] = &["bold", "duotone", "fill", "light", "regular", "thin"];

fn json_col(r: &SqliteRow, name: &str) -> Value {
    r.try_get::<Option<String>, _>(name).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

fn json_bind(v: &Value) -> Option<String> {
    (!v.is_null()).then(|| v.to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    pub id: String,
    pub owner_id: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub raw_layouts: Value,
    pub components: Value,
    pub merged_components: Value,
    pub layouts: Value,
    pub theme: Value,
    pub assets: Value,
    pub is_default: bool,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

impl Template {
    fn from_row(r: &SqliteRow) -> Option<Self> {
        let ts = |n: &str| r.try_get::<String, _>(n).ok().and_then(|s| time::from_db(&s)).unwrap_or_default();
        Some(Self {
            id: r.try_get("id").ok()?,
            owner_id: r.try_get("owner_id").ok()?,
            name: r.try_get("name").ok()?,
            description: r.try_get("description").ok()?,
            raw_layouts: json_col(r, "raw_layouts"),
            components: json_col(r, "components"),
            merged_components: json_col(r, "merged_components"),
            layouts: json_col(r, "layouts"),
            theme: json_col(r, "theme"),
            assets: json_col(r, "assets"),
            is_default: r.try_get("is_default").ok()?,
            created_at: ts("created_at"),
            updated_at: ts("updated_at"),
        })
    }

    /// `_count_layouts`.
    #[must_use]
    pub fn layout_count(&self) -> usize {
        count_layouts(&self.layouts)
    }

    /// `_get_template_thumbnail_from_assets`.
    #[must_use]
    pub fn thumbnail(&self) -> Option<String> {
        let assets = self.assets.as_object()?;
        if let Some(t) = assets.get("thumbnail").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
            return Some(t.to_owned());
        }
        assets
            .get("slide_image_urls")?
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .find(|s| !s.is_empty())
            .map(str::to_owned)
    }

    /// `_get_template_fonts`: the non-empty `name → url` pairs of `assets.fonts`.
    #[must_use]
    pub fn fonts(&self) -> Map<String, Value> {
        coerce_font_map(self.assets.get("fonts").unwrap_or(&Value::Null))
    }

    /// `TemplateListItem`.
    #[must_use]
    pub fn list_item(&self, preview_url: &str) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "description": self.description,
            "layout_count": self.layout_count(),
            "thumbnail": self.thumbnail(),
            "preview_url": preview_url,
            "is_default": self.is_default,
            "created_at": time::isoformat(self.created_at),
            "updated_at": time::isoformat(self.updated_at),
        })
    }

    /// `TemplateResponse`.
    #[must_use]
    pub fn detail(&self, preview_url: &str) -> Value {
        let mut v = self.list_item(preview_url);
        v["merged_components"] = self.merged_components.clone();
        v["layouts"] = self.layouts.clone();
        v["theme"] = validate_theme(&self.theme).unwrap_or(Value::Null);
        v["fonts"] = Value::Object(self.fonts());
        v
    }
}

/// `_count_layouts`.
#[must_use]
pub fn count_layouts(layouts: &Value) -> usize {
    match layouts {
        Value::Object(m) => m.get("layouts").and_then(Value::as_array).map_or(0, Vec::len),
        Value::Array(a) => a.len(),
        _ => 0,
    }
}

/// `_coerce_font_map`.
#[must_use]
pub fn coerce_font_map(v: &Value) -> Map<String, Value> {
    let Some(m) = v.as_object() else { return Map::new() };
    m.iter()
        .filter_map(|(k, v)| {
            let (k, url) = (k.trim(), v.as_str()?.trim());
            (!k.is_empty() && !url.is_empty()).then(|| (k.to_owned(), Value::String(url.to_owned())))
        })
        .collect()
}

/// `PresentationThemeData.model_validate(v).model_dump()`: the known keys
/// only, all strings; `None` when invalid.
#[must_use]
pub fn validate_theme(v: &Value) -> Option<Value> {
    const COLORS: &[&str] = &[
        "primary", "background", "card", "stroke", "background_text", "primary_text", "graph_0", "graph_1", "graph_2",
        "graph_3", "graph_4", "graph_5", "graph_6", "graph_7", "graph_8", "graph_9",
    ];
    let colors = v.get("colors")?.as_object()?;
    let mut out_colors = Map::new();
    for k in COLORS {
        out_colors.insert((*k).to_owned(), Value::String(colors.get(*k)?.as_str()?.to_owned()));
    }
    let font = v.get("fonts")?.get("textFont")?;
    let name = font.get("name")?.as_str()?;
    let url = font.get("url")?.as_str()?;
    Some(json!({ "colors": out_colors, "fonts": { "textFont": { "name": name, "url": url } } }))
}

/// `normalize_icon_type`.
#[must_use]
pub fn normalize_icon_type(v: &Value) -> String {
    let Some(s) = v.as_str() else { return DEFAULT_ICON_TYPE.into() };
    let n = s.trim().to_lowercase().replace('_', "-");
    if ICON_TYPES.contains(&n.as_str()) { n } else { DEFAULT_ICON_TYPE.into() }
}

fn contains_icon_setting(m: &Map<String, Value>) -> bool {
    m.contains_key("icon_type")
        || m.contains_key("icon_weight")
        || m.get("settings").and_then(Value::as_object).is_some_and(contains_icon_setting)
}

/// `extract_icon_type_from_settings`.
#[must_use]
pub fn extract_icon_type(settings: &Value) -> String {
    let Some(m) = settings.as_object().filter(|m| !m.is_empty()) else { return DEFAULT_ICON_TYPE.into() };
    if let Some(nested) = m.get("settings").and_then(Value::as_object)
        && contains_icon_setting(nested)
    {
        return extract_icon_type(&Value::Object(nested.clone()));
    }
    if let Some(v) = m.get("icon_type") {
        return normalize_icon_type(v);
    }
    if let Some(v) = m.get("icon_weight") {
        return normalize_icon_type(v);
    }
    DEFAULT_ICON_TYPE.into()
}

/// Visible templates; with no owner (`DISABLE_AUTH`) all of them. Bind the
/// owner twice.
const VISIBLE: &str = "(? IS NULL OR owner_id = ? OR (owner_id IS NULL AND is_default = 1))";

pub async fn get(db: &Db, owner: Owner, id: &str) -> sqlx::Result<Option<Template>> {
    let row = sqlx::query(&format!("SELECT * FROM template_v2 WHERE id = ? AND {VISIBLE}"))
        .bind(id)
        .bind(owner.db())
        .bind(owner.db())
        .fetch_optional(db)
        .await?;
    Ok(row.as_ref().and_then(Template::from_row))
}

/// Newest first; `default` filters on `is_default`.
pub async fn list(db: &Db, owner: Owner, default: Option<bool>) -> sqlx::Result<Vec<Template>> {
    let rows = sqlx::query(&format!(
        "SELECT * FROM template_v2 WHERE {VISIBLE} AND (? IS NULL OR is_default = ?) ORDER BY created_at DESC"
    ))
    .bind(owner.db())
        .bind(owner.db())
    .bind(default)
    .bind(default)
    .fetch_all(db)
    .await?;
    Ok(rows.iter().filter_map(Template::from_row).collect())
}

pub async fn insert(db: &Db, t: &Template) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO template_v2 (id, name, description, raw_layouts, components, layouts, assets, created_at, updated_at, \
         merged_components, is_default, owner_id, theme) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&t.id)
    .bind(&t.name)
    .bind(&t.description)
    .bind(json_bind(&t.raw_layouts))
    .bind(json_bind(&t.components))
    .bind(json_bind(&t.layouts))
    .bind(json_bind(&t.assets))
    .bind(time::to_db(t.created_at))
    .bind(time::to_db(t.updated_at))
    .bind(json_bind(&t.merged_components))
    .bind(t.is_default)
    .bind(&t.owner_id)
    .bind(json_bind(&t.theme))
    .execute(db)
    .await?;
    Ok(())
}

/// Changes a template as it is stored now, and bumps `updated_at`: set only what the operation is
/// about (as [`crate::presentations::Change`]). It is an error if the template is gone.
pub async fn change(db: &Db, id: &str, change: impl FnOnce(&mut Template)) -> sqlx::Result<Template> {
    let mut tx = crate::db::begin_write(db).await?;
    let row = sqlx::query("SELECT * FROM template_v2 WHERE id = ?").bind(id).fetch_one(&mut *tx).await?;
    let mut t = Template::from_row(&row).ok_or(sqlx::Error::RowNotFound)?;
    change(&mut t);
    t.updated_at = time::now();
    sqlx::query(
        "UPDATE template_v2 SET name = ?, description = ?, raw_layouts = ?, components = ?, layouts = ?, assets = ?, \
         updated_at = ?, merged_components = ?, is_default = ?, theme = ? WHERE id = ?",
    )
    .bind(&t.name)
    .bind(&t.description)
    .bind(json_bind(&t.raw_layouts))
    .bind(json_bind(&t.components))
    .bind(json_bind(&t.layouts))
    .bind(json_bind(&t.assets))
    .bind(time::to_db(t.updated_at))
    .bind(json_bind(&t.merged_components))
    .bind(t.is_default)
    .bind(json_bind(&t.theme))
    .bind(id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(t)
}

pub async fn delete(db: &Db, id: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM template_v2 WHERE id = ?").bind(id).execute(db).await?;
    Ok(())
}

// ---- bundled defaults (`templates/default_templates.py`) ----

/// Rewrite `static/...` strings to their served `/app_data/templates/<id>/static/...` URL.
fn rewrite_static(v: &Value, id: &str) -> Result<Value> {
    Ok(match v {
        Value::String(s) if s.starts_with("static/") => {
            if s.split('/').any(|p| p == "..") {
                anyhow::bail!("Invalid default template static asset path: {s}");
            }
            Value::String(format!("/app_data/templates/{id}/{s}"))
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| rewrite_static(x, id)).collect::<Result<_>>()?),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| Ok((k.clone(), rewrite_static(x, id)?))).collect::<Result<_>>()?),
        other => other.clone(),
    })
}

/// `_collect_image_urls`: `data` of every `{"type": "image"}` node, first-seen order.
fn collect_image_urls(values: &[&Value]) -> Vec<String> {
    fn visit(v: &Value, seen: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                if m.get("type").and_then(Value::as_str) == Some("image")
                    && let Some(d) = m.get("data").and_then(Value::as_str).filter(|d| !d.is_empty())
                    && !seen.iter().any(|s| s == d)
                {
                    seen.push(d.to_owned());
                }
                m.values().for_each(|c| visit(c, seen));
            }
            Value::Array(a) => a.iter().for_each(|c| visit(c, seen)),
            _ => {}
        }
    }
    let mut seen = Vec::new();
    for v in values {
        visit(v, &mut seen);
    }
    seen
}

fn non_empty(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// `_load_default_template`.
fn load_default(dir: &Path) -> Result<Template> {
    let path = dir.join("template.json");
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let raw: Value = serde_json::from_str(&crate::icons::bundled::relink(&text))?;
    if !raw.is_object() {
        anyhow::bail!("Default template must be a JSON object: {}", path.display());
    }
    let id = non_empty(raw.get("id")).unwrap_or_else(|| dir.file_name().unwrap_or_default().to_string_lossy().into_owned());
    if id.contains('/') || id.contains('\\') {
        anyhow::bail!("Default template id cannot contain path separators: {id}");
    }
    let rw = rewrite_static(&raw, &id)?;
    let layouts = match rw.get("layouts") {
        Some(Value::Array(a)) => json!({ "layouts": a }),
        Some(v) => v.clone(),
        None => Value::Null,
    };
    let layouts = crate::template_layouts::normalize_slide_layouts(&layouts).map_err(anyhow::Error::msg)?;
    let merged = match rw.get("merged_components") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Array(a)) => {
            crate::template_layouts::normalize_merged_components(&json!({ "components": a })).map_err(anyhow::Error::msg)?
        }
        Some(v) => crate::template_layouts::normalize_merged_components(v).map_err(anyhow::Error::msg)?,
    };
    let icon_type = extract_icon_type(&rw);
    let mut assets = json!({
        "template_id": id,
        "icon_type": icon_type,
        "icon_weight": icon_type,
        "fonts": rw.get("fonts").filter(|f| f.is_object()).cloned().unwrap_or_else(|| json!({})),
        "images": collect_image_urls(&[&layouts, &merged]),
    });
    if let Some(t) = non_empty(rw.get("thumbnail")) {
        assets["thumbnail"] = Value::String(t);
    }
    let now = time::now();
    Ok(Template {
        name: non_empty(rw.get("name")).unwrap_or_else(|| id.clone()),
        description: non_empty(rw.get("description")),
        raw_layouts: Value::Null,
        components: rw.get("components").filter(|c| c.is_object()).cloned().unwrap_or(Value::Null),
        merged_components: merged,
        layouts,
        theme: rw.get("theme").filter(|t| t.is_object()).cloned().unwrap_or(Value::Null),
        assets,
        is_default: true,
        owner_id: None,
        created_at: now,
        updated_at: now,
        id,
    })
}

/// Every file under `root` as (relative path, size, mtime), sorted.
fn tree_fingerprint(root: &Path) -> Vec<(PathBuf, u64, Option<std::time::SystemTime>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
            if m.is_dir() {
                stack.push(p);
            } else if let Ok(rel) = p.strip_prefix(root) {
                out.push((rel.to_path_buf(), m.len(), m.modified().ok()));
            }
        }
    }
    out.sort();
    out
}

/// `shutil.copytree` (preserving mtimes, like `copy2`); refuses symlinks.
pub fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let ft = e.file_type()?;
        let to = dst.join(e.file_name());
        if ft.is_symlink() {
            return Err(std::io::Error::other("Template assets cannot contain symlinks"));
        } else if ft.is_dir() {
            copy_tree(&e.path(), &to)?;
        } else {
            std::fs::copy(e.path(), &to)?;
            if let Ok(mtime) = e.metadata().and_then(|m| m.modified()) {
                let _ = std::fs::File::options().write(true).open(&to).and_then(|f| f.set_modified(mtime));
            }
        }
    }
    Ok(())
}

/// `_copy_default_template_static_assets`: make `<app_data>/templates/<id>/static`
/// mirror the bundle. Skips the copy when the tree already matches (same
/// files, sizes and mtimes), so restarts do not rewrite ~80 MB each time.
fn sync_static(template_dir: &Path, app_data: &Path, id: &str) -> Result<()> {
    let src = template_dir.join("static");
    let dst = app_data.join("templates").join(id).join("static");
    if src.is_dir() && dst.is_dir() && tree_fingerprint(&src) == tree_fingerprint(&dst) {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_dir_all(&dst);
    if src.is_dir() {
        copy_tree(&src, &dst).with_context(|| format!("copying {}", src.display()))?;
    }
    Ok(())
}

/// `import_default_templates_on_startup`: insert or refresh every bundled
/// template (in name order, one commit each, so `created_at` follows that
/// order) and drop defaults that are no longer bundled.
pub async fn import_defaults(db: &Db, root: &Path, app_data: &Path) -> Result<()> {
    if !root.is_dir() {
        tracing::info!("Default templates directory not found: {}", root.display());
        return Ok(());
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join("template.json").is_file())
        .collect();
    dirs.sort();
    let fingerprint = source_fingerprint(root, &dirs);
    if let Some(ids) = unchanged_import(db, &fingerprint).await? {
        // Same bundle as last time: only make sure the static copies exist.
        let mut defaults = list_defaults(db).await?;
        defaults.sort();
        let mut expected = ids.clone();
        expected.sort();
        if defaults == expected && ids.len() == dirs.len() {
            for (dir, id) in dirs.iter().zip(&ids) {
                sync_static(dir, app_data, id)?;
            }
            return Ok(());
        }
    }
    let mut imported = Vec::new();
    for dir in &dirs {
        let template_dir = dir.clone();
        let app = app_data.to_path_buf();
        let t = tokio::task::spawn_blocking(move || {
            let t = load_default(&template_dir)?;
            sync_static(&template_dir, &app, &t.id)?;
            anyhow::Ok(t)
        })
        .await??;
        imported.push(t.id.clone());
        let existing = sqlx::query("SELECT * FROM template_v2 WHERE id = ?").bind(&t.id).fetch_optional(db).await?;
        match existing.as_ref().and_then(Template::from_row) {
            Some(e) => {
                let updated = Template {
                    id: e.id.clone(),
                    owner_id: e.owner_id.clone(),
                    created_at: e.created_at,
                    updated_at: e.updated_at,
                    ..t
                };
                if updated != e {
                    change(db, &e.id, |stored| *stored = updated).await?;
                }
            }
            None => insert(db, &t).await?,
        }
    }
    for stale in list_defaults(db).await?.into_iter().filter(|id| !imported.contains(id)) {
        delete(db, &stale).await?;
        let _ = std::fs::remove_dir_all(app_data.join("templates").join(&stale));
        tracing::info!("Removed stale default template: {stale}");
    }
    relink_icons(db).await?;
    record_import(db, &fingerprint, &imported).await?;
    Ok(())
}

/// Key of the import record in `keyvaluesqlmodel` (a row the old stack ignores).
const IMPORT_KEY: &str = "kinora:default-templates-import";
/// Change it when the same bundle has to be imported differently.
const IMPORT_REVISION: &str = "icons";

/// Decks and templates made before the icons were bundled link to the originals.
async fn relink_icons(db: &Db) -> Result<()> {
    let columns = [("presentations", "layout"), ("slides", "ui"), ("slides", "content"), ("template_v2", "layouts"), ("template_v2", "merged_components")];
    for (table, column) in columns {
        let rows = sqlx::query(&format!("SELECT rowid, {column} FROM {table} WHERE instr({column}, ?) > 0"))
            .bind(crate::upstream::ICON_HOST)
            .fetch_all(db)
            .await?;
        for row in rows {
            let (id, text): (i64, String) = (row.try_get(0)?, row.try_get(1)?);
            sqlx::query(&format!("UPDATE {table} SET {column} = ? WHERE rowid = ? AND {column} = ?"))
                .bind(crate::icons::bundled::relink(&text).as_ref())
                .bind(id)
                .bind(&text)
                .execute(db)
                .await?;
        }
    }
    Ok(())
}

/// Changes when any bundled file (path, size, mtime) or this build changes.
fn source_fingerprint(root: &Path, dirs: &[PathBuf]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(env!("CARGO_PKG_VERSION"));
    h.update(IMPORT_REVISION);
    for dir in dirs {
        h.update(dir.strip_prefix(root).unwrap_or(dir).to_string_lossy().as_bytes());
        for (rel, len, modified) in tree_fingerprint(dir) {
            let nanos = modified.and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
            h.update(format!("\0{}\0{len}\0{nanos}", rel.display()).as_bytes());
        }
    }
    crate::db::hex(&h.finalize())
}

/// The template ids of the last import, if it was of the same bundle.
async fn unchanged_import(db: &Db, fingerprint: &str) -> sqlx::Result<Option<Vec<String>>> {
    let value: Option<Option<String>> =
        sqlx::query_scalar("SELECT value FROM keyvaluesqlmodel WHERE \"key\" = ?").bind(IMPORT_KEY).fetch_optional(db).await?;
    let Some(Ok(v)) = value.flatten().map(|v| serde_json::from_str::<Value>(&v)) else { return Ok(None) };
    if v.get("fingerprint").and_then(Value::as_str) != Some(fingerprint) {
        return Ok(None);
    }
    Ok(v.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(|i| i.as_str().map(str::to_owned)).collect()))
}

async fn record_import(db: &Db, fingerprint: &str, ids: &[String]) -> sqlx::Result<()> {
    let value = json!({ "fingerprint": fingerprint, "ids": ids }).to_string();
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM keyvaluesqlmodel WHERE \"key\" = ?").bind(IMPORT_KEY).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO keyvaluesqlmodel (id, \"key\", value) VALUES (?, ?, ?)")
        .bind(crate::db::uuid_db(uuid::Uuid::new_v4()))
        .bind(IMPORT_KEY)
        .bind(value)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

async fn list_defaults(db: &Db) -> sqlx::Result<Vec<String>> {
    let rows = sqlx::query("SELECT id FROM template_v2 WHERE is_default = 1").fetch_all(db).await?;
    Ok(rows.iter().filter_map(|r| r.try_get("id").ok()).collect())
}

/// Replace a URL prefix in every string (`templates/cloning.py`).
#[must_use]
pub fn rewrite_prefix(v: &Value, from: &str, to: &str) -> Value {
    match v {
        Value::String(s) => match s.strip_prefix(from) {
            Some(rest) => Value::String(format!("{to}{rest}")),
            None => v.clone(),
        },
        Value::Array(a) => Value::Array(a.iter().map(|x| rewrite_prefix(x, from, to)).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), rewrite_prefix(x, from, to))).collect()),
        other => other.clone(),
    }
}

pub use crate::app_data::owned_dir;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_type_from_settings() {
        assert_eq!(extract_icon_type(&json!({})), "bold");
        assert_eq!(extract_icon_type(&json!({"icon_type": "Duo_Tone"})), "bold");
        assert_eq!(extract_icon_type(&json!({"icon_weight": " Light "})), "light");
        assert_eq!(extract_icon_type(&json!({"icon_type": "x", "settings": {"icon_type": "thin"}})), "thin");
    }

    #[test]
    fn collects_images_once() {
        let v = json!({"a": [{"type": "image", "data": "u1"}, {"type": "image", "data": "u1"}, {"x": {"type": "image", "data": "u2"}}]});
        assert_eq!(collect_image_urls(&[&v]), ["u1", "u2"]);
    }
}
