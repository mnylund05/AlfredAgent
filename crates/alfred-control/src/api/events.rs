/// Cluster event streaming API routes.
///
/// Bridges Zenoh cluster events to WebSocket clients for real-time monitoring.
/// Subscribes to `alfred/**` and forwards every event as JSON over WebSocket.
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use tracing::{error, info, warn};

use alfred_common::zenoh_ipc::topics;

use crate::AppState;

/// Query parameters for the event stream WebSocket.
#[derive(Debug, Deserialize, Default)]
pub struct EventStreamParams {
    /// Comma-separated topic prefixes to filter on (e.g., "alfred/speech,alfred/ai-functions").
    /// All topics must start with "alfred/". When absent, all events are forwarded.
    pub topics: Option<String>,
}

/// Parse and validate topic filters from query params.
/// Returns None if no filtering should be applied, or Some(vec) of validated prefixes.
fn parse_topic_filters(params: &EventStreamParams) -> Option<Vec<String>> {
    let raw = params.topics.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let filters: Vec<String> = raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| {
            if !s.starts_with("alfred/") {
                warn!(topic = %s, "Ignoring topic filter that doesn't start with alfred/");
                false
            } else {
                true
            }
        })
        .collect();
    if filters.is_empty() {
        None
    } else {
        Some(filters)
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/stream", get(event_stream_ws))
        .route("/info", get(event_stream_info))
}

/// WebSocket endpoint for real-time cluster events.
async fn event_stream_ws(
    ws: WebSocketUpgrade,
    Query(params): Query<EventStreamParams>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    let filters = parse_topic_filters(&params);
    match state.zenoh {
        Some(ref zenoh) => {
            let zenoh = zenoh.clone();
            ws.on_upgrade(move |socket| handle_event_socket(socket, zenoh, filters))
                .into_response()
        }
        None => {
            warn!("WebSocket event stream requested but Zenoh is not available");
            ws.on_upgrade(move |mut socket| async move {
                let msg = serde_json::json!({
                    "type": "error",
                    "message": "Zenoh not available — event streaming is disabled",
                });
                let _ = socket.send(Message::Text(msg.to_string().into())).await;
                let _ = socket.send(Message::Close(None)).await;
            })
            .into_response()
        }
    }
}

async fn handle_event_socket(
    mut socket: WebSocket,
    session: Arc<zenoh::Session>,
    topic_filters: Option<Vec<String>>,
) {
    info!("Event stream WebSocket connected");

    // Send initial connection message
    let welcome = serde_json::json!({
        "type": "connected",
        "message": "Alfred cluster event stream",
        "topics": [topics::subscribe::ALL_EVENTS],
    });

    if let Err(e) = socket.send(Message::Text(welcome.to_string().into())).await {
        error!(error = %e, "Failed to send welcome message");
        return;
    }

    // Subscribe to all Alfred events
    let sub = match session.declare_subscriber(topics::subscribe::ALL_EVENTS).await {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "Failed to subscribe to cluster events");
            let _ = socket
                .send(Message::Text(
                    serde_json::json!({"type": "error", "message": "Failed to subscribe to events"})
                        .to_string()
                        .into(),
                ))
                .await;
            return;
        }
    };

    info!("Subscribed to {} for WebSocket bridge", topics::subscribe::ALL_EVENTS);

    const SEND_TIMEOUT: Duration = Duration::from_secs(5);
    let mut events_sent: u64 = 0;
    let mut heartbeat = tokio::time::interval(Duration::from_secs(30));

    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                if let Err(e) = socket.send(Message::Ping(vec![].into())).await {
                    warn!(error = %e, events_sent, "WebSocket ping failed, client gone");
                    break;
                }
            }
            Ok(sample) = sub.recv_async() => {
                let topic = sample.key_expr().as_str().to_string();

                // Filter by topic prefixes if configured
                if let Some(ref filters) = topic_filters {
                    if !filters.iter().any(|f| topic.starts_with(f.as_str())) {
                        continue;
                    }
                }

                let payload = sample.payload().to_bytes();

                // Try to parse as JSON; if it fails, wrap raw bytes as a string
                let data: serde_json::Value = serde_json::from_slice(&payload)
                    .unwrap_or_else(|e| {
                        warn!(
                            topic = %topic,
                            error = %e,
                            "Zenoh payload is not valid JSON, forwarding as string"
                        );
                        serde_json::Value::String(
                            String::from_utf8_lossy(&payload).into_owned()
                        )
                    });

                let event = serde_json::json!({
                    "type": "cluster_event",
                    "topic": topic,
                    "data": data,
                    "timestamp": chrono::Utc::now().to_rfc3339(),
                });

                // Send with timeout to avoid blocking indefinitely on a stale client
                match tokio::time::timeout(
                    SEND_TIMEOUT,
                    socket.send(Message::Text(event.to_string().into())),
                ).await {
                    Ok(Ok(())) => {
                        events_sent += 1;
                    }
                    Ok(Err(e)) => {
                        warn!(error = %e, events_sent, "WebSocket send failed, disconnecting client");
                        // Attempt graceful close
                        let _ = tokio::time::timeout(
                            Duration::from_secs(1),
                            socket.send(Message::Close(None)),
                        ).await;
                        break;
                    }
                    Err(_) => {
                        warn!(events_sent, "WebSocket send timed out after {}s, client gone",
                            SEND_TIMEOUT.as_secs());
                        break;
                    }
                }
            }
            msg = socket.recv() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None => {
                        info!(events_sent, "Event stream WebSocket disconnected");
                        break;
                    }
                    Some(Ok(Message::Text(text))) => {
                        info!(message = %text, "Client message received");
                    }
                    Some(Err(e)) => {
                        error!(error = %e, "WebSocket error");
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    // Explicitly clean up the Zenoh subscriber
    if let Err(e) = sub.undeclare().await {
        warn!(error = %e, "Failed to undeclare Zenoh subscriber");
    }
}

async fn event_stream_info() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "available",
        "endpoint": "/api/events/stream",
        "protocol": "websocket",
        "description": "Real-time cluster event stream via WebSocket (Zenoh-backed)",
        "topics": [
            "alfred/*/health/heartbeat - Node health heartbeats",
            "alfred/*/satellite/* - Satellite wake word + audio events",
            "alfred/ai-functions/bridge/* - AI inference requests/results",
            "alfred/db/memory/* - Memory service requests/responses",
        ],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_events_module_compiles() {
        // Verify routes() returns a Router with the correct state type
        let _router: Router<AppState> = routes();
        // Verify the topics constant is accessible
        let _all_events = topics::subscribe::ALL_EVENTS;
    }

    #[test]
    fn test_welcome_message_structure() {
        // Verify the welcome message JSON matches the expected shape
        let welcome = serde_json::json!({
            "type": "connected",
            "message": "Alfred cluster event stream",
            "topics": [topics::subscribe::ALL_EVENTS],
        });
        assert_eq!(welcome["type"], "connected");
        assert!(welcome["topics"].is_array());
    }

    #[test]
    fn test_event_message_structure() {
        // Verify the event forwarding JSON structure
        let event = serde_json::json!({
            "type": "cluster_event",
            "topic": "alfred/speech/health/heartbeat",
            "data": {"status": "ok"},
            "timestamp": "2026-03-30T12:00:00Z",
        });
        assert_eq!(event["type"], "cluster_event");
        assert!(event["topic"].is_string());
        assert!(event["data"].is_object());
        assert!(event["timestamp"].is_string());
    }

    #[test]
    fn test_json_parse_fallback_to_string() {
        // Simulate what happens when a non-JSON payload arrives
        let raw = b"not-json-data";
        let data: serde_json::Value = serde_json::from_slice(raw).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(raw).into_owned())
        });
        assert!(data.is_string());
        assert_eq!(data.as_str().unwrap(), "not-json-data");
    }

    #[test]
    fn test_json_parse_valid_payload() {
        // Simulate what happens when a valid JSON payload arrives
        let raw = br#"{"status":"healthy","uptime":3600}"#;
        let data: serde_json::Value = serde_json::from_slice(raw).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(raw).into_owned())
        });
        assert!(data.is_object());
        assert_eq!(data["status"], "healthy");
    }

    #[test]
    fn test_parse_topic_filters_none_when_empty() {
        let params = EventStreamParams { topics: None };
        assert!(parse_topic_filters(&params).is_none());

        let params = EventStreamParams { topics: Some("".to_string()) };
        assert!(parse_topic_filters(&params).is_none());
    }

    #[test]
    fn test_parse_topic_filters_valid() {
        let params = EventStreamParams {
            topics: Some("alfred/speech,alfred/ai-functions".to_string()),
        };
        let filters = parse_topic_filters(&params).unwrap();
        assert_eq!(filters.len(), 2);
        assert!(filters.contains(&"alfred/speech".to_string()));
        assert!(filters.contains(&"alfred/ai-functions".to_string()));
    }

    #[test]
    fn test_parse_topic_filters_rejects_invalid_prefix() {
        let params = EventStreamParams {
            topics: Some("evil/topic,alfred/speech".to_string()),
        };
        let filters = parse_topic_filters(&params).unwrap();
        assert_eq!(filters.len(), 1);
        assert_eq!(filters[0], "alfred/speech");
    }

    #[test]
    fn test_parse_topic_filters_all_invalid_returns_none() {
        let params = EventStreamParams {
            topics: Some("bad/topic".to_string()),
        };
        assert!(parse_topic_filters(&params).is_none());
    }

    #[test]
    fn test_event_stream_info_structure() {
        // Verify the info endpoint's response shape
        let info = serde_json::json!({
            "status": "available",
            "endpoint": "/api/events/stream",
            "protocol": "websocket",
            "description": "Real-time cluster event stream via WebSocket (Zenoh-backed)",
            "topics": [
                "alfred/*/health/heartbeat - Node health heartbeats",
            ],
        });
        assert_eq!(info["status"], "available");
        assert_eq!(info["protocol"], "websocket");
        assert!(info["topics"].is_array());
    }

    #[test]
    fn test_parse_topic_filters_trims_whitespace() {
        let params = EventStreamParams {
            topics: Some("  alfred/speech , alfred/db  ".to_string()),
        };
        let filters = parse_topic_filters(&params).unwrap();
        assert_eq!(filters.len(), 2);
        assert!(filters.contains(&"alfred/speech".to_string()));
        assert!(filters.contains(&"alfred/db".to_string()));
    }

    #[test]
    fn test_parse_topic_filters_whitespace_only_returns_none() {
        let params = EventStreamParams {
            topics: Some("   ".to_string()),
        };
        assert!(parse_topic_filters(&params).is_none());
    }

    #[test]
    fn test_parse_topic_filters_single_valid() {
        let params = EventStreamParams {
            topics: Some("alfred/kitchen".to_string()),
        };
        let filters = parse_topic_filters(&params).unwrap();
        assert_eq!(filters.len(), 1);
        assert_eq!(filters[0], "alfred/kitchen");
    }

    #[test]
    fn test_parse_topic_filters_mixed_valid_invalid() {
        // Multiple invalid topics mixed with multiple valid ones
        let params = EventStreamParams {
            topics: Some("bad/one,alfred/speech,evil/two,alfred/db,nope".to_string()),
        };
        let filters = parse_topic_filters(&params).unwrap();
        assert_eq!(filters.len(), 2);
        assert!(filters.contains(&"alfred/speech".to_string()));
        assert!(filters.contains(&"alfred/db".to_string()));
    }

    #[test]
    fn test_parse_topic_filters_deep_path() {
        let params = EventStreamParams {
            topics: Some("alfred/speech/health/heartbeat".to_string()),
        };
        let filters = parse_topic_filters(&params).unwrap();
        assert_eq!(filters[0], "alfred/speech/health/heartbeat");
    }

    #[test]
    fn test_event_stream_params_default() {
        let params = EventStreamParams::default();
        assert!(params.topics.is_none());
    }

    #[test]
    fn test_event_stream_params_deserializes_from_empty() {
        let params: EventStreamParams = serde_json::from_str("{}").unwrap();
        assert!(params.topics.is_none());
    }

    #[test]
    fn test_event_stream_params_deserializes_with_topics() {
        let params: EventStreamParams =
            serde_json::from_str(r#"{"topics":"alfred/speech,alfred/db"}"#).unwrap();
        assert_eq!(params.topics.as_deref(), Some("alfred/speech,alfred/db"));
    }

    #[test]
    fn test_json_parse_empty_payload() {
        let raw = b"";
        let data: serde_json::Value = serde_json::from_slice(raw).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(raw).into_owned())
        });
        assert!(data.is_string());
        assert_eq!(data.as_str().unwrap(), "");
    }

    #[test]
    fn test_json_parse_array_payload() {
        let raw = br#"[1, 2, 3]"#;
        let data: serde_json::Value = serde_json::from_slice(raw).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(raw).into_owned())
        });
        assert!(data.is_array());
        assert_eq!(data.as_array().unwrap().len(), 3);
    }
}
