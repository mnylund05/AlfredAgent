/// Ollama LLM API client with streaming support.
///
/// Ported from `alfred-common/alfred_common/ollama_client.py`.
/// Uses `reqwest` for HTTP and returns `Stream` for streaming responses.
use std::time::Duration;

use futures::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio_stream::Stream;
use tracing::{debug, error, info};

/// A chat message in the Ollama format.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

/// Response from a non-streaming chat request.
#[derive(Debug, Clone, Deserialize)]
pub struct ChatResponse {
    pub model: String,
    pub message: ChatMessage,
    pub done: bool,
    pub total_duration: Option<u64>,
    pub eval_count: Option<u64>,
}

/// A single chunk from a streaming chat response.
#[derive(Debug, Clone, Deserialize)]
pub struct ChatStreamChunk {
    pub model: String,
    pub message: Option<ChatMessage>,
    pub done: bool,
}

/// Model information from Ollama.
#[derive(Debug, Clone, Deserialize)]
pub struct ModelInfo {
    pub name: String,
    pub size: Option<u64>,
    pub digest: Option<String>,
    pub modified_at: Option<String>,
}

/// Response from the /api/tags endpoint.
#[derive(Debug, Clone, Deserialize)]
pub struct ModelsResponse {
    pub models: Vec<ModelInfo>,
}

/// Ollama API client.
#[derive(Clone)]
pub struct OllamaClient {
    client: Client,
    base_url: String,
    default_model: String,
}

impl OllamaClient {
    pub fn new(config: &crate::config::OllamaConfig) -> crate::error::Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(config.timeout_seconds))
            .build()
            .map_err(|e| crate::error::AlfredError::Ollama {
                message: format!("Failed to create HTTP client: {e}"),
            })?;

        Ok(Self {
            client,
            base_url: config.host.trim_end_matches('/').to_string(),
            default_model: config.model.clone(),
        })
    }

    /// Read an error response body and build an `AlfredError::Ollama`.
    async fn read_error_response(&self, resp: reqwest::Response, context: &str) -> crate::error::AlfredError {
        let status = resp.status();
        let text = match resp.text().await {
            Ok(t) => t,
            Err(e) => {
                error!("Failed to read Ollama error response body: {e}");
                format!("<failed to read body: {e}>")
            }
        };
        crate::error::AlfredError::Ollama {
            message: format!("{context}: HTTP {status}: {text}"),
        }
    }

    /// Check if the Ollama server is reachable.
    pub async fn is_available(&self) -> bool {
        self.client
            .get(&self.base_url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false)
    }

    /// List available models.
    pub async fn list_models(&self) -> crate::error::Result<Vec<ModelInfo>> {
        let url = format!("{}/api/tags", self.base_url);
        let resp: ModelsResponse = self
            .client
            .get(&url)
            .send()
            .await?
            .json()
            .await
            .map_err(|e| crate::error::AlfredError::Ollama {
                message: format!("Failed to parse models response: {e}"),
            })?;
        Ok(resp.models)
    }

    /// Send a chat request (non-streaming).
    pub async fn chat(
        &self,
        messages: &[ChatMessage],
        model: Option<&str>,
    ) -> crate::error::Result<ChatResponse> {
        let model = model.unwrap_or(&self.default_model);
        let url = format!("{}/api/chat", self.base_url);

        debug!(model, message_count = messages.len(), "Ollama chat request");

        let body = serde_json::json!({
            "model": model,
            "messages": messages,
            "stream": false,
        });

        let resp = self
            .client
            .post(&url)
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            if status.as_u16() == 404 {
                return Err(crate::error::AlfredError::OllamaModelNotFound {
                    model: model.to_string(),
                });
            }
            return Err(self.read_error_response(resp, "Chat request failed").await);
        }

        let chat_resp: ChatResponse =
            resp.json().await.map_err(|e| crate::error::AlfredError::Ollama {
                message: format!("Failed to parse chat response: {e}"),
            })?;

        Ok(chat_resp)
    }

    /// Send a streaming chat request.
    ///
    /// Returns a stream that yields each content token as it arrives.
    pub async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        model: Option<&str>,
    ) -> crate::error::Result<impl Stream<Item = crate::error::Result<String>>> {
        let model = model.unwrap_or(&self.default_model);
        let url = format!("{}/api/chat", self.base_url);

        debug!(model, "Ollama streaming chat request");

        let body = serde_json::json!({
            "model": model,
            "messages": messages,
            "stream": true,
        });

        let resp = self
            .client
            .post(&url)
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            return Err(self.read_error_response(resp, "Streaming chat request failed").await);
        }

        let stream = resp.bytes_stream();

        // Parse NDJSON: each line is a JSON object with a `message.content` field
        Ok(stream.filter_map(|chunk_result| async move {
            match chunk_result {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes);
                    // Each chunk may contain multiple NDJSON lines
                    let mut tokens = Vec::new();
                    for line in text.lines() {
                        let line = line.trim();
                        if line.is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<ChatStreamChunk>(line) {
                            Ok(chunk) => {
                                if chunk.done {
                                    break;
                                }
                                if let Some(msg) = chunk.message {
                                    if !msg.content.is_empty() {
                                        tokens.push(msg.content);
                                    }
                                }
                            }
                            Err(e) => {
                                error!(error = %e, line, "Failed to parse Ollama stream chunk");
                                return Some(Err(crate::error::AlfredError::OllamaStream {
                                    message: format!("Malformed stream chunk: {e}"),
                                }));
                            }
                        }
                    }
                    if tokens.is_empty() {
                        None
                    } else {
                        Some(Ok(tokens.join("")))
                    }
                }
                Err(e) => Some(Err(crate::error::AlfredError::OllamaStream {
                    message: e.to_string(),
                })),
            }
        }))
    }

    /// Generate a completion (non-chat, single prompt).
    pub async fn generate(
        &self,
        prompt: &str,
        model: Option<&str>,
    ) -> crate::error::Result<String> {
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: prompt.to_string(),
        }];
        let resp = self.chat(&messages, model).await?;
        Ok(resp.message.content)
    }

    /// Pull a model from the Ollama registry.
    pub async fn pull_model(&self, model: &str) -> crate::error::Result<()> {
        let url = format!("{}/api/pull", self.base_url);
        info!(model, "Pulling Ollama model");

        let body = serde_json::json!({ "name": model });
        let resp = self.client.post(&url).json(&body).send().await?;

        if !resp.status().is_success() {
            return Err(self.read_error_response(resp, &format!("Failed to pull model {model}")).await);
        }

        info!(model, "Model pull complete");
        Ok(())
    }

    /// Get the default model name.
    pub fn default_model(&self) -> &str {
        &self.default_model
    }

    /// Get the base URL.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::OllamaConfig;

    #[test]
    fn test_new_client() {
        let config = OllamaConfig {
            host: "http://localhost:11434".into(),
            model: "llama3.2:3b".into(),
            timeout_seconds: 60,
        };
        let client = OllamaClient::new(&config).unwrap();
        assert_eq!(client.default_model(), "llama3.2:3b");
        assert_eq!(client.base_url(), "http://localhost:11434");
    }

    #[test]
    fn test_base_url_trims_trailing_slash() {
        let config = OllamaConfig {
            host: "http://localhost:11434/".into(),
            model: "test".into(),
            timeout_seconds: 10,
        };
        let client = OllamaClient::new(&config).unwrap();
        assert_eq!(client.base_url(), "http://localhost:11434");
    }

    #[test]
    fn test_default_model() {
        let config = OllamaConfig::default();
        let client = OllamaClient::new(&config).unwrap();
        assert_eq!(client.default_model(), config.model);
    }

    #[test]
    fn test_chat_message_serialization() {
        let msg = ChatMessage {
            role: "user".into(),
            content: "hello".into(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let roundtrip: ChatMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip.role, "user");
        assert_eq!(roundtrip.content, "hello");
    }

    #[test]
    fn test_chat_response_deserialization() {
        let json = r#"{
            "model": "llama3.2:3b",
            "message": {"role": "assistant", "content": "Hello!"},
            "done": true,
            "total_duration": 1000000,
            "eval_count": 5
        }"#;
        let resp: ChatResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.model, "llama3.2:3b");
        assert!(resp.done);
        assert_eq!(resp.message.role, "assistant");
        assert_eq!(resp.message.content, "Hello!");
        assert_eq!(resp.eval_count, Some(5));
    }

    #[test]
    fn test_chat_stream_chunk_deserialization() {
        let json = r#"{"model": "llama3.2:3b", "message": {"role": "assistant", "content": "Hi"}, "done": false}"#;
        let chunk: ChatStreamChunk = serde_json::from_str(json).unwrap();
        assert!(!chunk.done);
        assert_eq!(chunk.message.unwrap().content, "Hi");
    }

    #[test]
    fn test_chat_stream_chunk_done() {
        let json = r#"{"model": "llama3.2:3b", "done": true}"#;
        let chunk: ChatStreamChunk = serde_json::from_str(json).unwrap();
        assert!(chunk.done);
        assert!(chunk.message.is_none());
    }

    #[test]
    fn test_models_response_deserialization() {
        let json = r#"{"models": [{"name": "llama3.2:3b", "size": 2000000000}]}"#;
        let resp: ModelsResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.models.len(), 1);
        assert_eq!(resp.models[0].name, "llama3.2:3b");
        assert_eq!(resp.models[0].size, Some(2000000000));
    }

    #[test]
    fn test_models_response_empty() {
        let json = r#"{"models": []}"#;
        let resp: ModelsResponse = serde_json::from_str(json).unwrap();
        assert!(resp.models.is_empty());
    }

    #[test]
    fn test_model_info_optional_fields() {
        let json = r#"{"name": "test-model"}"#;
        let info: ModelInfo = serde_json::from_str(json).unwrap();
        assert_eq!(info.name, "test-model");
        assert!(info.size.is_none());
        assert!(info.digest.is_none());
        assert!(info.modified_at.is_none());
    }

    #[test]
    fn test_client_custom_timeout() {
        let config = OllamaConfig {
            host: "http://localhost:11434".into(),
            model: "test".into(),
            timeout_seconds: 300,
        };
        let client = OllamaClient::new(&config).unwrap();
        assert_eq!(client.default_model(), "test");
    }

    #[test]
    fn test_base_url_no_trailing_slash() {
        let config = OllamaConfig {
            host: "http://host:11434".into(),
            model: "test".into(),
            timeout_seconds: 10,
        };
        let client = OllamaClient::new(&config).unwrap();
        assert!(!client.base_url().ends_with('/'));
    }

    fn make_client(url: &str) -> OllamaClient {
        let config = OllamaConfig {
            host: url.to_string(),
            model: "test-model".into(),
            timeout_seconds: 5,
        };
        OllamaClient::new(&config).unwrap()
    }

    #[tokio::test]
    async fn test_is_available_true() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string("Ollama is running"))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        assert!(client.is_available().await);
    }

    #[tokio::test]
    async fn test_is_available_false_connection_refused() {
        // Use a port that's not listening
        let client = make_client("http://127.0.0.1:19999");
        assert!(!client.is_available().await);
    }

    #[tokio::test]
    async fn test_list_models_success() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/api/tags"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "models": [
                    {"name": "llama3.2:3b", "size": 2000000000},
                    {"name": "mistral:7b", "size": 4000000000_u64}
                ]
            })))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let models = client.list_models().await.unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].name, "llama3.2:3b");
        assert_eq!(models[1].name, "mistral:7b");
    }

    #[tokio::test]
    async fn test_list_models_empty_list() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/api/tags"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "models": []
            })))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let models = client.list_models().await.unwrap();
        assert!(models.is_empty());
    }

    #[tokio::test]
    async fn test_chat_success() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/api/chat"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "model": "test-model",
                "message": {"role": "assistant", "content": "Hello there!"},
                "done": true,
                "total_duration": 500000,
                "eval_count": 3
            })))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let messages = vec![ChatMessage { role: "user".into(), content: "Hi".into() }];
        let resp = client.chat(&messages, None).await.unwrap();
        assert_eq!(resp.message.content, "Hello there!");
        assert!(resp.done);
        assert_eq!(resp.model, "test-model");
    }

    #[tokio::test]
    async fn test_chat_with_explicit_model() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/api/chat"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "model": "custom-model",
                "message": {"role": "assistant", "content": "response"},
                "done": true
            })))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let messages = vec![ChatMessage { role: "user".into(), content: "test".into() }];
        let resp = client.chat(&messages, Some("custom-model")).await.unwrap();
        assert_eq!(resp.model, "custom-model");
    }

    #[tokio::test]
    async fn test_chat_server_error() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/api/chat"))
            .respond_with(wiremock::ResponseTemplate::new(500).set_body_string("Internal Server Error"))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let messages = vec![ChatMessage { role: "user".into(), content: "Hi".into() }];
        let err = client.chat(&messages, None).await.unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("500"), "Expected 500 in error: {msg}");
    }

    #[tokio::test]
    async fn test_chat_model_not_found_404() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/api/chat"))
            .respond_with(wiremock::ResponseTemplate::new(404).set_body_string("model not found"))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let messages = vec![ChatMessage { role: "user".into(), content: "Hi".into() }];
        let err = client.chat(&messages, None).await.unwrap_err();
        assert!(matches!(err, crate::error::AlfredError::OllamaModelNotFound { .. }));
    }

    #[tokio::test]
    async fn test_chat_stream_success() {
        use futures::StreamExt;

        let server = wiremock::MockServer::start().await;
        let body = r#"{"model":"test","message":{"role":"assistant","content":"Hello"},"done":false}
{"model":"test","message":{"role":"assistant","content":" world"},"done":false}
{"model":"test","done":true}
"#;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/api/chat"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let messages = vec![ChatMessage { role: "user".into(), content: "Hi".into() }];
        let stream = client.chat_stream(&messages, None).await.unwrap();
        let tokens: Vec<String> = stream
            .filter_map(|r| async { r.ok() })
            .collect()
            .await;
        let full = tokens.join("");
        assert!(full.contains("Hello"), "Expected 'Hello' in stream output: {full}");
    }

    #[tokio::test]
    async fn test_chat_stream_server_error() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/api/chat"))
            .respond_with(wiremock::ResponseTemplate::new(500).set_body_string("error"))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let messages = vec![ChatMessage { role: "user".into(), content: "Hi".into() }];
        match client.chat_stream(&messages, None).await {
            Ok(_) => panic!("Expected error for 500 response"),
            Err(err) => {
                let msg = format!("{err}");
                assert!(msg.contains("500"), "Expected 500 in error: {msg}");
            }
        }
    }

    #[tokio::test]
    async fn test_generate_success() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/api/chat"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "model": "test-model",
                "message": {"role": "assistant", "content": "Generated response"},
                "done": true
            })))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let result = client.generate("Tell me a joke", None).await.unwrap();
        assert_eq!(result, "Generated response");
    }

    #[tokio::test]
    async fn test_pull_model_success() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/api/pull"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string("OK"))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        assert!(client.pull_model("llama3.2:3b").await.is_ok());
    }

    #[tokio::test]
    async fn test_pull_model_not_found() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/api/pull"))
            .respond_with(wiremock::ResponseTemplate::new(404).set_body_string("model not found"))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        assert!(client.pull_model("nonexistent-model").await.is_err());
    }

    #[tokio::test]
    async fn test_is_available_false_on_server_error() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/"))
            .respond_with(wiremock::ResponseTemplate::new(500))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        assert!(!client.is_available().await);
    }

    #[tokio::test]
    async fn test_chat_stream_malformed_chunk() {
        use futures::StreamExt;

        let server = wiremock::MockServer::start().await;
        let body = "not valid json\n";
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/api/chat"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let messages = vec![ChatMessage { role: "user".into(), content: "Hi".into() }];
        let stream = client.chat_stream(&messages, None).await.unwrap();
        let results: Vec<_> = stream.collect().await;
        // Should get an error for the malformed chunk
        assert!(!results.is_empty());
        assert!(results[0].is_err());
    }
}
