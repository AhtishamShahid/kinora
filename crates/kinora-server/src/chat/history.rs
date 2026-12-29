//! `services/chat/sql_chat_history.py` + `conversation_store.py`: chat
//! threads persisted as `chat_history_messages` rows, scoped to one owner
//! (reads: `(owner IS NULL OR owner_id = owner)`, deletes too,
//! as the old ORM hooks did).

use chrono::NaiveDateTime;
use serde_json::Value;
use sqlx::Row;

use crate::auth::principal::Owner;
use crate::db::{Db, uuid_db};
use crate::py::{py_len, py_prefix, py_strip};
use crate::pyjson::dumps;
use crate::time;

/// What a chat thread belongs to (`_resource_filter`).
#[derive(Debug, Clone)]
pub enum Resource {
    Presentation(uuid::Uuid),
    Template(String),
}

impl Resource {
    fn clause(&self) -> &'static str {
        match self {
            Self::Presentation(_) => "presentation_id = ?",
            Self::Template(_) => "template_v2_id = ?",
        }
    }

    fn bind_value(&self) -> String {
        match self {
            Self::Presentation(id) => uuid_db(*id),
            Self::Template(id) => id.clone(),
        }
    }

    fn columns(&self) -> (Option<String>, Option<String>) {
        match self {
            Self::Presentation(id) => (Some(uuid_db(*id)), None),
            Self::Template(id) => (None, Some(id.clone())),
        }
    }
}

const OWNER: &str = "(? IS NULL OR owner_id = ?)";

/// One stored message (`load_messages_with_meta`).
#[derive(Debug, Clone)]
pub struct StoredMessage {
    pub role: String,
    pub content: String,
    /// `created_at.isoformat()`.
    pub created_at: Option<String>,
}

/// A conversation summary (`list_conversations`).
#[derive(Debug, Clone)]
pub struct ConversationSummary {
    pub conversation_id: String,
    pub updated_at: Option<String>,
    pub last_message_preview: String,
}

fn created(r: &sqlx::sqlite::SqliteRow) -> Option<NaiveDateTime> {
    r.try_get::<String, _>("created_at").ok().and_then(|s| time::from_db(&s))
}

/// `load_messages_with_meta`, oldest first.
pub async fn load_messages_with_meta(
    db: &Db,
    owner: Owner,
    resource: &Resource,
    conversation_id: uuid::Uuid,
) -> sqlx::Result<Vec<StoredMessage>> {
    let rows = sqlx::query(&format!(
        "SELECT role, content, created_at FROM chat_history_messages WHERE {} AND conversation_id = ? AND {OWNER} \
         ORDER BY position ASC",
        resource.clause()
    ))
    .bind(resource.bind_value())
    .bind(uuid_db(conversation_id))
    .bind(owner.db())
    .bind(owner.db())
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .map(|r| StoredMessage {
            role: r.try_get("role").unwrap_or_default(),
            content: r.try_get("content").unwrap_or_default(),
            created_at: created(r).map(time::isoformat),
        })
        .collect())
}

/// `load_messages`: `(role, content)` pairs.
pub async fn load_messages(
    db: &Db,
    owner: Owner,
    resource: &Resource,
    conversation_id: uuid::Uuid,
) -> sqlx::Result<Vec<(String, String)>> {
    Ok(load_messages_with_meta(db, owner, resource, conversation_id)
        .await?
        .into_iter()
        .map(|m| (m.role, m.content))
        .collect())
}

/// `delete_conversation`.
pub async fn delete_conversation(db: &Db, owner: Owner, resource: &Resource, conversation_id: uuid::Uuid) -> sqlx::Result<()> {
    sqlx::query(&format!(
        "DELETE FROM chat_history_messages WHERE {} AND conversation_id = ? AND {OWNER}",
        resource.clause()
    ))
    .bind(resource.bind_value())
    .bind(uuid_db(conversation_id))
    .bind(owner.db())
    .bind(owner.db())
    .execute(db)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert(
    conn: &mut sqlx::SqliteConnection,
    owner: Owner,
    resource: &Resource,
    conversation_id: uuid::Uuid,
    position: i64,
    role: &str,
    content: &str,
    created_at: NaiveDateTime,
    tool_calls: Option<&[String]>,
) -> sqlx::Result<()> {
    let (presentation_id, template_id) = resource.columns();
    let tool_calls = tool_calls.filter(|t| !t.is_empty()).map(|t| {
        dumps(&Value::Array(t.iter().cloned().map(Value::String).collect()))
    });
    sqlx::query(
        "INSERT INTO chat_history_messages (id, owner_id, presentation_id, template_v2_id, conversation_id, position, \
         role, content, created_at, tool_calls) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(uuid_db(uuid::Uuid::new_v4()))
    .bind(owner.db())
    .bind(presentation_id)
    .bind(template_id)
    .bind(uuid_db(conversation_id))
    .bind(position)
    .bind(role)
    .bind(content)
    .bind(time::to_db(created_at))
    .bind(tool_calls)
    .execute(conn)
    .await?;
    Ok(())
}

/// `append_turn`: the user message and the reply, as the next two positions.
pub async fn append_turn(
    db: &Db,
    owner: Owner,
    resource: &Resource,
    conversation_id: uuid::Uuid,
    user_message: &str,
    assistant_message: &str,
    tool_calls: &[String],
) -> sqlx::Result<()> {
    let mut tx = crate::db::begin_write(db).await?;
    let max: Option<i64> = sqlx::query_scalar(&format!(
        "SELECT MAX(position) FROM chat_history_messages WHERE {} AND conversation_id = ? AND {OWNER}",
        resource.clause()
    ))
    .bind(resource.bind_value())
    .bind(uuid_db(conversation_id))
    .bind(owner.db())
    .bind(owner.db())
    .fetch_one(&mut *tx)
    .await?;
    let next = max.unwrap_or(0) + 1;
    let now = time::now();
    insert(&mut tx, owner, resource, conversation_id, next, "user", user_message, now, None).await?;
    let later = now + chrono::Duration::microseconds(1);
    insert(&mut tx, owner, resource, conversation_id, next + 1, "assistant", assistant_message, later, Some(tool_calls)).await?;
    tx.commit().await
}

fn compact_preview(content: &str) -> String {
    let preview = py_strip(content);
    if py_len(preview) > 200 {
        format!("{}…", py_prefix(preview, 200))
    } else {
        preview.to_owned()
    }
}

/// `list_conversations`: newest first, one entry per thread.
pub async fn list_conversations(db: &Db, owner: Owner, resource: &Resource) -> sqlx::Result<Vec<ConversationSummary>> {
    let rows = sqlx::query(&format!(
        "SELECT conversation_id, content, created_at FROM chat_history_messages WHERE {} AND {OWNER} \
         ORDER BY created_at DESC, position DESC",
        resource.clause()
    ))
    .bind(resource.bind_value())
    .bind(owner.db())
    .bind(owner.db())
    .fetch_all(db)
    .await?;
    let mut out: Vec<ConversationSummary> = Vec::new();
    for r in &rows {
        let raw: String = r.try_get("conversation_id").unwrap_or_default();
        let id = crate::db::uuid_from_db(&raw).map_or(raw, |u| u.hyphenated().to_string());
        if out.iter().any(|s| s.conversation_id == id) {
            continue;
        }
        let content: String = r.try_get("content").unwrap_or_default();
        out.push(ConversationSummary {
            conversation_id: id,
            updated_at: created(r).map(time::isoformat),
            last_message_preview: compact_preview(&content),
        });
    }
    // Stable, like `list.sort(reverse=True)` on the ISO strings.
    out.sort_by(|a, b| b.updated_at.as_deref().unwrap_or("").cmp(a.updated_at.as_deref().unwrap_or("")));
    Ok(out)
}

// ---------------------------------------------------------------------------
// ChatConversationStore

/// `ChatConversationStore.load_history`: the SQL thread, else the legacy
/// memory store's copy (migrated into SQL).
pub async fn load_history(
    db: &Db,
    owner: Owner,
    resource: &Resource,
    conversation_id: uuid::Uuid,
) -> sqlx::Result<Vec<(String, String)>> {
    let messages = load_messages(db, owner, resource, conversation_id).await?;
    if !messages.is_empty() {
        return Ok(messages);
    }
    let Resource::Presentation(presentation_id) = resource else { return Ok(Vec::new()) };
    // The memory store does not know owners.
    if crate::presentations::get(db, owner, *presentation_id).await?.is_none() {
        return Ok(Vec::new());
    }
    let legacy = crate::chat::mem0::chat_load_history(*presentation_id, conversation_id).await;
    if !legacy.is_empty() {
        replace_messages(db, owner, resource, conversation_id, &legacy).await?;
    }
    Ok(legacy)
}

/// `ChatConversationStore.append_turn`.
pub async fn store_turn(
    db: &Db,
    owner: Owner,
    resource: &Resource,
    conversation_id: uuid::Uuid,
    user_message: &str,
    assistant_message: &str,
    tool_calls: &[String],
) -> sqlx::Result<()> {
    append_turn(db, owner, resource, conversation_id, user_message, assistant_message, tool_calls).await?;
    if let Resource::Presentation(presentation_id) = resource {
        crate::chat::mem0::chat_store_turn(*presentation_id, conversation_id, user_message, assistant_message).await;
    }
    Ok(())
}

/// `ChatConversationStore.retrieve_semantic_context`.
pub async fn retrieve_semantic_context(resource: &Resource, conversation_id: uuid::Uuid, query: &str) -> String {
    match resource {
        Resource::Presentation(id) => crate::chat::mem0::chat_retrieve_context(*id, conversation_id, query).await,
        Resource::Template(_) => String::new(),
    }
}

/// `replace_messages`: rewrite a thread (legacy migration).
pub async fn replace_messages(
    db: &Db,
    owner: Owner,
    resource: &Resource,
    conversation_id: uuid::Uuid,
    messages: &[(String, String)],
) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query(&format!(
        "DELETE FROM chat_history_messages WHERE {} AND conversation_id = ? AND {OWNER}",
        resource.clause()
    ))
    .bind(resource.bind_value())
    .bind(uuid_db(conversation_id))
    .bind(owner.db())
    .bind(owner.db())
    .execute(&mut *tx)
    .await?;
    let base = time::now();
    let mut position = 1;
    for (index, (role, content)) in messages.iter().enumerate() {
        if !matches!(role.as_str(), "user" | "assistant") || py_strip(content).is_empty() {
            continue;
        }
        let at = base + chrono::Duration::microseconds(i64::try_from(index).unwrap_or(0));
        insert(&mut tx, owner, resource, conversation_id, position, role, content, at, None).await?;
        position += 1;
    }
    tx.commit().await
}
