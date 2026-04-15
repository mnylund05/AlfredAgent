/// WebSocket API route for real-time deployment updates.
///
/// Bridges the `ConnectionManager` broadcast channels to WebSocket clients.
/// Clients can subscribe to named channels (e.g., "deployments") and
/// deployment-specific updates by sending JSON subscription messages.
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use tracing::{debug, error, info, warn};

use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/", get(ws_upgrade))
}

async fn ws_upgrade(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws(socket, state))
}

async fn handle_ws(mut socket: WebSocket, state: AppState) {
    info!("WebSocket client connected");

    // Subscribe to the "deployments" channel by default
    let mut rx = state.ws.subscribe("deployments").await;

    // Send welcome message
    let welcome = serde_json::json!({
        "type": "connected",
        "message": "Alfred Workstation WebSocket",
    });
    if let Err(e) = socket.send(Message::Text(welcome.to_string().into())).await {
        error!(error = %e, "Failed to send welcome");
        return;
    }

    loop {
        tokio::select! {
            // Forward broadcast messages to the WebSocket client
            msg = rx.recv() => {
                match msg {
                    Ok(text) => {
                        if let Err(e) = socket.send(Message::Text(text.into())).await {
                            debug!(error = %e, "WebSocket send failed, closing");
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        warn!(skipped = n, "WebSocket client lagged, skipping messages");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        break;
                    }
                }
            }
            // Handle incoming messages from the client
            msg = socket.recv() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None => {
                        info!("WebSocket client disconnected");
                        break;
                    }
                    Some(Ok(Message::Text(text))) => {
                        // Client can send subscription requests as JSON
                        const ALLOWED_CHANNELS: &[&str] = &["deployments", "progress", "logs", "tests"];
                        if let Ok(req) = serde_json::from_str::<serde_json::Value>(&text) {
                            if let Some(channel) = req.get("subscribe").and_then(|v| v.as_str()) {
                                if ALLOWED_CHANNELS.contains(&channel) || channel.starts_with("deployment:") {
                                    debug!(channel, "Client subscribing to channel");
                                    rx = state.ws.subscribe(channel).await;
                                } else {
                                    warn!(channel, "Client attempted to subscribe to unknown channel");
                                }
                            }
                        }
                    }
                    Some(Err(e)) => {
                        debug!(error = %e, "WebSocket error");
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ws_routes_compile() {
        let _router: Router<AppState> = routes();
    }

    #[test]
    fn test_welcome_message_structure() {
        let welcome = serde_json::json!({
            "type": "connected",
            "message": "Alfred Workstation WebSocket",
        });
        assert_eq!(welcome["type"], "connected");
        assert!(welcome["message"].is_string());
    }

    #[test]
    fn test_subscribe_request_parsing() {
        let req: serde_json::Value =
            serde_json::from_str(r#"{"subscribe": "deployments"}"#).unwrap();
        assert_eq!(
            req.get("subscribe").and_then(|v| v.as_str()),
            Some("deployments")
        );
    }

    #[test]
    fn test_invalid_subscribe_request_ignored() {
        let req: serde_json::Value =
            serde_json::from_str(r#"{"ping": true}"#).unwrap();
        assert!(req.get("subscribe").is_none());
    }
}
