//! The `presentations` and `slides` tables, always scoped to one owner
//! (the old `services/database.py` owner filter).

use chrono::NaiveDateTime;
use serde_json::{Map, Value, json};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::auth::principal::Owner;
use crate::db::{Db, uuid_db, uuid_from_db};
use crate::py::py_truthy;
use crate::time;

pub const MAX_NUMBER_OF_SLIDES: i64 = 50;
pub const BLANK_LAYOUT_GROUP: &str = "blank";
pub const BLANK_LAYOUT_ID: &str = "__blank_slide__";

/// A stored JSON column: SQL `NULL` and JSON `null` both read as `Null`.
fn json_col(r: &SqliteRow, name: &str) -> Value {
    r.try_get::<Option<String>, _>(name)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null)
}

fn json_bind(v: &Value) -> Option<String> {
    (!v.is_null()).then(|| v.to_string())
}

fn ts(r: &SqliteRow, name: &str) -> NaiveDateTime {
    r.try_get::<String, _>(name).ok().and_then(|s| time::from_db(&s)).unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct Presentation {
    pub id: uuid::Uuid,
    pub owner_id: Option<uuid::Uuid>,
    pub version: String,
    pub content: String,
    pub n_slides: i64,
    pub language: String,
    pub title: Option<String>,
    pub file_paths: Value,
    pub outlines: Value,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    pub layout: Value,
    pub structure: Value,
    pub instructions: Option<String>,
    pub tone: Option<String>,
    pub verbosity: Option<String>,
    pub include_table_of_contents: bool,
    pub include_title_slide: bool,
    pub web_search: bool,
    pub theme: Value,
    pub fonts: Value,
    pub generation_mode: String,
    pub community_design_ids: Value,
}

impl Presentation {
    /// A new row with the model defaults.
    #[must_use]
    pub fn new(owner: Owner, content: String, n_slides: i64, language: String) -> Self {
        let now = time::now();
        Self {
            id: uuid::Uuid::new_v4(),
            owner_id: owner.0,
            version: "v2-standard".into(),
            content,
            n_slides,
            language,
            title: None,
            file_paths: Value::Null,
            outlines: Value::Null,
            created_at: now,
            updated_at: now,
            layout: Value::Null,
            structure: Value::Null,
            instructions: None,
            tone: None,
            verbosity: None,
            include_table_of_contents: false,
            include_title_slide: true,
            web_search: false,
            theme: Value::Null,
            fonts: Value::Null,
            generation_mode: "standard".into(),
            community_design_ids: Value::Null,
        }
    }

    fn from_row(r: &SqliteRow) -> Option<Self> {
        let flag = |n: &str| r.try_get::<Option<bool>, _>(n).ok().flatten().unwrap_or(false);
        Some(Self {
            id: uuid_from_db(&r.try_get::<String, _>("id").ok()?)?,
            owner_id: r.try_get::<Option<String>, _>("owner_id").ok().flatten().and_then(|s| uuid_from_db(&s)),
            version: r.try_get("version").ok()?,
            content: r.try_get("content").ok()?,
            n_slides: r.try_get("n_slides").ok()?,
            language: r.try_get("language").ok()?,
            title: r.try_get("title").ok()?,
            file_paths: json_col(r, "file_paths"),
            outlines: json_col(r, "outlines"),
            created_at: ts(r, "created_at"),
            updated_at: ts(r, "updated_at"),
            layout: json_col(r, "layout"),
            structure: json_col(r, "structure"),
            instructions: r.try_get("instructions").ok()?,
            tone: r.try_get("tone").ok()?,
            verbosity: r.try_get("verbosity").ok()?,
            include_table_of_contents: flag("include_table_of_contents"),
            include_title_slide: r.try_get::<Option<bool>, _>("include_title_slide").ok().flatten().unwrap_or(true),
            web_search: flag("web_search"),
            theme: json_col(r, "theme"),
            fonts: json_col(r, "fonts"),
            generation_mode: r.try_get("generation_mode").unwrap_or_else(|_| "standard".into()),
            community_design_ids: json_col(r, "community_design_ids"),
        })
    }

    /// A copy under a new id (`get_new_presentation`).
    #[must_use]
    pub fn duplicate(&self) -> Self {
        let now = time::now();
        Self { id: uuid::Uuid::new_v4(), created_at: now, updated_at: now, ..self.clone() }
    }

    #[must_use]
    pub fn can_regenerate(&self) -> bool {
        if self.generation_mode == "smart" {
            !self.content.trim().is_empty() || py_truthy(&self.file_paths) || py_truthy(&self.community_design_ids)
        } else {
            py_truthy(&self.outlines) && py_truthy(&self.structure) && py_truthy(&self.layout)
        }
    }

    /// `PresentationModel` as the API returns it (owner excluded).
    #[must_use]
    pub fn model(&self) -> Value {
        json!({
            "id": self.id.hyphenated().to_string(),
            "version": self.version,
            "content": self.content,
            "n_slides": self.n_slides,
            "language": self.language,
            "title": self.title,
            "file_paths": self.file_paths,
            "outlines": self.outlines,
            "created_at": time::isoformat(self.created_at),
            "updated_at": time::isoformat(self.updated_at),
            "layout": self.layout,
            "structure": self.structure,
            "instructions": self.instructions,
            "tone": self.tone,
            "verbosity": self.verbosity,
            "include_table_of_contents": self.include_table_of_contents,
            "include_title_slide": self.include_title_slide,
            "web_search": self.web_search,
            "theme": self.theme,
            "fonts": self.fonts,
            "generation_mode": self.generation_mode,
            "community_design_ids": self.community_design_ids,
        })
    }

    /// `PresentationWithSlides`.
    #[must_use]
    pub fn with_slides(&self, slides: &[Slide]) -> Value {
        json!({
            "id": self.id.hyphenated().to_string(),
            "version": self.version,
            "content": self.content,
            "n_slides": self.n_slides,
            "language": self.language,
            "title": self.title,
            "created_at": time::isoformat(self.created_at),
            "updated_at": time::isoformat(self.updated_at),
            "tone": self.tone,
            "verbosity": self.verbosity,
            "slides": slides.iter().map(Slide::model).collect::<Vec<_>>(),
            "fonts": self.fonts,
            "theme": self.theme,
            "generation_mode": self.generation_mode,
            "type": if self.generation_mode == "smart" { "smart" } else { "standard" },
            "can_regenerate": self.can_regenerate(),
            "community_design_ids": self.community_design_ids,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Slide {
    pub id: uuid::Uuid,
    pub owner_id: Option<uuid::Uuid>,
    pub presentation: uuid::Uuid,
    pub layout_group: String,
    pub layout: String,
    pub index: i64,
    pub content: Value,
    pub html_content: Option<String>,
    pub speaker_note: Option<String>,
    pub properties: Value,
    pub ui: Value,
}

impl Slide {
    fn from_row(r: &SqliteRow) -> Option<Self> {
        Some(Self {
            id: uuid_from_db(&r.try_get::<String, _>("id").ok()?)?,
            owner_id: r.try_get::<Option<String>, _>("owner_id").ok().flatten().and_then(|s| uuid_from_db(&s)),
            presentation: uuid_from_db(&r.try_get::<String, _>("presentation").ok()?)?,
            layout_group: r.try_get("layout_group").ok()?,
            layout: r.try_get("layout").ok()?,
            index: r.try_get("index").ok()?,
            content: json_col(r, "content"),
            html_content: r.try_get("html_content").ok()?,
            speaker_note: r.try_get("speaker_note").ok()?,
            properties: json_col(r, "properties"),
            ui: json_col(r, "ui"),
        })
    }

    /// The single empty slide of a blank deck.
    #[must_use]
    pub fn blank(owner: Owner, presentation: uuid::Uuid, layout_group: &str) -> Self {
        Self {
            id: uuid::Uuid::new_v4(),
            owner_id: owner.0,
            presentation,
            layout_group: layout_group.to_owned(),
            layout: BLANK_LAYOUT_ID.into(),
            index: 0,
            content: Value::Object(Map::new()),
            html_content: None,
            speaker_note: Some(String::new()),
            properties: Value::Null,
            ui: json!({
                "id": BLANK_LAYOUT_ID,
                "description": "Empty slide.",
                "background": "#FFFFFF",
                "components": [],
                "elements": [{
                    "type": "vector",
                    "shape": "polygon",
                    "points": [{"x": 0, "y": 0}, {"x": 1280, "y": 0}, {"x": 1280, "y": 720}, {"x": 0, "y": 720}],
                    "closed": true,
                    "fill": {"color": "#FFFFFF"},
                    "decorative": true,
                }],
            }),
        }
    }

    /// A copy attached to `presentation` (`get_new_slide`).
    #[must_use]
    pub fn duplicate(&self, presentation: uuid::Uuid) -> Self {
        Self { id: uuid::Uuid::new_v4(), presentation, ..self.clone() }
    }

    /// `SlideModel` as the API returns it.
    #[must_use]
    pub fn model(&self) -> Value {
        json!({
            "id": self.id.hyphenated().to_string(),
            "presentation": self.presentation.hyphenated().to_string(),
            "layout_group": self.layout_group,
            "layout": self.layout,
            "index": self.index,
            "content": self.content,
            "html_content": self.html_content,
            "speaker_note": self.speaker_note,
            "properties": self.properties,
            "ui": self.ui,
        })
    }
}

/// Owner scope of reads (and of deletes of a row read first): under
/// `DISABLE_AUTH` (no owner) the old ORM hook applied no filter at all.
/// Bind the owner twice.
const OWNER: &str = "(? IS NULL OR owner_id = ?)";

pub async fn get(db: &Db, owner: Owner, id: uuid::Uuid) -> sqlx::Result<Option<Presentation>> {
    let row = sqlx::query(&format!("SELECT * FROM presentations WHERE id = ? AND {OWNER}"))
        .bind(uuid_db(id))
        .bind(owner.db())
        .bind(owner.db())
        .fetch_optional(db)
        .await?;
    Ok(row.as_ref().and_then(Presentation::from_row))
}

/// Newest first; optionally only one version.
pub async fn list(db: &Db, owner: Owner, version: Option<&str>) -> sqlx::Result<Vec<Presentation>> {
    let rows = sqlx::query(&format!(
        "SELECT * FROM presentations WHERE {OWNER} AND (? IS NULL OR version = ?) ORDER BY created_at DESC"
    ))
    .bind(owner.db())
        .bind(owner.db())
    .bind(version)
    .bind(version)
    .fetch_all(db)
    .await?;
    Ok(rows.iter().filter_map(Presentation::from_row).collect())
}

/// Presentations that have a first slide, paired with it (the dashboard join).
pub async fn list_with_first_slide(db: &Db, owner: Owner, version: Option<&str>) -> sqlx::Result<Vec<(Presentation, Slide)>> {
    let presentations = list(db, owner, version).await?;
    let rows = sqlx::query(&format!("SELECT * FROM slides WHERE \"index\" = 0 AND {OWNER}"))
        .bind(owner.db())
        .bind(owner.db())
        .fetch_all(db)
        .await?;
    let firsts: Vec<Slide> = rows.iter().filter_map(Slide::from_row).collect();
    let mut out = Vec::new();
    for p in presentations {
        // An inner join yields one row per matching slide.
        for s in firsts.iter().filter(|s| s.presentation == p.id) {
            out.push((p.clone(), s.clone()));
        }
    }
    Ok(out)
}

pub async fn slides(db: &Db, owner: Owner, presentation: uuid::Uuid) -> sqlx::Result<Vec<Slide>> {
    let rows = sqlx::query(&format!("SELECT * FROM slides WHERE presentation = ? AND {OWNER} ORDER BY \"index\""))
        .bind(uuid_db(presentation))
        .bind(owner.db())
        .bind(owner.db())
        .fetch_all(db)
        .await?;
    Ok(rows.iter().filter_map(Slide::from_row).collect())
}

async fn insert_presentation(tx: &mut sqlx::SqliteConnection, p: &Presentation) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO presentations (id, content, n_slides, language, title, file_paths, outlines, created_at, updated_at, \
         layout, structure, instructions, tone, verbosity, include_table_of_contents, include_title_slide, web_search, \
         theme, version, fonts, owner_id, generation_mode, community_design_ids) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(uuid_db(p.id))
    .bind(&p.content)
    .bind(p.n_slides)
    .bind(&p.language)
    .bind(&p.title)
    .bind(json_bind(&p.file_paths))
    .bind(json_bind(&p.outlines))
    .bind(time::to_db(p.created_at))
    .bind(time::to_db(p.updated_at))
    .bind(json_bind(&p.layout))
    .bind(json_bind(&p.structure))
    .bind(&p.instructions)
    .bind(&p.tone)
    .bind(&p.verbosity)
    .bind(p.include_table_of_contents)
    .bind(p.include_title_slide)
    .bind(p.web_search)
    .bind(json_bind(&p.theme))
    .bind(&p.version)
    .bind(json_bind(&p.fonts))
    .bind(p.owner_id.map(uuid_db))
    .bind(&p.generation_mode)
    .bind(json_bind(&p.community_design_ids))
    .execute(tx)
    .await?;
    Ok(())
}

async fn insert_slide(tx: &mut sqlx::SqliteConnection, s: &Slide) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO slides (id, presentation, layout_group, layout, \"index\", content, html_content, speaker_note, \
         properties, ui, owner_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, COALESCE((SELECT owner_id FROM presentations WHERE id = ?), ?))",
    )
    .bind(uuid_db(s.id))
    .bind(uuid_db(s.presentation))
    .bind(&s.layout_group)
    .bind(&s.layout)
    .bind(s.index)
    .bind(json_bind(&s.content))
    .bind(&s.html_content)
    .bind(&s.speaker_note)
    .bind(json_bind(&s.properties))
    .bind(json_bind(&s.ui))
    // The deck's owner, also when it is edited with `DISABLE_AUTH`, where nobody is the owner.
    .bind(uuid_db(s.presentation))
    .bind(s.owner_id.map(uuid_db))
    .execute(tx)
    .await?;
    Ok(())
}

/// Insert a presentation and its slides in one transaction.
pub async fn create(db: &Db, p: &Presentation, slides: &[Slide]) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    insert_presentation(&mut tx, p).await?;
    for s in slides {
        insert_slide(&mut tx, s).await?;
    }
    tx.commit().await
}

/// Persist `n_slides`/`title` (bumping `updated_at`) and, when `slides` is
/// given, replace the owner's slides of this presentation.
/// `dirty` says whether a column changed (SQLAlchemy only bumps `updated_at`
/// when it emits an UPDATE).
pub async fn update(db: &Db, owner: Owner, p: &mut Presentation, dirty: bool, slides: Option<&[Slide]>) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    if dirty {
        p.updated_at = time::now();
        sqlx::query("UPDATE presentations SET n_slides = ?, title = ?, updated_at = ? WHERE id = ?")
            .bind(p.n_slides)
            .bind(&p.title)
            .bind(time::to_db(p.updated_at))
            .bind(uuid_db(p.id))
            .execute(&mut *tx)
            .await?;
    }
    if let Some(slides) = slides {
        delete_slides(&mut *tx, owner, p.id).await?;
        for s in slides {
            insert_slide(&mut tx, s).await?;
        }
    }
    tx.commit().await
}

pub async fn delete(db: &Db, owner: Owner, id: uuid::Uuid) -> sqlx::Result<bool> {
    let r = sqlx::query(&format!("DELETE FROM presentations WHERE id = ? AND {OWNER}"))
        .bind(uuid_db(id))
        .bind(owner.db())
        .bind(owner.db())
        .execute(db)
        .await?;
    Ok(r.rows_affected() > 0)
}

/// Insert a new presentation row without slides.
pub async fn insert(db: &Db, p: &Presentation) -> sqlx::Result<()> {
    create(db, p, &[]).await
}

/// One slide by id (owner-scoped).
pub async fn get_slide(db: &Db, owner: Owner, id: uuid::Uuid) -> sqlx::Result<Option<Slide>> {
    let row = sqlx::query(&format!("SELECT * FROM slides WHERE id = ? AND {OWNER}"))
        .bind(uuid_db(id))
        .bind(owner.db())
        .bind(owner.db())
        .fetch_optional(db)
        .await?;
    Ok(row.as_ref().and_then(Slide::from_row))
}

/// Delete the slides of a presentation that [`slides`] reads.
pub async fn delete_slides(db: impl sqlx::SqliteExecutor<'_>, owner: Owner, presentation: uuid::Uuid) -> sqlx::Result<()> {
    sqlx::query(&format!("DELETE FROM slides WHERE presentation = ? AND {OWNER}"))
        .bind(uuid_db(presentation))
        .bind(owner.db())
        .bind(owner.db())
        .execute(db)
        .await?;
    Ok(())
}

/// Changes to decks that are made together or not at all.
///
/// A row is changed as it is stored now: one that was read before a long call to a model may lack
/// what the user wrote meanwhile. So set only what the operation is about.
pub struct Change(sqlx::Transaction<'static, sqlx::Sqlite>);

impl Change {
    pub async fn begin(db: &Db) -> sqlx::Result<Self> {
        Ok(Self(crate::db::begin_write(db).await?))
    }

    pub async fn commit(self) -> sqlx::Result<()> {
        self.0.commit().await
    }

    /// Changes a slide, also its id. It is an error if the slide is gone.
    pub async fn slide(&mut self, id: uuid::Uuid, change: impl FnOnce(&mut Slide)) -> sqlx::Result<Slide> {
        let row = sqlx::query("SELECT * FROM slides WHERE id = ?").bind(uuid_db(id)).fetch_one(&mut *self.0).await?;
        let mut s = Slide::from_row(&row).ok_or(sqlx::Error::RowNotFound)?;
        change(&mut s);
        sqlx::query(
            "UPDATE slides SET id = ?, layout_group = ?, layout = ?, \"index\" = ?, content = ?, html_content = ?, \
             speaker_note = ?, properties = ?, ui = ? WHERE id = ?",
        )
        .bind(uuid_db(s.id))
        .bind(&s.layout_group)
        .bind(&s.layout)
        .bind(s.index)
        .bind(json_bind(&s.content))
        .bind(&s.html_content)
        .bind(&s.speaker_note)
        .bind(json_bind(&s.properties))
        .bind(json_bind(&s.ui))
        .bind(uuid_db(id))
        .execute(&mut *self.0)
        .await?;
        Ok(s)
    }

    /// Changes a deck and bumps `updated_at`. It is an error if the deck is gone.
    pub async fn presentation(&mut self, id: uuid::Uuid, change: impl FnOnce(&mut Presentation)) -> sqlx::Result<Presentation> {
        let row = sqlx::query("SELECT * FROM presentations WHERE id = ?").bind(uuid_db(id)).fetch_one(&mut *self.0).await?;
        let mut p = Presentation::from_row(&row).ok_or(sqlx::Error::RowNotFound)?;
        change(&mut p);
        p.updated_at = time::now();
        sqlx::query(
            "UPDATE presentations SET content = ?, n_slides = ?, language = ?, title = ?, file_paths = ?, outlines = ?, \
             updated_at = ?, layout = ?, structure = ?, instructions = ?, tone = ?, verbosity = ?, \
             include_table_of_contents = ?, include_title_slide = ?, web_search = ?, theme = ?, version = ?, fonts = ?, \
             generation_mode = ?, community_design_ids = ? WHERE id = ?",
        )
        .bind(&p.content)
        .bind(p.n_slides)
        .bind(&p.language)
        .bind(&p.title)
        .bind(json_bind(&p.file_paths))
        .bind(json_bind(&p.outlines))
        .bind(time::to_db(p.updated_at))
        .bind(json_bind(&p.layout))
        .bind(json_bind(&p.structure))
        .bind(&p.instructions)
        .bind(&p.tone)
        .bind(&p.verbosity)
        .bind(p.include_table_of_contents)
        .bind(p.include_title_slide)
        .bind(p.web_search)
        .bind(json_bind(&p.theme))
        .bind(&p.version)
        .bind(json_bind(&p.fonts))
        .bind(&p.generation_mode)
        .bind(json_bind(&p.community_design_ids))
        .bind(uuid_db(id))
        .execute(&mut *self.0)
        .await?;
        Ok(p)
    }

    pub async fn add(&mut self, slides: &[Slide]) -> sqlx::Result<()> {
        for s in slides {
            insert_slide(&mut self.0, s).await?;
        }
        Ok(())
    }

    /// Adds a slide at its index, or at the end if the deck has become shorter; those from there on
    /// move back. Returns how many did.
    pub async fn insert(&mut self, owner: Owner, slide: &mut Slide) -> sqlx::Result<u64> {
        let end: Option<i64> = sqlx::query_scalar(&format!("SELECT MAX(\"index\") + 1 FROM slides WHERE presentation = ? AND {OWNER}"))
            .bind(uuid_db(slide.presentation))
            .bind(owner.db())
            .bind(owner.db())
            .fetch_one(&mut *self.0)
            .await?;
        slide.index = slide.index.min(end.unwrap_or(0));
        let moved = self.shift(owner, slide.presentation, slide.index, 1).await?;
        insert_slide(&mut self.0, slide).await?;
        Ok(moved)
    }

    /// Returns the index that the slide had. It is an error if it is gone.
    pub async fn delete(&mut self, id: uuid::Uuid) -> sqlx::Result<i64> {
        sqlx::query_scalar("DELETE FROM slides WHERE id = ? RETURNING \"index\"").bind(uuid_db(id)).fetch_one(&mut *self.0).await
    }

    /// Sets the deck's number of slides to what it has.
    pub async fn count(&mut self, id: uuid::Uuid) -> sqlx::Result<()> {
        let count = sqlx::query_scalar("SELECT COUNT(*) FROM slides WHERE presentation = ?").bind(uuid_db(id)).fetch_one(&mut *self.0).await?;
        self.presentation(id, |p| p.n_slides = count).await.map(drop)
    }

    /// Deletes a slide and closes the gap. Returns how many slides moved.
    pub async fn remove(&mut self, owner: Owner, slide: &Slide) -> sqlx::Result<u64> {
        let index = self.delete(slide.id).await?;
        self.shift(owner, slide.presentation, index + 1, -1).await
    }

    /// Deletes the slides of a deck that [`slides`] reads.
    pub async fn clear(&mut self, owner: Owner, presentation: uuid::Uuid) -> sqlx::Result<()> {
        delete_slides(&mut *self.0, owner, presentation).await
    }

    /// The pictures made for the slides.
    pub async fn pictures(&mut self, pictures: &[crate::images::ImageAsset]) -> sqlx::Result<()> {
        for a in pictures {
            crate::images::insert(&mut *self.0, a).await?;
        }
        Ok(())
    }

    async fn shift(&mut self, owner: Owner, presentation: uuid::Uuid, from: i64, by: i64) -> sqlx::Result<u64> {
        let done = sqlx::query(&format!("UPDATE slides SET \"index\" = \"index\" + ? WHERE presentation = ? AND \"index\" >= ? AND {OWNER}"))
            .bind(by)
            .bind(uuid_db(presentation))
            .bind(from)
            .bind(owner.db())
            .bind(owner.db())
            .execute(&mut *self.0)
            .await?;
        Ok(done.rows_affected())
    }
}

/// [`Change::slide`] alone.
pub async fn change_slide(db: &Db, id: uuid::Uuid, change: impl FnOnce(&mut Slide)) -> sqlx::Result<Slide> {
    let mut all = Change::begin(db).await?;
    let slide = all.slide(id, change).await?;
    all.commit().await?;
    Ok(slide)
}

/// [`Change::presentation`] alone.
pub async fn change(db: &Db, id: uuid::Uuid, change: impl FnOnce(&mut Presentation)) -> sqlx::Result<Presentation> {
    let mut all = Change::begin(db).await?;
    let p = all.presentation(id, change).await?;
    all.commit().await?;
    Ok(p)
}
