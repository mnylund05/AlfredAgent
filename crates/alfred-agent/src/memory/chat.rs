// Chat memory management.
//
// Ported from `alfred-memory/memory_chat.py`.
// Manages conversation history, context retrieval, and memory storage.
// Called by server.rs when it receives a chat request over Zenoh.

use super::db;
use super::vectors::ChromaClient;

use alfred_common::ollama::{ChatMessage, OllamaClient};
use tracing::{debug, warn};

/// Process a chat message with memory context.
/// This is called by the server task when it receives a chat request.
pub async fn process_chat(
    pool: &sqlx::PgPool,
    chroma: &ChromaClient,
    ollama: &OllamaClient,
    session_id: &str,
    user_message: &str,
    max_context: usize,
    max_history: i64,
) -> Result<String, anyhow::Error> {
    // 1. Store the user message
    db::store_conversation(pool, session_id, "user", user_message).await?;

    // 2. Retrieve conversation history
    let history = db::get_conversation_history(pool, session_id, max_history).await?;

    // 3. Retrieve relevant memories from ChromaDB (semantic search)
    let memory_context = match chroma.query_by_text(user_message, max_context).await {
        Ok(results) if !results.is_empty() => {
            debug!(count = results.len(), "Retrieved memory context from ChromaDB");
            let context = results
                .iter()
                .map(|r| r.document.as_str())
                .collect::<Vec<_>>()
                .join("\n- ");
            Some(context)
        }
        Ok(_) => {
            debug!("No relevant memories found in ChromaDB");
            None
        }
        Err(e) => {
            warn!(error = %e, "ChromaDB context retrieval failed, proceeding without memory context");
            None
        }
    };

    // 4. Build messages for Ollama
    let mut messages = Vec::new();

    // System prompt with memory context
    let system_prompt = match &memory_context {
        Some(context) => format!(
            "You are Alfred, a helpful home AI assistant. \
             Use the conversation history and any relevant memories to provide helpful responses.\n\n\
             Relevant memories:\n- {context}"
        ),
        None => "You are Alfred, a helpful home AI assistant. \
                 Use the conversation history and any relevant memories to provide helpful responses."
            .to_string(),
    };

    messages.push(ChatMessage {
        role: "system".to_string(),
        content: system_prompt,
    });

    // Add conversation history
    for msg in &history {
        messages.push(ChatMessage {
            role: msg.role.clone(),
            content: msg.content.clone(),
        });
    }

    // 5. Get response from Ollama
    let response = ollama.chat(&messages, None).await?;
    let assistant_content = response.message.content;

    // 6. Store the assistant response
    db::store_conversation(pool, session_id, "assistant", &assistant_content).await?;

    Ok(assistant_content)
}
