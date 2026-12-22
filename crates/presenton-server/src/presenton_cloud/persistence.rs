//! Local mirrors of cloud-generated presentations
//! (`services/presenton_cloud_persistence.py`), so they appear in the
//! dashboard and open in the editor like local ones.

use serde_json::{Map, Value, json};
use sqlx::Row;

use crate::db::{Db, uuid_db, uuid_from_db};
use crate::time;

type Payload = Map<String, Value>;

fn uuid_of(v: Option<&Value>) -> Option<uuid::Uuid> {
    match v? {
        Value::String(s) => uuid::Uuid::parse_str(s).ok(),
        _ => None,
    }
}

fn text(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_owned)
}

fn dict(v: Option<&Value>) -> Option<Value> {
    v.filter(|v| v.is_object()).cloned()
}

fn json_text(v: Option<&Value>) -> Option<String> {
    v.filter(|v| !v.is_null()).map(Value::to_string)
}

/// Python truthiness of a JSON value.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `payload.get(a) or payload.get(b)`.
fn either<'a>(p: &'a Payload, a: &str, b: &str) -> Option<&'a Value> {
    if truthy(p.get(a)) { p.get(a) } else { p.get(b) }
}

fn non_negative_int(v: Option<&Value>) -> Option<i64> {
    v.filter(|v| v.is_i64() || v.is_u64()).and_then(Value::as_i64).filter(|n| *n >= 0)
}

async fn owner_of(db: &Db, id: uuid::Uuid) -> sqlx::Result<Option<Option<uuid::Uuid>>> {
    let row = sqlx::query("SELECT owner_id FROM presentations WHERE id = ?").bind(uuid_db(id)).fetch_optional(db).await?;
    Ok(row.map(|r| r.try_get::<Option<String>, _>("owner_id").ok().flatten().and_then(|s| uuid_from_db(&s))))
}

const INSERT_PRESENTATION: &str = "INSERT INTO presentations (id, content, n_slides, language, title, file_paths, created_at, \
     updated_at, instructions, tone, verbosity, include_table_of_contents, include_title_slide, web_search, version, owner_id, \
     generation_mode, community_design_ids) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'v2-standard', ?, ?, ?)";

/// `persist_cloud_presentation_created`.
pub async fn presentation_created(db: &Db, owner: Option<uuid::Uuid>, request: &Payload, cloud: &Payload) -> sqlx::Result<()> {
    let Some(id) = uuid_of(either(cloud, "id", "presentation_id")) else {
        tracing::warn!("Cloud create response did not include a valid presentation id");
        return Ok(());
    };
    let n_slides = non_negative_int(cloud.get("n_slides")).or_else(|| non_negative_int(request.get("n_slides"))).unwrap_or(0);
    let mode = request.get("generation_mode").and_then(Value::as_str).filter(|m| *m == "smart").unwrap_or("standard");
    if let Some(existing_owner) = owner_of(db, id).await? {
        if existing_owner != owner {
            tracing::error!("Refusing to overwrite another user's local presentation: {id}");
            return Ok(());
        }
        sqlx::query("UPDATE presentations SET generation_mode = ?, updated_at = ? WHERE id = ?")
            .bind(mode)
            .bind(time::to_db(time::now()))
            .bind(uuid_db(id))
            .execute(db)
            .await?;
        return Ok(());
    }
    let str_or = |key: &str| text(cloud.get(key)).or_else(|| text(request.get(key))).unwrap_or_default();
    let opt_text = |key: &str| text(cloud.get(key)).filter(|s| !s.is_empty()).or_else(|| text(request.get(key)));
    let file_paths = request.get("file_paths").and_then(Value::as_array).map(|a| {
        a.iter().filter(|v| v.is_string()).cloned().collect::<Vec<_>>()
    });
    let file_paths = file_paths.filter(|a| !a.is_empty()).map(Value::Array);
    let flag = |key: &str, default: bool| request.get(key).map_or(default, |v| truthy(Some(v)));
    let community = request.get("community_design_ids").filter(|v| v.is_array()).cloned();
    let now = time::to_db(time::now());
    sqlx::query(INSERT_PRESENTATION)
        .bind(uuid_db(id))
        .bind(str_or("content"))
        .bind(n_slides)
        .bind(str_or("language"))
        .bind(text(cloud.get("title")))
        .bind(json_text(file_paths.as_ref()))
        .bind(&now)
        .bind(&now)
        .bind(text(request.get("instructions")))
        .bind(opt_text("tone"))
        .bind(opt_text("verbosity"))
        .bind(flag("include_table_of_contents", false))
        .bind(flag("include_title_slide", true))
        .bind(flag("web_search", false))
        .bind(owner.map(uuid_db))
        .bind(mode)
        .bind(json_text(community.as_ref()))
        .execute(db)
        .await?;
    Ok(())
}

fn has_html(slide: &Value) -> bool {
    let Some(s) = slide.as_object() else { return false };
    either(s, "html_content", "html").and_then(Value::as_str).is_some_and(|h| !h.trim().is_empty())
}

/// `persist_cloud_presentation_complete`: replace the local copy with the
/// cloud presentation and its slides.
pub async fn presentation_complete(db: &Db, owner: Option<uuid::Uuid>, cloud: &Payload, mode: Option<&str>) -> sqlx::Result<()> {
    let id = uuid_of(cloud.get("id"));
    let slides = cloud.get("slides").and_then(Value::as_array);
    let (Some(id), Some(slides)) = (id, slides) else {
        tracing::warn!("Cloud completion payload is missing presentation data");
        return Ok(());
    };
    let payload_mode = match either(cloud, "type", "generation_mode").and_then(Value::as_str) {
        Some(m @ ("standard" | "smart")) => m.to_owned(),
        _ => match mode {
            Some(m @ ("standard" | "smart")) => m.to_owned(),
            _ => if slides.iter().any(has_html) { "smart" } else { "standard" }.to_owned(),
        },
    };
    let existing = owner_of(db, id).await?;
    if existing.is_some_and(|o| o != owner) {
        tracing::error!("Refusing to overwrite another user's local presentation: {id}");
        return Ok(());
    }
    let mut tx = db.begin().await?;
    let now = time::to_db(time::now());
    let n_slides = cloud.get("n_slides").filter(|v| v.is_i64()).and_then(Value::as_i64).unwrap_or_else(|| i64::try_from(slides.len()).unwrap_or(i64::MAX));
    if existing.is_none() {
        sqlx::query(INSERT_PRESENTATION)
            .bind(uuid_db(id))
            .bind(text(cloud.get("content")).unwrap_or_default())
            .bind(n_slides)
            .bind(text(cloud.get("language")).unwrap_or_default())
            .bind(Option::<String>::None)
            .bind(Option::<String>::None)
            .bind(&now)
            .bind(&now)
            .bind(Option::<String>::None)
            .bind(Option::<String>::None)
            .bind(Option::<String>::None)
            .bind(false)
            .bind(true)
            .bind(false)
            .bind(owner.map(uuid_db))
            .bind(&payload_mode)
            .bind(Option::<String>::None)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "UPDATE presentations SET generation_mode = ?, content = COALESCE(?, content), n_slides = ?, \
         language = COALESCE(?, language), title = ?, tone = ?, verbosity = ?, theme = ?, fonts = ?, owner_id = ?, \
         updated_at = ? WHERE id = ?",
    )
    .bind(&payload_mode)
    .bind(text(cloud.get("content")))
    .bind(n_slides)
    .bind(text(cloud.get("language")))
    .bind(text(cloud.get("title")))
    .bind(text(cloud.get("tone")))
    .bind(text(cloud.get("verbosity")))
    .bind(json_text(dict(cloud.get("theme")).as_ref()))
    .bind(json_text(dict(cloud.get("fonts")).as_ref()))
    .bind(owner.map(uuid_db))
    .bind(&now)
    .bind(uuid_db(id))
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM slides WHERE presentation = ?").bind(uuid_db(id)).execute(&mut *tx).await?;
    for (fallback_index, value) in slides.iter().enumerate() {
        let Some(s) = value.as_object() else { continue };
        let slide_id = uuid_of(s.get("id")).unwrap_or_else(uuid::Uuid::new_v4);
        let html = text(either(s, "html_content", "html"));
        let kind = if truthy(html.as_ref().map(|h| json!(h)).as_ref()) { "smart-html" } else { "cloud" };
        let presentation = uuid_of(s.get("presentation")).or_else(|| uuid_of(s.get("presentation_id"))).unwrap_or(id);
        let index = s.get("index").filter(|v| v.is_i64()).and_then(Value::as_i64).unwrap_or_else(|| i64::try_from(fallback_index).unwrap_or(i64::MAX));
        let content = dict(s.get("content")).filter(|c| truthy(Some(c))).unwrap_or_else(|| json!({}));
        sqlx::query(
            "INSERT INTO slides (id, presentation, layout_group, layout, \"index\", content, html_content, speaker_note, \
             properties, ui, owner_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(uuid_db(slide_id))
        .bind(uuid_db(presentation))
        .bind(text(s.get("layout_group")).unwrap_or_else(|| kind.into()))
        .bind(text(s.get("layout")).unwrap_or_else(|| kind.into()))
        .bind(index)
        .bind(content.to_string())
        .bind(&html)
        .bind(text(s.get("speaker_note")))
        .bind(json_text(dict(s.get("properties")).as_ref()))
        .bind(json_text(dict(s.get("ui")).as_ref()))
        .bind(owner.map(uuid_db))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

/// `get_local_presentation_generation_mode`.
pub async fn local_generation_mode(db: &Db, owner: Option<uuid::Uuid>, id: uuid::Uuid) -> sqlx::Result<Option<&'static str>> {
    let row = sqlx::query("SELECT owner_id, generation_mode FROM presentations WHERE id = ?")
        .bind(uuid_db(id))
        .fetch_optional(db)
        .await?;
    let Some(r) = row else { return Ok(None) };
    let row_owner = r.try_get::<Option<String>, _>("owner_id")?.and_then(|s| uuid_from_db(&s));
    if row_owner != owner {
        return Ok(None);
    }
    let mode: Option<String> = r.try_get("generation_mode")?;
    Ok(Some(if mode.as_deref() == Some("smart") { "smart" } else { "standard" }))
}

/// `get_local_slide_presentation_id`.
pub async fn local_slide_presentation(db: &Db, owner: Option<uuid::Uuid>, slide: uuid::Uuid) -> sqlx::Result<Option<uuid::Uuid>> {
    let row = sqlx::query("SELECT owner_id, presentation FROM slides WHERE id = ?").bind(uuid_db(slide)).fetch_optional(db).await?;
    let Some(r) = row else { return Ok(None) };
    let row_owner = r.try_get::<Option<String>, _>("owner_id")?.and_then(|s| uuid_from_db(&s));
    if row_owner != owner {
        return Ok(None);
    }
    Ok(r.try_get::<String, _>("presentation").ok().and_then(|s| uuid_from_db(&s)))
}
