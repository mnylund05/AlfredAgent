//! Integration tests for Zenoh IPC pub/sub over actual Zenoh peer sessions.
//!
//! These tests use Zenoh in `peer` mode (no router needed) with UUID-based
//! topic prefixes for parallel test isolation.

use std::sync::Arc;
use std::time::Duration;

use alfred_common::zenoh_ipc::{
    self, AudioUtterance, HealthHeartbeat, InferenceRequest, InferenceResult,
    MemoryChatRequest, MemoryChatResponse, MemoryDeleteRequest, MemorySearchRequest,
    MemorySearchResponse, MemoryStoreRequest, TtsResponse, WakeWordEvent, ZenohConfig,
};

/// Create a Zenoh peer session for testing (no router needed).
async fn test_session() -> Arc<zenoh::Session> {
    let cfg = ZenohConfig {
        mode: "peer".into(),
        connect: vec![],
        listen: vec![],
        shared_memory: false,
    };
    zenoh_ipc::create_session(&cfg).await.unwrap()
}

/// Unique topic prefix for test isolation.
fn test_prefix() -> String {
    format!("test/{}", uuid::Uuid::new_v4().as_simple())
}

/// Short delay to allow subscriber declaration to propagate.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

const RECV_TIMEOUT: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// 1. Peer session opens
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_peer_session_opens() {
    let session = test_session().await;
    // Session should be open and usable — just verify it doesn't panic
    drop(session);
}

// ---------------------------------------------------------------------------
// 2. WakeWordEvent JSON pub/sub roundtrip
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_publish_subscribe_wakeword() {
    let session = test_session().await;
    let prefix = test_prefix();
    let topic = format!("{prefix}/satellite/wake_word_detected");

    let sub = session.declare_subscriber(&topic).await.unwrap();
    settle().await;

    let msg = WakeWordEvent {
        satellite: "kitchen".into(),
        model: "hey_alfred_v2".into(),
        confidence: 0.95,
        timestamp_ms: 1234567890,
    };
    zenoh_ipc::publish_message(&session, &topic, &msg).await.unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout waiting for WakeWordEvent")
        .unwrap();

    let decoded: WakeWordEvent =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.satellite, "kitchen");
    assert_eq!(decoded.model, "hey_alfred_v2");
    assert_eq!(decoded.confidence, 0.95);
    assert_eq!(decoded.timestamp_ms, 1234567890);
}

// ---------------------------------------------------------------------------
// 3. AudioUtterance binary pub/sub roundtrip
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_publish_subscribe_audio_utterance_binary() {
    let session = test_session().await;
    let prefix = test_prefix();
    let topic = format!("{prefix}/satellite/audio_utterance");

    let sub = session.declare_subscriber(&topic).await.unwrap();
    settle().await;

    let msg = AudioUtterance {
        satellite: "bedroom".into(),
        sample_rate: 16000,
        channels: 1,
        audio_data: vec![0xAB; 3200],
        duration_ms: 100,
    };
    zenoh_ipc::publish_binary(&session, &topic, &msg).await.unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();

    let decoded: AudioUtterance =
        zenoh_ipc::deserialize_binary(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.satellite, "bedroom");
    assert_eq!(decoded.sample_rate, 16000);
    assert_eq!(decoded.audio_data.len(), 3200);
    assert_eq!(decoded.audio_data[0], 0xAB);
}

// ---------------------------------------------------------------------------
// 4. TtsResponse binary pub/sub roundtrip
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_publish_subscribe_tts_response_binary() {
    let session = test_session().await;
    let prefix = test_prefix();
    let topic = format!("{prefix}/satellite/tts_response");

    let sub = session.declare_subscriber(&topic).await.unwrap();
    settle().await;

    let msg = TtsResponse {
        target_satellite: "kitchen".into(),
        sample_rate: 22050,
        audio_data: vec![0xCD; 44100],
    };
    zenoh_ipc::publish_binary(&session, &topic, &msg).await.unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();

    let decoded: TtsResponse =
        zenoh_ipc::deserialize_binary(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.target_satellite, "kitchen");
    assert_eq!(decoded.sample_rate, 22050);
    assert_eq!(decoded.audio_data.len(), 44100);
}

// ---------------------------------------------------------------------------
// 5. InferenceRequest JSON pub/sub roundtrip
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_publish_subscribe_inference_request() {
    let session = test_session().await;
    let prefix = test_prefix();
    let topic = format!("{prefix}/bridge/inference_request");

    let sub = session.declare_subscriber(&topic).await.unwrap();
    settle().await;

    let msg = InferenceRequest {
        request_id: "req-001".into(),
        prompt: "What is the weather?".into(),
        model: Some("llama3.2:3b".into()),
        source_satellite: "kitchen".into(),
    };
    zenoh_ipc::publish_message(&session, &topic, &msg).await.unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();

    let decoded: InferenceRequest =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.request_id, "req-001");
    assert_eq!(decoded.prompt, "What is the weather?");
    assert_eq!(decoded.model.as_deref(), Some("llama3.2:3b"));
    assert_eq!(decoded.source_satellite, "kitchen");
}

// ---------------------------------------------------------------------------
// 6. InferenceResult JSON pub/sub roundtrip
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_publish_subscribe_inference_result() {
    let session = test_session().await;
    let prefix = test_prefix();
    let topic = format!("{prefix}/bridge/inference_result");

    let sub = session.declare_subscriber(&topic).await.unwrap();
    settle().await;

    let msg = InferenceResult {
        request_id: "req-001".into(),
        response: "It is sunny.".into(),
        model: "llama3.2:3b".into(),
    };
    zenoh_ipc::publish_message(&session, &topic, &msg).await.unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();

    let decoded: InferenceResult =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.request_id, "req-001");
    assert_eq!(decoded.response, "It is sunny.");
    assert_eq!(decoded.model, "llama3.2:3b");
}

// ---------------------------------------------------------------------------
// 7. HealthHeartbeat JSON pub/sub roundtrip
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_publish_subscribe_health_heartbeat() {
    let session = test_session().await;
    let prefix = test_prefix();
    let topic = format!("{prefix}/health/heartbeat");

    let sub = session.declare_subscriber(&topic).await.unwrap();
    settle().await;

    let msg = HealthHeartbeat {
        hostname: "alfred-speech".into(),
        role: "speech".into(),
        uptime_seconds: 3600,
        memory_used_mb: 512,
        memory_total_mb: 2048,
        services_healthy: vec!["whisper".into(), "piper".into()],
        services_unhealthy: vec![],
    };
    zenoh_ipc::publish_message(&session, &topic, &msg).await.unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();

    let decoded: HealthHeartbeat =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.hostname, "alfred-speech");
    assert_eq!(decoded.services_healthy.len(), 2);
    assert!(decoded.services_unhealthy.is_empty());
}

// ---------------------------------------------------------------------------
// 8. Wildcard subscribe: wake word from multiple satellites
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_wildcard_subscribe_wake_word_all() {
    let session = test_session().await;
    let prefix = test_prefix();
    let pattern = format!("{prefix}/*/satellite/wake_word_detected");

    let sub = session.declare_subscriber(&pattern).await.unwrap();
    settle().await;

    // Publish from two different satellites
    for sat in &["kitchen", "bedroom"] {
        let topic = format!("{prefix}/{sat}/satellite/wake_word_detected");
        let msg = WakeWordEvent {
            satellite: sat.to_string(),
            model: "test".into(),
            confidence: 0.9,
            timestamp_ms: 0,
        };
        zenoh_ipc::publish_message(&session, &topic, &msg).await.unwrap();
    }

    let mut received = Vec::new();
    for _ in 0..2 {
        let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
            .await
            .expect("timeout waiting for wildcard wake word event")
            .unwrap();
        let decoded: WakeWordEvent =
            zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
        received.push(decoded.satellite);
    }
    received.sort();
    assert_eq!(received, vec!["bedroom", "kitchen"]);
}

// ---------------------------------------------------------------------------
// 9. Wildcard subscribe: audio utterance from any satellite
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_wildcard_subscribe_audio_utterance_all() {
    let session = test_session().await;
    let prefix = test_prefix();
    let pattern = format!("{prefix}/*/satellite/audio_utterance");

    let sub = session.declare_subscriber(&pattern).await.unwrap();
    settle().await;

    for sat in &["kitchen", "bedroom"] {
        let topic = format!("{prefix}/{sat}/satellite/audio_utterance");
        let msg = AudioUtterance {
            satellite: sat.to_string(),
            sample_rate: 16000,
            channels: 1,
            audio_data: vec![0; 320],
            duration_ms: 10,
        };
        zenoh_ipc::publish_binary(&session, &topic, &msg).await.unwrap();
    }

    let mut received = Vec::new();
    for _ in 0..2 {
        let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
            .await
            .expect("timeout")
            .unwrap();
        let decoded: AudioUtterance =
            zenoh_ipc::deserialize_binary(&sample.payload().to_bytes()).unwrap();
        received.push(decoded.satellite);
    }
    received.sort();
    assert_eq!(received, vec!["bedroom", "kitchen"]);
}

// ---------------------------------------------------------------------------
// 10. Wildcard subscribe: health heartbeat from all nodes
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_wildcard_subscribe_health_all() {
    let session = test_session().await;
    let prefix = test_prefix();
    let pattern = format!("{prefix}/*/health/heartbeat");

    let sub = session.declare_subscriber(&pattern).await.unwrap();
    settle().await;

    for node in &["speech", "db"] {
        let topic = format!("{prefix}/{node}/health/heartbeat");
        let msg = HealthHeartbeat {
            hostname: format!("alfred-{node}"),
            role: node.to_string(),
            uptime_seconds: 100,
            memory_used_mb: 256,
            memory_total_mb: 1024,
            services_healthy: vec![],
            services_unhealthy: vec![],
        };
        zenoh_ipc::publish_message(&session, &topic, &msg).await.unwrap();
    }

    let mut received = Vec::new();
    for _ in 0..2 {
        let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
            .await
            .expect("timeout")
            .unwrap();
        let decoded: HealthHeartbeat =
            zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
        received.push(decoded.hostname);
    }
    received.sort();
    assert_eq!(received, vec!["alfred-db", "alfred-speech"]);
}

// ---------------------------------------------------------------------------
// 11. Glob subscribe: ** receives all event types
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_glob_subscribe_all_events() {
    let session = test_session().await;
    let prefix = test_prefix();
    let pattern = format!("{prefix}/**");

    let sub = session.declare_subscriber(&pattern).await.unwrap();
    settle().await;

    // Publish different event types
    let wake_topic = format!("{prefix}/kitchen/satellite/wake_word_detected");
    zenoh_ipc::publish_message(
        &session,
        &wake_topic,
        &WakeWordEvent {
            satellite: "kitchen".into(),
            model: "test".into(),
            confidence: 0.9,
            timestamp_ms: 0,
        },
    )
    .await
    .unwrap();

    let health_topic = format!("{prefix}/speech/health/heartbeat");
    zenoh_ipc::publish_message(
        &session,
        &health_topic,
        &HealthHeartbeat {
            hostname: "alfred-speech".into(),
            role: "speech".into(),
            uptime_seconds: 0,
            memory_used_mb: 0,
            memory_total_mb: 0,
            services_healthy: vec![],
            services_unhealthy: vec![],
        },
    )
    .await
    .unwrap();

    // Should receive both events via glob pattern
    let mut count = 0;
    for _ in 0..2 {
        if tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
            .await
            .is_ok()
        {
            count += 1;
        }
    }
    assert_eq!(count, 2, "Glob subscriber should receive all event types");
}

// ---------------------------------------------------------------------------
// 12. MemoryChatRequest + MemoryChatResponse roundtrip
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_memory_chat_request_response_roundtrip() {
    let session = test_session().await;
    let prefix = test_prefix();

    let req_topic = format!("{prefix}/db/memory/chat_request");
    let resp_topic = format!("{prefix}/db/memory/chat_response");

    let req_sub = session.declare_subscriber(&req_topic).await.unwrap();
    let resp_sub = session.declare_subscriber(&resp_topic).await.unwrap();
    settle().await;

    let chat_req = MemoryChatRequest {
        request_id: "chat-001".into(),
        session_id: "sess-abc".into(),
        message: "Remember to buy milk".into(),
    };
    zenoh_ipc::publish_message(&session, &req_topic, &chat_req)
        .await
        .unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, req_sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();
    let decoded: MemoryChatRequest =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.request_id, "chat-001");
    assert_eq!(decoded.message, "Remember to buy milk");

    // Now publish a response
    let chat_resp = MemoryChatResponse {
        request_id: "chat-001".into(),
        session_id: "sess-abc".into(),
        response: "I'll remember that.".into(),
    };
    zenoh_ipc::publish_message(&session, &resp_topic, &chat_resp)
        .await
        .unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, resp_sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();
    let decoded: MemoryChatResponse =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.request_id, "chat-001");
    assert_eq!(decoded.response, "I'll remember that.");
}

// ---------------------------------------------------------------------------
// 13. MemoryStoreRequest roundtrip
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_memory_store_request() {
    let session = test_session().await;
    let prefix = test_prefix();
    let topic = format!("{prefix}/db/memory/store");

    let sub = session.declare_subscriber(&topic).await.unwrap();
    settle().await;

    let msg = MemoryStoreRequest {
        request_id: "store-001".into(),
        text: "Buy milk tomorrow".into(),
        metadata: Some(serde_json::json!({"priority": "low"})),
    };
    zenoh_ipc::publish_message(&session, &topic, &msg).await.unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();
    let decoded: MemoryStoreRequest =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.text, "Buy milk tomorrow");
    assert!(decoded.metadata.is_some());
    assert_eq!(decoded.metadata.unwrap()["priority"], "low");
}

// ---------------------------------------------------------------------------
// 14. MemorySearchRequest + MemorySearchResponse roundtrip
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_memory_search_request_response() {
    let session = test_session().await;
    let prefix = test_prefix();

    let req_topic = format!("{prefix}/db/memory/search");
    let resp_topic = format!("{prefix}/db/memory/search_response");

    let req_sub = session.declare_subscriber(&req_topic).await.unwrap();
    let resp_sub = session.declare_subscriber(&resp_topic).await.unwrap();
    settle().await;

    let search_req = MemorySearchRequest {
        request_id: "search-001".into(),
        query: "milk".into(),
        limit: Some(5),
    };
    zenoh_ipc::publish_message(&session, &req_topic, &search_req)
        .await
        .unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, req_sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();
    let decoded: MemorySearchRequest =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.query, "milk");
    assert_eq!(decoded.limit, Some(5));

    // Publish response
    let search_resp = MemorySearchResponse {
        request_id: "search-001".into(),
        results: vec![serde_json::json!({"id": 1, "text": "Buy milk"})],
    };
    zenoh_ipc::publish_message(&session, &resp_topic, &search_resp)
        .await
        .unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, resp_sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();
    let decoded: MemorySearchResponse =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.results.len(), 1);
    assert_eq!(decoded.results[0]["text"], "Buy milk");
}

// ---------------------------------------------------------------------------
// 15. MemoryDeleteRequest roundtrip
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_memory_delete_request() {
    let session = test_session().await;
    let prefix = test_prefix();
    let topic = format!("{prefix}/db/memory/delete");

    let sub = session.declare_subscriber(&topic).await.unwrap();
    settle().await;

    let msg = MemoryDeleteRequest {
        request_id: "del-001".into(),
        memory_id: 42,
    };
    zenoh_ipc::publish_message(&session, &topic, &msg).await.unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();
    let decoded: MemoryDeleteRequest =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.request_id, "del-001");
    assert_eq!(decoded.memory_id, 42);
}

// ---------------------------------------------------------------------------
// 16. Binary vs JSON size comparison over Zenoh
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_binary_vs_json_size_over_zenoh() {
    let session = test_session().await;
    let prefix = test_prefix();

    let json_topic = format!("{prefix}/size_test/json");
    let bin_topic = format!("{prefix}/size_test/binary");

    let json_sub = session.declare_subscriber(&json_topic).await.unwrap();
    let bin_sub = session.declare_subscriber(&bin_topic).await.unwrap();
    settle().await;

    let msg = AudioUtterance {
        satellite: "test".into(),
        sample_rate: 16000,
        channels: 1,
        audio_data: vec![128u8; 32000], // 1 second of audio
        duration_ms: 1000,
    };

    zenoh_ipc::publish_message(&session, &json_topic, &msg).await.unwrap();
    zenoh_ipc::publish_binary(&session, &bin_topic, &msg).await.unwrap();

    let json_sample = tokio::time::timeout(RECV_TIMEOUT, json_sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();
    let bin_sample = tokio::time::timeout(RECV_TIMEOUT, bin_sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();

    let json_size = json_sample.payload().to_bytes().len();
    let bin_size = bin_sample.payload().to_bytes().len();

    assert!(
        bin_size < json_size / 2,
        "Binary ({bin_size}) should be less than half of JSON ({json_size}) for audio payloads"
    );

    // Verify both can be deserialized correctly
    let _: AudioUtterance =
        zenoh_ipc::deserialize_message(&json_sample.payload().to_bytes()).unwrap();
    let _: AudioUtterance =
        zenoh_ipc::deserialize_binary(&bin_sample.payload().to_bytes()).unwrap();
}

// ===========================================================================
// Integration tests requiring a real Zenoh router (#[ignore])
//
// These tests connect in *client* mode to a Zenoh router (default:
// alfred-mgmt at tcp/192.168.8.30:7447). They verify behaviour that cannot
// be tested with local peer-mode sessions (e.g. router discovery, client
// reconnection).
//
// Run with:
//     cargo test -p alfred-common --test zenoh_integration -- --ignored
// ===========================================================================

/// Create a Zenoh *client* session that connects to the real router.
async fn router_session() -> Arc<zenoh::Session> {
    let cfg = ZenohConfig::default(); // client mode → tcp/192.168.8.30:7447
    zenoh_ipc::create_session(&cfg).await.expect("Should connect to Zenoh router")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore] // requires Zenoh router running on alfred-mgmt
async fn test_create_session_client_mode() {
    let session = router_session().await;
    let zid = session.zid();
    // ZID should be a valid non-zero identifier
    let zid_str = format!("{zid}");
    assert!(
        !zid_str.is_empty(),
        "Session should have a valid ZID"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore] // requires Zenoh router running on alfred-mgmt
async fn test_router_discovery_in_client_mode() {
    let session = router_session().await;

    // In client mode, the session should discover at least one router
    let mut routers = Vec::new();
    for zid in session.info().routers_zid().await {
        routers.push(format!("{zid}"));
    }
    assert!(
        !routers.is_empty(),
        "Client session should discover at least one router"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore] // requires Zenoh router running on alfred-mgmt
async fn test_publish_subscribe_roundtrip_via_router() {
    let session = router_session().await;
    let prefix = test_prefix();
    let topic = format!("{prefix}/integration/roundtrip");

    let sub = session.declare_subscriber(&topic).await.unwrap();
    settle().await;

    let msg = HealthHeartbeat {
        hostname: "integration-test".into(),
        role: "test".into(),
        uptime_seconds: 42,
        memory_used_mb: 128,
        memory_total_mb: 512,
        services_healthy: vec!["test-svc".into()],
        services_unhealthy: vec![],
    };
    zenoh_ipc::publish_message(&session, &topic, &msg).await.unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout waiting for routed message")
        .unwrap();

    let decoded: HealthHeartbeat =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.hostname, "integration-test");
    assert_eq!(decoded.uptime_seconds, 42);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore] // requires Zenoh router running on alfred-mgmt
async fn test_two_client_sessions_communicate() {
    // Two independent client sessions should be able to communicate via the router
    let session_a = router_session().await;
    let session_b = router_session().await;

    // Sessions should have different ZIDs
    assert_ne!(
        format!("{}", session_a.zid()),
        format!("{}", session_b.zid()),
        "Two sessions should have different ZIDs"
    );

    let prefix = test_prefix();
    let topic = format!("{prefix}/cross_session/msg");

    let sub = session_b.declare_subscriber(&topic).await.unwrap();
    settle().await;

    let msg = WakeWordEvent {
        satellite: "cross-session-test".into(),
        model: "test".into(),
        confidence: 0.99,
        timestamp_ms: 9999,
    };
    zenoh_ipc::publish_message(&*session_a, &topic, &msg).await.unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout: session_b should receive message from session_a")
        .unwrap();

    let decoded: WakeWordEvent =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.satellite, "cross-session-test");
    assert_eq!(decoded.confidence, 0.99);
}
