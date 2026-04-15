/// AI assistant: Ollama-powered chat for deployment help.
///
/// Ported from `alfred-deploy-manager/backend/app/core/assistant.py`.
use alfred_common::ollama::{ChatMessage, OllamaClient};

const SYSTEM_PROMPT: &str = r#"You are Alfred's deployment assistant. You help with:
- Deployment planning and execution
- Troubleshooting failed deployments
- Cluster health monitoring
- Docker Swarm management
- Node configuration

Keep answers concise and focused on the Alfred cluster architecture.
The cluster has 8 nodes: alfred-mgmt, alfred-jetson, alfred-speech, alfred-db,
alfred-gateway, alfred-ai-functions, alfred-kitchen, and alfred-bedroom."#;

/// Chat with the AI assistant.
pub async fn chat(
    client: &OllamaClient,
    user_message: &str,
    history: &[ChatMessage],
) -> Result<String, alfred_common::error::AlfredError> {
    let mut messages = vec![ChatMessage {
        role: "system".into(),
        content: SYSTEM_PROMPT.into(),
    }];

    messages.extend_from_slice(history);
    messages.push(ChatMessage {
        role: "user".into(),
        content: user_message.into(),
    });

    let response = client.chat(&messages, None).await?;
    Ok(response.message.content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_system_prompt_non_empty() {
        assert!(!SYSTEM_PROMPT.is_empty());
        assert!(SYSTEM_PROMPT.contains("Alfred"));
        assert!(SYSTEM_PROMPT.contains("deployment"));
    }

    #[test]
    fn test_system_prompt_mentions_cluster_nodes() {
        assert!(SYSTEM_PROMPT.contains("alfred-mgmt"));
        assert!(SYSTEM_PROMPT.contains("alfred-jetson"));
        assert!(SYSTEM_PROMPT.contains("alfred-speech"));
        assert!(SYSTEM_PROMPT.contains("8 nodes"));
    }
}
