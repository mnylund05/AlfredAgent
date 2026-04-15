//! Group 3: Memory service integration tests.
//!
//! Tests PostgreSQL CRUD operations (requires `TEST_POSTGRES_URL` env var),
//! ChromaDB vector search (mocked HTTP via wiremock), and chat with memory
//! context (PostgreSQL + wiremock for Ollama + ChromaDB).
//!
//! Run: `cargo test -p alfred-agent --features db --test memory_integration`
//!
//! PostgreSQL tests require:
//!   TEST_POSTGRES_URL=postgres://alfred:alfred@localhost:5432/alfred_test

#![cfg(feature = "db")]

use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Get a PostgreSQL connection pool for testing.
/// Returns `None` if `TEST_POSTGRES_URL` is not set (tests will be skipped).
async fn test_pg_pool() -> Option<sqlx::PgPool> {
    let url = std::env::var("TEST_POSTGRES_URL").ok()?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .ok()?;
    alfred_agent::memory::db::init_schema(&pool).await.ok()?;
    Some(pool)
}

/// Create a wiremock server mocking the ChromaDB heartbeat endpoint.
async fn mock_chromadb() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/heartbeat"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"nanosecond heartbeat": 123})),
        )
        .mount(&server)
        .await;
    server
}

/// Create a wiremock server mocking Ollama `/api/chat`.
async fn mock_ollama(response_text: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "model": "test-model",
                "message": {"role": "assistant", "content": response_text},
                "done": true
            })),
        )
        .mount(&server)
        .await;
    server
}

/// Generate a unique session ID per test.
fn unique_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

// ===========================================================================
// PostgreSQL tests (require TEST_POSTGRES_URL)
// ===========================================================================

#[tokio::test]
async fn test_init_schema_creates_tables() {
    let pool = match test_pg_pool().await {
        Some(p) => p,
        None => {
            eprintln!("SKIP: TEST_POSTGRES_URL not set");
            return;
        }
    };

    // init_schema is idempotent — call twice and verify no error
    alfred_agent::memory::db::init_schema(&pool).await.unwrap();
    alfred_agent::memory::db::init_schema(&pool).await.unwrap();

    // Verify conversations table exists by running a query
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM conversations")
        .fetch_one(&pool)
        .await
        .expect("conversations table should exist");
    assert!(count.0 >= 0);

    // Verify memories table exists
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM memories")
        .fetch_one(&pool)
        .await
        .expect("memories table should exist");
    assert!(count.0 >= 0);
}

#[tokio::test]
async fn test_store_and_retrieve_conversation() {
    let pool = match test_pg_pool().await {
        Some(p) => p,
        None => {
            eprintln!("SKIP: TEST_POSTGRES_URL not set");
            return;
        }
    };

    let session_id = unique_id();

    // Store two messages
    alfred_agent::memory::db::store_conversation(&pool, &session_id, "user", "Hello Alfred")
        .await
        .unwrap();
    alfred_agent::memory::db::store_conversation(&pool, &session_id, "assistant", "Hi there!")
        .await
        .unwrap();

    // Retrieve
    let history = alfred_agent::memory::db::get_conversation_history(&pool, &session_id, 10)
        .await
        .unwrap();
    assert_eq!(history.len(), 2);
    // Chronological order
    assert_eq!(history[0].role, "user");
    assert_eq!(history[0].content, "Hello Alfred");
    assert_eq!(history[1].role, "assistant");
    assert_eq!(history[1].content, "Hi there!");
}

#[tokio::test]
async fn test_conversation_history_limit() {
    let pool = match test_pg_pool().await {
        Some(p) => p,
        None => {
            eprintln!("SKIP: TEST_POSTGRES_URL not set");
            return;
        }
    };

    let session_id = unique_id();

    // Store 5 messages
    for i in 0..5 {
        alfred_agent::memory::db::store_conversation(
            &pool,
            &session_id,
            "user",
            &format!("message {i}"),
        )
        .await
        .unwrap();
    }

    // Limit to 2 most recent
    let history = alfred_agent::memory::db::get_conversation_history(&pool, &session_id, 2)
        .await
        .unwrap();
    assert_eq!(history.len(), 2);
    // Should be the last two messages in chronological order
    assert_eq!(history[0].content, "message 3");
    assert_eq!(history[1].content, "message 4");
}

#[tokio::test]
async fn test_store_and_search_memory() {
    let pool = match test_pg_pool().await {
        Some(p) => p,
        None => {
            eprintln!("SKIP: TEST_POSTGRES_URL not set");
            return;
        }
    };

    let unique_marker = unique_id();
    let text = format!("The user likes Rust programming {unique_marker}");

    alfred_agent::memory::db::store_memory(&pool, &text, None)
        .await
        .unwrap();

    // Search by the unique marker
    let results = alfred_agent::memory::db::search_memories(&pool, &unique_marker, 10)
        .await
        .unwrap();
    assert!(!results.is_empty(), "Should find the stored memory");
    assert!(results[0].text.contains(&unique_marker));
}

#[tokio::test]
async fn test_search_memories_no_match() {
    let pool = match test_pg_pool().await {
        Some(p) => p,
        None => {
            eprintln!("SKIP: TEST_POSTGRES_URL not set");
            return;
        }
    };

    let results = alfred_agent::memory::db::search_memories(
        &pool,
        &format!("NONEXISTENT_{}", unique_id()),
        10,
    )
    .await
    .unwrap();
    assert!(results.is_empty());
}

#[tokio::test]
async fn test_delete_memory() {
    let pool = match test_pg_pool().await {
        Some(p) => p,
        None => {
            eprintln!("SKIP: TEST_POSTGRES_URL not set");
            return;
        }
    };

    let id = alfred_agent::memory::db::store_memory(&pool, "temporary memory", None)
        .await
        .unwrap();

    // First delete succeeds
    let deleted = alfred_agent::memory::db::delete_memory(&pool, id).await.unwrap();
    assert!(deleted, "First delete should return true");

    // Second delete returns false (already gone)
    let deleted_again = alfred_agent::memory::db::delete_memory(&pool, id).await.unwrap();
    assert!(!deleted_again, "Second delete should return false");
}

#[tokio::test]
async fn test_store_memory_with_metadata() {
    let pool = match test_pg_pool().await {
        Some(p) => p,
        None => {
            eprintln!("SKIP: TEST_POSTGRES_URL not set");
            return;
        }
    };

    let unique_marker = unique_id();
    let metadata = serde_json::json!({
        "source": "integration_test",
        "marker": unique_marker,
    });

    let id = alfred_agent::memory::db::store_memory(&pool, &format!("metadata test {unique_marker}"), Some(&metadata))
        .await
        .unwrap();
    assert!(id > 0);

    // Search and verify metadata round-trips
    let results = alfred_agent::memory::db::search_memories(&pool, &unique_marker, 10)
        .await
        .unwrap();
    assert!(!results.is_empty());
    let mem = &results[0];
    let meta = mem.metadata.as_ref().expect("metadata should be present");
    assert_eq!(meta["source"], "integration_test");
    assert_eq!(meta["marker"], unique_marker);
}

#[tokio::test]
async fn test_mark_and_clear_needs_reindex() {
    let pool = match test_pg_pool().await {
        Some(p) => p,
        None => {
            eprintln!("SKIP: TEST_POSTGRES_URL not set");
            return;
        }
    };

    let id = alfred_agent::memory::db::store_memory(&pool, "reindex test memory", None)
        .await
        .unwrap();

    // Initially not flagged for reindex
    let needs = alfred_agent::memory::db::get_needs_reindex(&pool, 100).await.unwrap();
    assert!(
        !needs.iter().any(|m| m.id == id),
        "New memory should not need reindex"
    );

    // Mark for reindex
    alfred_agent::memory::db::mark_needs_reindex(&pool, id).await.unwrap();
    let needs = alfred_agent::memory::db::get_needs_reindex(&pool, 100).await.unwrap();
    assert!(
        needs.iter().any(|m| m.id == id),
        "Memory should now need reindex"
    );

    // Clear reindex flag
    alfred_agent::memory::db::clear_needs_reindex(&pool, id).await.unwrap();
    let needs = alfred_agent::memory::db::get_needs_reindex(&pool, 100).await.unwrap();
    assert!(
        !needs.iter().any(|m| m.id == id),
        "Memory should no longer need reindex"
    );

    // Cleanup
    alfred_agent::memory::db::delete_memory(&pool, id).await.unwrap();
}

// ===========================================================================
// ChromaDB mock tests (wiremock, no real ChromaDB needed)
// ===========================================================================

#[tokio::test]
async fn test_chromadb_is_available_mock() {
    let server = mock_chromadb().await;
    let client = alfred_agent::memory::vectors::ChromaClient::new(&server.uri(), "test_memories");
    assert!(client.is_available().await);
}

#[tokio::test]
async fn test_chromadb_add_documents_mock() {
    let server = MockServer::start().await;

    // Mount add endpoint
    Mock::given(method("POST"))
        .and(path("/api/v1/collections/test_memories/add"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!(true)))
        .expect(1)
        .mount(&server)
        .await;

    let client = alfred_agent::memory::vectors::ChromaClient::new(&server.uri(), "test_memories");
    client
        .add_documents(
            vec!["doc-1".into(), "doc-2".into()],
            vec!["first document".into(), "second document".into()],
            None,
            Some(vec![
                serde_json::json!({"source": "test"}),
                serde_json::json!({"source": "test"}),
            ]),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn test_chromadb_query_by_text_mock() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/api/v1/collections/test_memories/query"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ids": [["doc-1", "doc-2"]],
                "documents": [["Rust is great", "Tokio is async"]],
                "distances": [[0.1, 0.3]],
                "metadatas": [[{"source": "a"}, {"source": "b"}]]
            })),
        )
        .expect(1)
        .mount(&server)
        .await;

    let client = alfred_agent::memory::vectors::ChromaClient::new(&server.uri(), "test_memories");
    let results = client.query_by_text("Rust programming", 5).await.unwrap();

    assert_eq!(results.len(), 2);
    assert_eq!(results[0].id, "doc-1");
    assert_eq!(results[0].document, "Rust is great");
    assert!((results[0].distance - 0.1).abs() < f64::EPSILON);
    assert_eq!(results[1].id, "doc-2");
    assert_eq!(results[1].document, "Tokio is async");
}

#[tokio::test]
async fn test_chromadb_delete_mock() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/api/v1/collections/test_memories/delete"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!(true)))
        .expect(1)
        .mount(&server)
        .await;

    let client = alfred_agent::memory::vectors::ChromaClient::new(&server.uri(), "test_memories");
    client
        .delete(vec!["doc-1".into(), "doc-2".into()])
        .await
        .unwrap();
}

// ===========================================================================
// Chat with memory context (PostgreSQL + wiremock Ollama + wiremock ChromaDB)
// ===========================================================================

#[tokio::test]
async fn test_process_chat_stores_messages_and_returns_response() {
    let pool = match test_pg_pool().await {
        Some(p) => p,
        None => {
            eprintln!("SKIP: TEST_POSTGRES_URL not set");
            return;
        }
    };

    let ollama_server = mock_ollama("I can help with that!").await;
    let chromadb_server = MockServer::start().await;

    // ChromaDB query returns empty (no relevant memories)
    Mock::given(method("POST"))
        .and(path("/api/v1/collections/memories/query"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ids": [[]],
            "documents": [[]],
            "distances": [[]],
            "metadatas": [[]]
        })))
        .mount(&chromadb_server)
        .await;

    let chroma = alfred_agent::memory::vectors::ChromaClient::new(
        &chromadb_server.uri(),
        "memories",
    );

    let ollama_config = alfred_common::config::OllamaConfig {
        host: ollama_server.uri(),
        model: "test-model".into(),
        timeout_seconds: 30,
    };
    let ollama = alfred_common::ollama::OllamaClient::new(&ollama_config).unwrap();

    let session_id = unique_id();
    let response = alfred_agent::memory::chat::process_chat(
        &pool,
        &chroma,
        &ollama,
        &session_id,
        "What can you help with?",
        3,
        10,
    )
    .await
    .unwrap();

    assert_eq!(response, "I can help with that!");

    // Verify both user and assistant messages were stored
    let history = alfred_agent::memory::db::get_conversation_history(&pool, &session_id, 10)
        .await
        .unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].role, "user");
    assert_eq!(history[0].content, "What can you help with?");
    assert_eq!(history[1].role, "assistant");
    assert_eq!(history[1].content, "I can help with that!");
}

#[tokio::test]
async fn test_process_chat_includes_history_in_ollama_request() {
    let pool = match test_pg_pool().await {
        Some(p) => p,
        None => {
            eprintln!("SKIP: TEST_POSTGRES_URL not set");
            return;
        }
    };

    let ollama_server = MockServer::start().await;
    let chromadb_server = MockServer::start().await;

    // Ollama mock: always returns the same response
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "model": "test-model",
                "message": {"role": "assistant", "content": "Response from Alfred"},
                "done": true
            })),
        )
        .mount(&ollama_server)
        .await;

    // ChromaDB: no relevant memories
    Mock::given(method("POST"))
        .and(path("/api/v1/collections/memories/query"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ids": [[]],
            "documents": [[]],
            "distances": [[]],
            "metadatas": [[]]
        })))
        .mount(&chromadb_server)
        .await;

    let chroma = alfred_agent::memory::vectors::ChromaClient::new(
        &chromadb_server.uri(),
        "memories",
    );

    let ollama_config = alfred_common::config::OllamaConfig {
        host: ollama_server.uri(),
        model: "test-model".into(),
        timeout_seconds: 30,
    };
    let ollama = alfred_common::ollama::OllamaClient::new(&ollama_config).unwrap();

    let session_id = unique_id();

    // First chat message
    alfred_agent::memory::chat::process_chat(
        &pool,
        &chroma,
        &ollama,
        &session_id,
        "Hello Alfred!",
        3,
        10,
    )
    .await
    .unwrap();

    // Second chat message — should include history from first
    alfred_agent::memory::chat::process_chat(
        &pool,
        &chroma,
        &ollama,
        &session_id,
        "What did I just say?",
        3,
        10,
    )
    .await
    .unwrap();

    // Inspect the requests received by the Ollama mock
    let requests = ollama_server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2, "Ollama should have received 2 requests");

    // The second request should contain conversation history
    let second_body: serde_json::Value =
        serde_json::from_slice(&requests[1].body).unwrap();
    let messages = second_body["messages"].as_array().unwrap();

    // Should have: system + user("Hello Alfred!") + assistant("Response from Alfred") + user("What did I just say?")
    assert!(
        messages.len() >= 4,
        "Second request should have at least 4 messages (system + history + new), got {}",
        messages.len()
    );

    // Verify the history messages are present
    let message_contents: Vec<&str> = messages
        .iter()
        .map(|m| m["content"].as_str().unwrap_or(""))
        .collect();
    assert!(
        message_contents.iter().any(|c| c.contains("Hello Alfred!")),
        "History should include first user message"
    );
    assert!(
        message_contents.iter().any(|c| c.contains("Response from Alfred")),
        "History should include first assistant response"
    );
    assert!(
        message_contents.iter().any(|c| c.contains("What did I just say?")),
        "Should include current user message"
    );
}
