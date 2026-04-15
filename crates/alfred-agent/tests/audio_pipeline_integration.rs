//! Audio pipeline integration tests.
//!
//! Tests VAD, transport, and speech pipeline stages individually and composed.
//! Requires `--features all` (or `satellite,speech`).

#![cfg(all(feature = "satellite", feature = "speech"))]

use std::sync::Arc;
use std::time::Duration;

use tokio::io::BufReader;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};

use alfred_agent::satellite::audio::AudioFrame;
use alfred_agent::satellite::vad::VadConfig;
use alfred_agent::satellite::wakeword::WakeWordDetection;

use alfred_common::zenoh_ipc::{self, AudioUtterance, WakeWordEvent, ZenohConfig};

use alfred_wyoming::protocol::{read_event_buffered, write_event};
use alfred_wyoming::types::*;

/// Create a Zenoh peer session for testing.
async fn test_session() -> Arc<zenoh::Session> {
    let cfg = ZenohConfig {
        mode: "peer".into(),
        connect: vec![],
        listen: vec![],
        shared_memory: false,
    };
    zenoh_ipc::create_session(&cfg).await.unwrap()
}

fn test_prefix() -> String {
    format!("test/{}", uuid::Uuid::new_v4().as_simple())
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}

const RECV_TIMEOUT: Duration = Duration::from_secs(2);

/// Generate a frame of loud samples (above default VAD threshold).
fn loud_frame(size: usize) -> Vec<i16> {
    vec![10000i16; size]
}

/// Generate a frame of silence.
fn silent_frame(size: usize) -> Vec<i16> {
    vec![0i16; size]
}

// ===========================================================================
// Stage Tests
// ===========================================================================

// ---------------------------------------------------------------------------
// 1. VAD detects speech and emits utterance on speech→silence transition
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_vad_detects_speech_and_emits_utterance() {
    let (audio_tx, _) = broadcast::channel::<AudioFrame>(256);
    let (utterance_tx, mut utterance_rx) = mpsc::channel::<Vec<i16>>(16);
    let (shutdown_tx, _) = broadcast::channel::<()>(1);

    let config = VadConfig {
        min_speech_frames: 2,
        max_silence_frames: 2,
        energy_threshold: 0.02,
        frame_size: 320,
        max_buffer_samples: 160000,
    };

    let audio_rx = audio_tx.subscribe();
    let shutdown_rx = shutdown_tx.subscribe();
    tokio::spawn(alfred_agent::satellite::vad::run(
        audio_rx, utterance_tx, shutdown_rx, config,
    ));

    // Send speech frames (enough to trigger speech detection)
    for i in 0..10u64 {
        let _ = audio_tx.send(AudioFrame {
            samples: loud_frame(320),
            sample_rate: 16000,
            chunk_index: i,
        });
    }

    // Send silence frames to trigger speech→silence transition
    for i in 10..15u64 {
        let _ = audio_tx.send(AudioFrame {
            samples: silent_frame(320),
            sample_rate: 16000,
            chunk_index: i,
        });
    }

    let result = tokio::time::timeout(RECV_TIMEOUT, utterance_rx.recv()).await;
    assert!(result.is_ok(), "Should receive utterance after speech→silence transition");
    let utterance = result.unwrap().expect("channel closed");
    assert!(!utterance.is_empty(), "Utterance should contain audio data");

    let _ = shutdown_tx.send(());
}

// ---------------------------------------------------------------------------
// 2. VAD with only silence produces no utterance
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_vad_silence_produces_no_utterance() {
    let (audio_tx, _) = broadcast::channel::<AudioFrame>(256);
    let (utterance_tx, mut utterance_rx) = mpsc::channel::<Vec<i16>>(16);
    let (shutdown_tx, _) = broadcast::channel::<()>(1);

    let config = VadConfig::default();
    let audio_rx = audio_tx.subscribe();
    let shutdown_rx = shutdown_tx.subscribe();
    tokio::spawn(alfred_agent::satellite::vad::run(
        audio_rx, utterance_tx, shutdown_rx, config,
    ));

    // Send only silence
    for i in 0..20u64 {
        let _ = audio_tx.send(AudioFrame {
            samples: silent_frame(320),
            sample_rate: 16000,
            chunk_index: i,
        });
    }

    let result = tokio::time::timeout(Duration::from_millis(200), utterance_rx.recv()).await;
    assert!(result.is_err(), "Should not receive utterance with only silence");

    let _ = shutdown_tx.send(());
}

// ---------------------------------------------------------------------------
// 3. VAD buffer overflow flushes
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_vad_buffer_overflow_flushes() {
    let (audio_tx, _) = broadcast::channel::<AudioFrame>(256);
    let (utterance_tx, mut utterance_rx) = mpsc::channel::<Vec<i16>>(16);
    let (shutdown_tx, _) = broadcast::channel::<()>(1);

    let config = VadConfig {
        min_speech_frames: 1,
        max_silence_frames: 30,
        energy_threshold: 0.02,
        frame_size: 320,
        max_buffer_samples: 1000, // Very small: triggers overflow quickly
    };

    let audio_rx = audio_tx.subscribe();
    let shutdown_rx = shutdown_tx.subscribe();
    tokio::spawn(alfred_agent::satellite::vad::run(
        audio_rx, utterance_tx, shutdown_rx, config,
    ));

    // Send continuous loud audio to trigger buffer overflow
    for i in 0..20u64 {
        let _ = audio_tx.send(AudioFrame {
            samples: loud_frame(1280),
            sample_rate: 16000,
            chunk_index: i,
        });
    }

    let result = tokio::time::timeout(RECV_TIMEOUT, utterance_rx.recv()).await;
    assert!(result.is_ok(), "Should receive utterance from buffer overflow flush");
    let utterance = result.unwrap().expect("channel closed");
    assert!(utterance.len() >= 1000, "Flushed utterance should be at least max_buffer_samples");

    let _ = shutdown_tx.send(());
}

// ---------------------------------------------------------------------------
// 4. Transport publishes wakeword to Zenoh
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_transport_publishes_wakeword_to_zenoh() {
    let session = test_session().await;
    let _prefix = test_prefix();
    let node = "test-satellite";

    // Subscribe to the expected topic
    let topic = format!("alfred/{node}/satellite/wake_word_detected");
    let sub = session.declare_subscriber(&topic).await.unwrap();
    settle().await;

    alfred_agent::satellite::transport::publish_wakeword_detection(
        &session, node, "tract-onnx", 0.95,
    )
    .await
    .unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();

    let decoded: WakeWordEvent =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.satellite, "test-satellite");
    assert_eq!(decoded.model, "tract-onnx");
    assert_eq!(decoded.confidence, 0.95);
}

// ---------------------------------------------------------------------------
// 5. Transport publishes utterance to Zenoh
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_transport_publishes_utterance_to_zenoh() {
    let session = test_session().await;
    let node = "test-satellite";

    let topic = format!("alfred/{node}/satellite/audio_utterance");
    let sub = session.declare_subscriber(&topic).await.unwrap();
    settle().await;

    let audio = vec![100i16; 16000]; // 1 second
    alfred_agent::satellite::transport::publish_utterance(
        &session, node, &audio, 16000,
    )
    .await
    .unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();

    let decoded: AudioUtterance =
        zenoh_ipc::deserialize_binary(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.satellite, "test-satellite");
    assert_eq!(decoded.sample_rate, 16000);
    assert_eq!(decoded.duration_ms, 1000);
    assert_eq!(decoded.audio_data.len(), 32000); // 16000 samples * 2 bytes
}

// ---------------------------------------------------------------------------
// 6. Transport receives TTS playback
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_transport_receives_tts_playback() {
    let session = test_session().await;

    // Transport uses local_hostname() to determine its subscribe topic.
    // We must publish to the topic that transport actually subscribes to.
    let node = alfred_common::cluster_topology::local_hostname();
    let tts_topic = alfred_common::zenoh_ipc::topics::subscribe::tts_response(&node);

    // Create channels as the transport task would use
    let (_wakeword_tx, wakeword_rx) = mpsc::channel::<WakeWordDetection>(16);
    let (_utterance_tx, utterance_rx) = mpsc::channel::<Vec<i16>>(16);
    let (playback_tx, mut playback_rx) = mpsc::channel::<Vec<i16>>(16);
    let (shutdown_tx, _) = broadcast::channel::<()>(16);

    // Start transport task
    let transport_session = session.clone();
    let shutdown_rx = shutdown_tx.subscribe();
    tokio::spawn(async move {
        alfred_agent::satellite::transport::run(
            transport_session,
            wakeword_rx,
            utterance_rx,
            playback_tx,
            shutdown_rx,
        )
        .await;
    });

    settle().await;

    // Publish a TTS response on the topic that transport subscribes to
    let tts = alfred_common::zenoh_ipc::TtsResponse {
        target_satellite: node.to_string(),
        sample_rate: 22050,
        audio_data: vec![0x01, 0x00, 0x02, 0x00], // 2 samples: 1, 2
    };
    zenoh_ipc::publish_binary(&session, &tts_topic, &tts)
        .await
        .unwrap();

    let result = tokio::time::timeout(RECV_TIMEOUT, playback_rx.recv()).await;
    assert!(result.is_ok(), "Should receive TTS audio on playback channel");
    let samples = result.unwrap().expect("channel closed");
    assert_eq!(samples, vec![1i16, 2]);

    let _ = shutdown_tx.send(());
}

// ===========================================================================
// Composition Tests
// ===========================================================================

// ---------------------------------------------------------------------------
// 7. VAD → transport: utterance flow
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_vad_to_transport_utterance_flow() {
    let session = test_session().await;
    let node = "comp-test-sat";
    let topic = format!("alfred/{node}/satellite/audio_utterance");
    let sub = session.declare_subscriber(&topic).await.unwrap();

    let (audio_tx, _) = broadcast::channel::<AudioFrame>(256);
    let (utterance_tx, utterance_rx) = mpsc::channel::<Vec<i16>>(16);
    let (_wakeword_tx, _wakeword_rx) = mpsc::channel::<WakeWordDetection>(16);
    let (_playback_tx, _playback_rx) = mpsc::channel::<Vec<i16>>(16);
    let (shutdown_tx, _) = broadcast::channel::<()>(16);

    // VAD task
    let vad_config = VadConfig {
        min_speech_frames: 2,
        max_silence_frames: 2,
        energy_threshold: 0.02,
        frame_size: 320,
        max_buffer_samples: 160000,
    };
    tokio::spawn(alfred_agent::satellite::vad::run(
        audio_tx.subscribe(),
        utterance_tx,
        shutdown_tx.subscribe(),
        vad_config,
    ));

    // We test the transport publish function directly instead of running the full
    // transport task (which needs local_hostname()). When VAD emits an utterance,
    // we forward it to publish_utterance.
    let fwd_session = session.clone();
    let fwd_node = node.to_string();
    tokio::spawn(async move {
        let mut rx = utterance_rx;
        while let Some(audio) = rx.recv().await {
            let _ = alfred_agent::satellite::transport::publish_utterance(
                &fwd_session, &fwd_node, &audio, 16000,
            )
            .await;
        }
    });

    settle().await;

    // Send speech → silence
    for i in 0..10u64 {
        let _ = audio_tx.send(AudioFrame {
            samples: loud_frame(320),
            sample_rate: 16000,
            chunk_index: i,
        });
    }
    for i in 10..15u64 {
        let _ = audio_tx.send(AudioFrame {
            samples: silent_frame(320),
            sample_rate: 16000,
            chunk_index: i,
        });
    }

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout waiting for utterance over Zenoh");

    let decoded: AudioUtterance =
        zenoh_ipc::deserialize_binary(&sample.unwrap().payload().to_bytes()).unwrap();
    assert_eq!(decoded.satellite, node);
    assert!(!decoded.audio_data.is_empty());

    let _ = shutdown_tx.send(());
}

// ---------------------------------------------------------------------------
// 8. WakeWord detection → transport flow
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_wakeword_detection_to_transport_flow() {
    let session = test_session().await;
    let node = "wakeword-test";

    let topic = format!("alfred/{node}/satellite/wake_word_detected");
    let sub = session.declare_subscriber(&topic).await.unwrap();
    settle().await;

    // Simulate a wakeword detection and publish it
    let detection = WakeWordDetection {
        confidence: 0.88,
        chunk_index: 42,
    };

    alfred_agent::satellite::transport::publish_wakeword_detection(
        &session,
        node,
        "tract-onnx",
        detection.confidence,
    )
    .await
    .unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();

    let decoded: WakeWordEvent =
        zenoh_ipc::deserialize_message(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.satellite, node);
    assert_eq!(decoded.confidence, 0.88);
}

// ---------------------------------------------------------------------------
// 9. Speech pipeline: wake word → Listening state transition
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_speech_pipeline_wakeword_to_listening() {
    // This test validates that the pipeline subscribes to wake word events and
    // transitions from Idle to Listening. We verify by publishing a WakeWordEvent
    // followed by an AudioUtterance and checking that it gets forwarded to the
    // whisper_tx channel (which means the pipeline entered Listening state).
    let session = test_session().await;
    let _prefix = test_prefix();

    // The pipeline subscribes to the real topics, so we publish there
    let wake_topic = alfred_common::zenoh_ipc::topics::publish::wake_word_detected("pipeline-test");
    let _audio_topic = alfred_common::zenoh_ipc::topics::publish::audio_utterance("pipeline-test");

    let (whisper_tx, mut whisper_rx) = mpsc::channel(16);
    let (piper_tx, _piper_rx) = mpsc::channel(16);
    let (event_tx, event_rx) = mpsc::channel(256);
    let (shutdown_tx, _) = broadcast::channel::<()>(16);

    let pipeline_config = alfred_agent::speech::pipeline::PipelineConfig::default();
    let pipeline_session = session.clone();
    tokio::spawn(alfred_agent::speech::pipeline::run(
        pipeline_session,
        whisper_tx,
        piper_tx,
        event_tx,
        event_rx,
        shutdown_tx.subscribe(),
        pipeline_config,
    ));

    settle().await;

    // Publish a wake word event
    let wake = WakeWordEvent {
        satellite: "pipeline-test".into(),
        model: "test".into(),
        confidence: 0.9,
        timestamp_ms: 0,
    };
    zenoh_ipc::publish_message(&session, &wake_topic, &wake)
        .await
        .unwrap();

    // Small delay for pipeline to process the wake word
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Now publish an audio utterance — if pipeline is in Listening state, it will
    // forward to whisper_tx
    let audio_topic = alfred_common::zenoh_ipc::topics::publish::audio_utterance("pipeline-test");
    let utterance = AudioUtterance {
        satellite: "pipeline-test".into(),
        sample_rate: 16000,
        channels: 1,
        audio_data: vec![0x01; 3200], // 1600 samples (2 bytes each)
        duration_ms: 100,
    };
    zenoh_ipc::publish_binary(&session, &audio_topic, &utterance)
        .await
        .unwrap();

    // Check that the pipeline forwarded to whisper
    let result = tokio::time::timeout(RECV_TIMEOUT, whisper_rx.recv()).await;
    assert!(result.is_ok(), "Pipeline should forward audio to whisper after wake word");

    let _ = shutdown_tx.send(());
}

// ===========================================================================
// Mock Wyoming Server Tests
// ===========================================================================

// ---------------------------------------------------------------------------
// 10. Whisper transcribe with mock Wyoming server
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_whisper_transcribe_with_mock_server() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    // Mock Whisper server
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (reader, mut writer) = tokio::io::split(stream);
        let mut buf_reader = BufReader::new(reader);

        // Read AudioStart
        let event = read_event_buffered(&mut buf_reader).await.unwrap().unwrap();
        assert!(matches!(event, WyomingEvent::AudioStart(_)));

        // Read AudioChunk
        let event = read_event_buffered(&mut buf_reader).await.unwrap().unwrap();
        assert!(matches!(event, WyomingEvent::AudioChunk(_)));

        // Read AudioStop
        let event = read_event_buffered(&mut buf_reader).await.unwrap().unwrap();
        assert!(matches!(event, WyomingEvent::AudioStop(_)));

        // Send Transcript response
        let transcript = WyomingEvent::Transcript(Transcript {
            text: "hello world".into(),
            language: Some("en".into()),
            confidence: Some(0.95),
        });
        write_event(&mut writer, &transcript).await.unwrap();
    });

    // Client: replicate what whisper::transcribe() does but with custom addr
    let addr = format!("127.0.0.1:{port}");
    let stream = tokio::net::TcpStream::connect(&addr).await.unwrap();
    let (reader, mut writer) = tokio::io::split(stream);
    let mut buf_reader = BufReader::new(reader);

    let audio_start = WyomingEvent::AudioStart(AudioStart {
        rate: 16000, width: 2, channels: 1, timestamp: None,
    });
    write_event(&mut writer, &audio_start).await.unwrap();

    let samples = vec![100i16; 16000];
    let raw_bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let audio_chunk = WyomingEvent::AudioChunk(AudioChunk {
        audio: raw_bytes, rate: 16000, width: 2, channels: 1, timestamp: None,
    });
    write_event(&mut writer, &audio_chunk).await.unwrap();

    let audio_stop = WyomingEvent::AudioStop(AudioStop { timestamp: None });
    write_event(&mut writer, &audio_stop).await.unwrap();

    let response = read_event_buffered(&mut buf_reader).await.unwrap().unwrap();
    match response {
        WyomingEvent::Transcript(t) => {
            assert_eq!(t.text, "hello world");
            assert_eq!(t.language, Some("en".into()));
            assert_eq!(t.confidence, Some(0.95));
        }
        other => panic!("Expected Transcript, got {other:?}"),
    }

    server.await.unwrap();
}

// ---------------------------------------------------------------------------
// 11. Piper synthesize with mock Wyoming server
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_piper_synthesize_with_mock_server() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    // Mock Piper server
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (reader, mut writer) = tokio::io::split(stream);
        let mut buf_reader = BufReader::new(reader);

        // Read Synthesize request
        let event = read_event_buffered(&mut buf_reader).await.unwrap().unwrap();
        match event {
            WyomingEvent::Synthesize(s) => assert_eq!(s.text, "Hello there"),
            other => panic!("Expected Synthesize, got {other:?}"),
        }

        // Send AudioStart
        let audio_start = WyomingEvent::AudioStart(AudioStart {
            rate: 22050, width: 2, channels: 1, timestamp: None,
        });
        write_event(&mut writer, &audio_start).await.unwrap();

        // Send AudioChunk with some audio data (4 samples)
        let audio_data = vec![0x64, 0x00, 0xC8, 0x00, 0x2C, 0x01, 0x90, 0x01]; // 100, 200, 300, 400
        let audio_chunk = WyomingEvent::AudioChunk(AudioChunk {
            audio: audio_data, rate: 22050, width: 2, channels: 1, timestamp: None,
        });
        write_event(&mut writer, &audio_chunk).await.unwrap();

        // Send AudioStop
        let audio_stop = WyomingEvent::AudioStop(AudioStop { timestamp: None });
        write_event(&mut writer, &audio_stop).await.unwrap();
    });

    // Client: replicate what piper::synthesize() does
    let addr = format!("127.0.0.1:{port}");
    let stream = tokio::net::TcpStream::connect(&addr).await.unwrap();
    let (reader, mut writer) = tokio::io::split(stream);
    let mut buf_reader = BufReader::new(reader);

    let synth = WyomingEvent::Synthesize(Synthesize {
        text: "Hello there".into(), voice: None, language: None,
    });
    write_event(&mut writer, &synth).await.unwrap();

    // Read AudioStart
    let event = read_event_buffered(&mut buf_reader).await.unwrap().unwrap();
    assert!(matches!(event, WyomingEvent::AudioStart(_)));

    // Read AudioChunks until AudioStop
    let mut audio_bytes = Vec::new();
    loop {
        let event = read_event_buffered(&mut buf_reader).await.unwrap().unwrap();
        match event {
            WyomingEvent::AudioChunk(chunk) => audio_bytes.extend_from_slice(&chunk.audio),
            WyomingEvent::AudioStop(_) => break,
            other => panic!("Unexpected event: {other:?}"),
        }
    }

    // Convert to i16
    let samples: Vec<i16> = audio_bytes
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]))
        .collect();
    assert_eq!(samples, vec![100, 200, 300, 400]);

    server.await.unwrap();
}

// ===========================================================================
// End-to-End Pipeline Tests
// ===========================================================================

// ---------------------------------------------------------------------------
// 12. Satellite to speech full flow: AudioFrame → VAD → transport → Zenoh
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_satellite_to_speech_full_flow() {
    // Test the satellite side: AudioFrames → VAD → utterance → Zenoh publish
    let session = test_session().await;
    let node = "e2e-satellite";

    let audio_topic = format!("alfred/{node}/satellite/audio_utterance");
    let sub = session.declare_subscriber(&audio_topic).await.unwrap();

    let (audio_tx, _) = broadcast::channel::<AudioFrame>(256);
    let (utterance_tx, utterance_rx) = mpsc::channel::<Vec<i16>>(16);
    let (shutdown_tx, _) = broadcast::channel::<()>(16);

    // VAD task
    tokio::spawn(alfred_agent::satellite::vad::run(
        audio_tx.subscribe(),
        utterance_tx,
        shutdown_tx.subscribe(),
        VadConfig {
            min_speech_frames: 2,
            max_silence_frames: 2,
            energy_threshold: 0.02,
            frame_size: 320,
            max_buffer_samples: 160000,
        },
    ));

    // Forward utterances to Zenoh
    let fwd_session = session.clone();
    let fwd_node = node.to_string();
    tokio::spawn(async move {
        let mut rx = utterance_rx;
        while let Some(audio) = rx.recv().await {
            let _ = alfred_agent::satellite::transport::publish_utterance(
                &fwd_session, &fwd_node, &audio, 16000,
            ).await;
        }
    });

    settle().await;

    // Send speech then silence
    for i in 0..10u64 {
        let _ = audio_tx.send(AudioFrame {
            samples: loud_frame(320),
            sample_rate: 16000,
            chunk_index: i,
        });
    }
    for i in 10..15u64 {
        let _ = audio_tx.send(AudioFrame {
            samples: silent_frame(320),
            sample_rate: 16000,
            chunk_index: i,
        });
    }

    // Verify utterance arrives on Zenoh
    let result = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async()).await;
    assert!(result.is_ok(), "Should receive utterance over Zenoh");
    let sample = result.unwrap().unwrap();
    let decoded: AudioUtterance =
        zenoh_ipc::deserialize_binary(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.satellite, node);
    assert!(decoded.audio_data.len() > 0);
    assert!(decoded.duration_ms > 0);

    let _ = shutdown_tx.send(());
}

// ---------------------------------------------------------------------------
// 13. Inference result → TTS response → satellite receives
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_inference_result_to_tts_to_satellite() {
    // Test: publish InferenceResult → speech pipeline sends to Piper → TTS response
    // We simulate this by testing the TTS response Zenoh flow directly
    let session = test_session().await;
    let satellite = "e2e-tts-sat";

    let tts_topic = format!("alfred/{satellite}/satellite/tts_response");
    let sub = session.declare_subscriber(&tts_topic).await.unwrap();
    settle().await;

    // Simulate what the speech pipeline does: publish TTS response
    let audio_samples = vec![100i16, 200, 300, -100, -200];
    let audio_data: Vec<u8> = audio_samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let tts = alfred_common::zenoh_ipc::TtsResponse {
        target_satellite: satellite.to_string(),
        sample_rate: 22050,
        audio_data,
    };
    zenoh_ipc::publish_binary(&session, &tts_topic, &tts)
        .await
        .unwrap();

    let sample = tokio::time::timeout(RECV_TIMEOUT, sub.recv_async())
        .await
        .expect("timeout")
        .unwrap();

    let decoded: alfred_common::zenoh_ipc::TtsResponse =
        zenoh_ipc::deserialize_binary(&sample.payload().to_bytes()).unwrap();
    assert_eq!(decoded.target_satellite, satellite);
    assert_eq!(decoded.sample_rate, 22050);

    // Verify audio roundtrip
    let recovered: Vec<i16> = decoded
        .audio_data
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]))
        .collect();
    assert_eq!(recovered, audio_samples);
}
