// PostgreSQL operations for memory storage.
//
// Ported from `alfred-memory/db.py`.
// Uses sqlx with PostgreSQL for persistent memory storage.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tracing::debug;

/// A stored conversation message.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ConversationMessage {
    pub id: i64,
    pub session_id: String,
    pub role: String,
    pub content: String,
    pub created_at: DateTime<Utc>,
}

/// A stored memory entry.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Memory {
    pub id: i64,
    pub text: String,
    pub metadata: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
}

/// Store a conversation message.
pub async fn store_conversation(
    pool: &PgPool,
    session_id: &str,
    role: &str,
    content: &str,
) -> Result<(), sqlx::Error> {
    debug!(session_id, role, "Storing conversation message");

    sqlx::query(
        "INSERT INTO conversations (session_id, role, content, created_at)
         VALUES ($1, $2, $3, NOW())"
    )
    .bind(session_id)
    .bind(role)
    .bind(content)
    .execute(pool)
    .await?;

    Ok(())
}

/// Get conversation history for a session.
pub async fn get_conversation_history(
    pool: &PgPool,
    session_id: &str,
    limit: i64,
) -> Result<Vec<ConversationMessage>, sqlx::Error> {
    let messages = sqlx::query_as::<_, ConversationMessage>(
        "SELECT id, session_id, role, content, created_at
         FROM conversations
         WHERE session_id = $1
         ORDER BY created_at DESC
         LIMIT $2"
    )
    .bind(session_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;

    // Return in chronological order
    let mut messages = messages;
    messages.reverse();
    Ok(messages)
}

/// Store a memory entry.
pub async fn store_memory(
    pool: &PgPool,
    text: &str,
    metadata: Option<&serde_json::Value>,
) -> Result<i64, sqlx::Error> {
    let row: (i64,) = sqlx::query_as(
        "INSERT INTO memories (text, metadata, created_at)
         VALUES ($1, $2, NOW())
         RETURNING id"
    )
    .bind(text)
    .bind(metadata)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

/// Search memories by text (simple LIKE search; semantic search uses vector store).
pub async fn search_memories(
    pool: &PgPool,
    query: &str,
    limit: i64,
) -> Result<Vec<Memory>, sqlx::Error> {
    let escaped = query.replace('%', "\\%").replace('_', "\\_");
    let pattern = format!("%{escaped}%");

    sqlx::query_as::<_, Memory>(
        "SELECT id, text, metadata, created_at
         FROM memories
         WHERE text ILIKE $1
         ORDER BY created_at DESC
         LIMIT $2"
    )
    .bind(&pattern)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Delete a memory by ID.
pub async fn delete_memory(pool: &PgPool, memory_id: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query("DELETE FROM memories WHERE id = $1")
        .bind(memory_id)
        .execute(pool)
        .await?;

    Ok(result.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_conversation_message_struct() {
        // Verify struct fields compile and are the correct types
        let _msg = ConversationMessage {
            id: 1,
            session_id: "sess-1".into(),
            role: "user".into(),
            content: "hello".into(),
            created_at: Utc::now(),
        };
    }

    #[test]
    fn test_memory_struct() {
        let _mem = Memory {
            id: 1,
            text: "remember this".into(),
            metadata: Some(serde_json::json!({"source": "test"})),
            created_at: Utc::now(),
        };
    }

    #[test]
    fn test_conversation_message_serialization() {
        let msg = ConversationMessage {
            id: 42,
            session_id: "sess-abc".into(),
            role: "user".into(),
            content: "What is the weather?".into(),
            created_at: Utc::now(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("sess-abc"));
        assert!(json.contains("What is the weather?"));
        assert!(json.contains("\"role\":\"user\""));
    }

    #[test]
    fn test_memory_struct_serialization() {
        let mem = Memory {
            id: 1,
            text: "remember this fact".into(),
            metadata: Some(serde_json::json!({"type": "web_search"})),
            created_at: Utc::now(),
        };
        let json = serde_json::to_string(&mem).unwrap();
        assert!(json.contains("remember this fact"));
        assert!(json.contains("web_search"));
    }

    #[test]
    fn test_memory_struct_metadata_none() {
        let mem = Memory {
            id: 1,
            text: "no metadata".into(),
            metadata: None,
            created_at: Utc::now(),
        };
        let json = serde_json::to_string(&mem).unwrap();
        assert!(json.contains("\"metadata\":null"));
    }

    #[test]
    fn test_search_pattern_escaping() {
        // Verify the search pattern escaping logic used in search_memories
        let query = "100% match_test";
        let escaped = query.replace('%', "\\%").replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        assert_eq!(pattern, "%100\\% match\\_test%");
    }
}

/// Initialize the memory schema (create tables if not exist).
pub async fn init_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS conversations (
            id BIGSERIAL PRIMARY KEY,
            session_id TEXT NOT NULL,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )"
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS memories (
            id BIGSERIAL PRIMARY KEY,
            text TEXT NOT NULL,
            metadata JSONB,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )"
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_conversations_session
         ON conversations (session_id, created_at)"
    )
    .execute(pool)
    .await?;

    // Migration: add needs_reindex column for ChromaDB reconciliation
    sqlx::query(
        "ALTER TABLE memories ADD COLUMN IF NOT EXISTS needs_reindex BOOLEAN NOT NULL DEFAULT FALSE"
    )
    .execute(pool)
    .await
    .ok(); // Ignore error if column already exists (non-PG compat)

    Ok(())
}

/// Mark a memory as needing ChromaDB re-indexing.
pub async fn mark_needs_reindex(pool: &PgPool, memory_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE memories SET needs_reindex = TRUE WHERE id = $1")
        .bind(memory_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Get memories that need ChromaDB re-indexing.
pub async fn get_needs_reindex(pool: &PgPool, limit: i64) -> Result<Vec<Memory>, sqlx::Error> {
    sqlx::query_as::<_, Memory>(
        "SELECT id, text, metadata, created_at
         FROM memories
         WHERE needs_reindex = TRUE
         LIMIT $1"
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Clear the needs_reindex flag after successful ChromaDB indexing.
pub async fn clear_needs_reindex(pool: &PgPool, memory_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE memories SET needs_reindex = FALSE WHERE id = $1")
        .bind(memory_id)
        .execute(pool)
        .await?;
    Ok(())
}
