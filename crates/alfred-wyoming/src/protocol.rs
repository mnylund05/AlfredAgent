/// Wyoming protocol framing: length-prefixed JSON over TCP.
///
/// Wire format:
/// ```text
/// <header_json>\n<payload_bytes>
/// ```
/// Where the header contains `type`, `data_length`, and optional metadata.
/// The payload is raw bytes (audio data for AudioChunk, empty for control events).
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tracing::trace;

use crate::types::{WyomingEvent, MAX_DETECTION_NAME_LENGTH, MAX_HEADER_SIZE, MAX_PAYLOAD_SIZE, MAX_TEXT_LENGTH};

/// Current Wyoming protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

// Wire header format (parsed directly from serde_json::Value):
//   - "type": string      — Event type name
//   - "data_length": usize — Length of the payload following this header (0 for non-audio events)
//   - "version": u32?     — Wyoming protocol version (optional)

/// Read a single Wyoming event from an async reader.
///
/// Uses a `BufReader` internally to efficiently read the newline-terminated
/// header line, avoiding byte-by-byte reads. The reader is wrapped in a
/// `BufReader` for efficient buffered I/O.
///
/// Returns `None` on clean EOF.
///
/// **Note:** This creates a new `BufReader` per call, which means buffered data
/// from a previous call may be lost. For reading multiple events from a stream,
/// use [`read_event_buffered`] with a persistent `BufReader` instead.
#[deprecated(note = "Creates a new BufReader per call; use read_event_buffered with a persistent BufReader")]
pub async fn read_event<R: AsyncReadExt + Unpin>(
    reader: &mut R,
) -> Result<Option<WyomingEvent>, ProtocolError> {
    // Wrap in BufReader for efficient line reading instead of byte-by-byte
    let mut buf_reader = BufReader::new(reader);
    read_event_buffered(&mut buf_reader).await
}

/// Read a single Wyoming event from an already-buffered async reader.
///
/// This is the core implementation that works with `AsyncBufRead` readers.
/// Use this variant when you already have a `BufReader` to avoid double-buffering.
///
/// Returns `None` on clean EOF.
pub async fn read_event_buffered<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
) -> Result<Option<WyomingEvent>, ProtocolError> {
    // Read header line using buffered read_line (much more efficient than byte-by-byte)
    let mut header_buf = String::with_capacity(256);
    let bytes_read = reader
        .take(MAX_HEADER_SIZE as u64 + 1)
        .read_line(&mut header_buf)
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::InvalidData {
                ProtocolError::InvalidUtf8
            } else {
                ProtocolError::Io(e)
            }
        })?;

    // Clean EOF: no bytes read at all
    if bytes_read == 0 {
        return Ok(None);
    }

    // Check if we hit the size limit without finding a newline
    if !header_buf.ends_with('\n') && header_buf.len() > MAX_HEADER_SIZE {
        return Err(ProtocolError::HeaderTooLarge);
    }

    // Remove trailing newline
    if header_buf.ends_with('\n') {
        header_buf.pop();
    }

    // Empty line (just a newline) is not a valid header
    if header_buf.is_empty() {
        return Err(ProtocolError::InvalidJson(
            "empty header line".to_string(),
        ));
    }

    trace!(header = %header_buf, "Wyoming header received");

    // Parse header JSON once into a Value, then extract fields and deserialize event
    let header_value: serde_json::Value = serde_json::from_str(&header_buf)
        .map_err(|e| ProtocolError::InvalidJson(e.to_string()))?;

    let data_length = match header_value.get("data_length").and_then(|v| v.as_u64()) {
        Some(v) => usize::try_from(v).map_err(|_| {
            ProtocolError::InvalidEvent(format!("data_length {} overflows usize", v))
        })?,
        None => 0,
    };

    // Validate protocol version if present
    if let Some(v) = header_value.get("version").and_then(|v| v.as_u64()) {
        let version = u32::try_from(v).map_err(|_| {
            ProtocolError::UnsupportedVersion(u32::MAX)
        })?;
        if version > PROTOCOL_VERSION {
            return Err(ProtocolError::UnsupportedVersion(version));
        }
    }

    // Read payload if present (audio data for AudioChunk events)
    let payload = if data_length > 0 {
        if data_length > MAX_PAYLOAD_SIZE {
            return Err(ProtocolError::PayloadTooLarge);
        }
        let mut buf = vec![0u8; data_length];
        reader
            .read_exact(&mut buf)
            .await
            .map_err(ProtocolError::Io)?;
        Some(buf)
    } else {
        None
    };

    // Parse header JSON in two steps: first extract data_length from the raw Value,
    // then deserialize the full event. This requires two passes but is necessary
    // to determine payload size before reading the binary data.
    let mut event: WyomingEvent = serde_json::from_value(header_value)
        .map_err(|e| ProtocolError::InvalidJson(e.to_string()))?;

    // For AudioChunk events, replace the audio data with the binary payload
    match &mut event {
        WyomingEvent::AudioChunk(ref mut chunk) => {
            if let Some(audio_data) = payload {
                chunk.audio = audio_data;
            }
            // Validate: AudioChunk with data_length 0 and no payload should have
            // been sent with audio data in the header (base64). If it's still
            // empty after parsing, that's an error.
            if chunk.audio.is_empty() {
                return Err(ProtocolError::InvalidEvent(
                    "AudioChunk has no audio data (neither binary payload nor base64 in header)".to_string(),
                ));
            }
        }
        // Validate text field sizes for transcript and synthesize events
        WyomingEvent::Transcript(ref t) => {
            if t.text.len() > MAX_TEXT_LENGTH {
                return Err(ProtocolError::FieldTooLarge {
                    field: "text",
                    len: t.text.len(),
                    max: MAX_TEXT_LENGTH,
                });
            }
        }
        WyomingEvent::Synthesize(ref s) => {
            if s.text.len() > MAX_TEXT_LENGTH {
                return Err(ProtocolError::FieldTooLarge {
                    field: "text",
                    len: s.text.len(),
                    max: MAX_TEXT_LENGTH,
                });
            }
        }
        WyomingEvent::Detection(ref d) => {
            if d.name.is_empty() {
                return Err(ProtocolError::InvalidEvent(
                    "Detection name must not be empty".to_string(),
                ));
            }
            if d.name.len() > MAX_DETECTION_NAME_LENGTH {
                return Err(ProtocolError::FieldTooLarge {
                    field: "name",
                    len: d.name.len(),
                    max: MAX_DETECTION_NAME_LENGTH,
                });
            }
        }
        _ => {}
    }

    Ok(Some(event))
}

/// Write a Wyoming event to an async writer.
///
/// Combines the header JSON and newline into a single write to reduce syscalls.
/// The binary payload (if any) is written separately since it may be large.
pub async fn write_event<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    event: &WyomingEvent,
) -> Result<(), ProtocolError> {
    // Determine payload for audio events
    let payload = match event {
        WyomingEvent::AudioChunk(chunk) => Some(&chunk.audio),
        _ => None,
    };

    let data_length = payload.map_or(0, |p| p.len());

    // Build header with data_length so the reader knows how many payload bytes to expect.
    // For AudioChunk events, strip the bulky base64 audio from the header JSON since
    // the actual audio data is sent as the binary payload after the header line.
    let mut header_value = serde_json::to_value(event)
        .map_err(|e| ProtocolError::InvalidJson(e.to_string()))?;
    if let Some(obj) = header_value.as_object_mut() {
        obj.insert(
            "data_length".to_string(),
            serde_json::Value::Number(data_length.into()),
        );
        // Replace audio data with empty string in header to keep the header compact.
        // The reader will replace this with the binary payload.
        if payload.is_some() {
            obj.insert("audio".to_string(), serde_json::Value::String(String::new()));
        }
    }
    let mut header_json = serde_json::to_string(&header_value)
        .map_err(|e| ProtocolError::InvalidJson(e.to_string()))?;

    // Append newline to header to form a single write buffer, reducing syscalls
    header_json.push('\n');

    // Write header + newline as a single write_all call
    writer
        .write_all(header_json.as_bytes())
        .await
        .map_err(ProtocolError::Io)?;

    // Write binary payload if present
    if let Some(data) = payload {
        writer.write_all(data).await.map_err(ProtocolError::Io)?;
    }

    writer.flush().await.map_err(ProtocolError::Io)?;
    Ok(())
}

/// Protocol-level errors.
#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Header exceeds maximum size ({} bytes)", MAX_HEADER_SIZE)]
    HeaderTooLarge,

    #[error("Payload exceeds maximum size ({} bytes)", MAX_PAYLOAD_SIZE)]
    PayloadTooLarge,

    #[error("Field `{field}` exceeds maximum size ({len} > {max})")]
    FieldTooLarge {
        field: &'static str,
        len: usize,
        max: usize,
    },

    #[error("Invalid UTF-8 in header")]
    InvalidUtf8,

    #[error("Invalid JSON in header: {0}")]
    InvalidJson(String),

    #[error("Invalid event: {0}")]
    InvalidEvent(String),

    #[error("Unsupported protocol version: {0} (max supported: 1)")]
    UnsupportedVersion(u32),

    #[error("Connection closed")]
    ConnectionClosed,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::*;

    // Helper: write an event and read it back
    async fn roundtrip(event: &WyomingEvent) -> WyomingEvent {
        let mut buf = Vec::new();
        write_event(&mut buf, event).await.unwrap();
        let cursor = std::io::Cursor::new(buf);
        let mut reader = BufReader::new(cursor);
        read_event_buffered(&mut reader).await.unwrap().unwrap()
    }

    // ---- Existing roundtrip tests ----

    #[tokio::test]
    async fn test_roundtrip_transcript() {
        let event = WyomingEvent::Transcript(Transcript {
            text: "hello world".to_string(),
            language: Some("en".to_string()),
            confidence: Some(0.95),
        });

        let decoded = roundtrip(&event).await;

        match decoded {
            WyomingEvent::Transcript(t) => {
                assert_eq!(t.text, "hello world");
                assert_eq!(t.language.as_deref(), Some("en"));
            }
            _ => panic!("Expected Transcript event"),
        }
    }

    #[tokio::test]
    async fn test_roundtrip_synthesize() {
        let event = WyomingEvent::Synthesize(Synthesize {
            text: "Good morning".to_string(),
            voice: Some("en_US-amy-medium".to_string()),
            language: None,
        });

        let decoded = roundtrip(&event).await;

        match decoded {
            WyomingEvent::Synthesize(s) => {
                assert_eq!(s.text, "Good morning");
                assert_eq!(s.voice.as_deref(), Some("en_US-amy-medium"));
            }
            _ => panic!("Expected Synthesize event"),
        }
    }

    #[tokio::test]
    async fn test_eof_returns_none() {
        let buf: Vec<u8> = Vec::new();
        let cursor = std::io::Cursor::new(buf);
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await.unwrap();
        assert!(result.is_none());
    }

    // ---- Audio roundtrip tests ----

    #[tokio::test]
    async fn test_roundtrip_audio_chunk() {
        let audio_data = vec![0u8; 3200]; // 100ms of 16kHz 16-bit mono
        let event = WyomingEvent::AudioChunk(AudioChunk {
            audio: audio_data.clone(),
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: Some(0),
        });

        let decoded = roundtrip(&event).await;

        match decoded {
            WyomingEvent::AudioChunk(c) => {
                assert_eq!(c.audio, audio_data);
                assert_eq!(c.rate, 16000);
                assert_eq!(c.width, 2);
                assert_eq!(c.channels, 1);
            }
            _ => panic!("Expected AudioChunk event"),
        }
    }

    #[tokio::test]
    async fn test_roundtrip_audio_start_stop() {
        let start = WyomingEvent::AudioStart(AudioStart {
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: None,
        });
        let decoded = roundtrip(&start).await;
        assert!(matches!(decoded, WyomingEvent::AudioStart(_)));

        let stop = WyomingEvent::AudioStop(AudioStop {
            timestamp: Some(5000),
        });
        let decoded = roundtrip(&stop).await;
        match decoded {
            WyomingEvent::AudioStop(s) => assert_eq!(s.timestamp, Some(5000)),
            _ => panic!("Expected AudioStop"),
        }
    }

    #[tokio::test]
    async fn test_roundtrip_detection() {
        let event = WyomingEvent::Detection(Detection {
            name: "hey_alfred".to_string(),
            confidence: Some(0.98),
            timestamp: Some(12345),
        });
        let decoded = roundtrip(&event).await;
        match decoded {
            WyomingEvent::Detection(d) => {
                assert_eq!(d.name, "hey_alfred");
                assert_eq!(d.confidence, Some(0.98));
            }
            _ => panic!("Expected Detection"),
        }
    }

    #[tokio::test]
    async fn test_roundtrip_info() {
        let event = WyomingEvent::Info(Info {
            text: Some("ready".to_string()),
            error: Some(false),
        });
        let decoded = roundtrip(&event).await;
        match decoded {
            WyomingEvent::Info(i) => {
                assert_eq!(i.text.as_deref(), Some("ready"));
                assert_eq!(i.error, Some(false));
            }
            _ => panic!("Expected Info"),
        }
    }

    #[tokio::test]
    async fn test_roundtrip_voice_events() {
        let started = WyomingEvent::VoiceStarted(VoiceStarted {
            timestamp: Some(100),
        });
        let decoded = roundtrip(&started).await;
        match decoded {
            WyomingEvent::VoiceStarted(v) => assert_eq!(v.timestamp, Some(100)),
            _ => panic!("Expected VoiceStarted"),
        }

        let stopped = WyomingEvent::VoiceStopped(VoiceStopped {
            timestamp: Some(200),
        });
        let decoded = roundtrip(&stopped).await;
        match decoded {
            WyomingEvent::VoiceStopped(v) => assert_eq!(v.timestamp, Some(200)),
            _ => panic!("Expected VoiceStopped"),
        }
    }

    #[tokio::test]
    async fn test_roundtrip_run_satellite() {
        let event = WyomingEvent::RunSatellite(RunSatellite {
            name: Some("kitchen".to_string()),
        });
        let decoded = roundtrip(&event).await;
        match decoded {
            WyomingEvent::RunSatellite(r) => assert_eq!(r.name.as_deref(), Some("kitchen")),
            _ => panic!("Expected RunSatellite"),
        }
    }

    #[tokio::test]
    async fn test_roundtrip_run_pipeline() {
        let event = WyomingEvent::RunPipeline(RunPipeline {
            name: Some("main".to_string()),
            start_stage: Some("stt".to_string()),
            end_stage: None,
        });
        let decoded = roundtrip(&event).await;
        match decoded {
            WyomingEvent::RunPipeline(r) => {
                assert_eq!(r.name.as_deref(), Some("main"));
                assert_eq!(r.start_stage.as_deref(), Some("stt"));
                assert!(r.end_stage.is_none());
            }
            _ => panic!("Expected RunPipeline"),
        }
    }

    // ---- Malformed JSON header tests ----

    #[tokio::test]
    async fn test_malformed_json_header_garbage() {
        let data = b"this is not json\n";
        let cursor = std::io::Cursor::new(data.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(matches!(result, Err(ProtocolError::InvalidJson(_))));
    }

    #[tokio::test]
    async fn test_malformed_json_header_truncated() {
        let data = b"{\"type\": \"transcript\"\n";
        let cursor = std::io::Cursor::new(data.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        // Missing required fields in the event
        assert!(matches!(result, Err(ProtocolError::InvalidJson(_))));
    }

    #[tokio::test]
    async fn test_malformed_json_header_missing_type() {
        let data = b"{\"data_length\": 0}\n";
        let cursor = std::io::Cursor::new(data.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(matches!(result, Err(ProtocolError::InvalidJson(_))));
    }

    #[tokio::test]
    async fn test_malformed_json_header_unknown_event_type() {
        let data = b"{\"type\": \"unknown_event_xyz\", \"data_length\": 0}\n";
        let cursor = std::io::Cursor::new(data.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        // serde should fail to deserialize an unknown variant
        assert!(matches!(result, Err(ProtocolError::InvalidJson(_))));
    }

    #[tokio::test]
    async fn test_malformed_json_header_empty_object() {
        let data = b"{}\n";
        let cursor = std::io::Cursor::new(data.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(matches!(result, Err(ProtocolError::InvalidJson(_))));
    }

    #[tokio::test]
    async fn test_malformed_json_header_array() {
        let data = b"[1, 2, 3]\n";
        let cursor = std::io::Cursor::new(data.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(matches!(result, Err(ProtocolError::InvalidJson(_))));
    }

    #[tokio::test]
    async fn test_malformed_json_header_null() {
        let data = b"null\n";
        let cursor = std::io::Cursor::new(data.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(matches!(result, Err(ProtocolError::InvalidJson(_))));
    }

    #[tokio::test]
    async fn test_empty_header_line() {
        let data = b"\n";
        let cursor = std::io::Cursor::new(data.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(matches!(result, Err(ProtocolError::InvalidJson(_))));
    }

    // ---- Header size limit tests ----

    #[tokio::test]
    async fn test_header_exceeding_65kb_limit() {
        // Create a header that exceeds 65536 bytes
        let padding = "x".repeat(MAX_HEADER_SIZE + 100);
        let header = format!("{{\"type\": \"info\", \"text\": \"{}\"}}\n", padding);
        let cursor = std::io::Cursor::new(header.into_bytes());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            matches!(result, Err(ProtocolError::HeaderTooLarge)),
            "Expected HeaderTooLarge but got: {:?}",
            result
        );
    }

    #[tokio::test]
    async fn test_header_at_exactly_65kb() {
        // A header right at the boundary should succeed (if it's valid JSON)
        // We'll build a valid JSON that's close to MAX_HEADER_SIZE
        let needed_padding = MAX_HEADER_SIZE - 30; // leave room for JSON structure
        let text = "a".repeat(needed_padding);
        let header = format!(
            "{{\"type\":\"info\",\"text\":\"{}\"}}\n",
            text
        );
        // Only test if under the limit
        if header.len() - 1 <= MAX_HEADER_SIZE {
            let cursor = std::io::Cursor::new(header.into_bytes());
            let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
            // Should parse successfully (or fail on JSON, not on size)
            assert!(
                !matches!(result, Err(ProtocolError::HeaderTooLarge)),
                "Should not be HeaderTooLarge for a header within the size limit"
            );
        }
    }

    // ---- Payload size limit tests ----

    #[tokio::test]
    async fn test_payload_exceeding_10mb_limit() {
        let huge_size = MAX_PAYLOAD_SIZE + 1;
        let header = format!(
            "{{\"type\":\"audio_chunk\",\"audio\":\"\",\"rate\":16000,\"width\":2,\"channels\":1,\"data_length\":{}}}\n",
            huge_size
        );
        let cursor = std::io::Cursor::new(header.into_bytes());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            matches!(result, Err(ProtocolError::PayloadTooLarge)),
            "Expected PayloadTooLarge but got: {:?}",
            result
        );
    }

    #[tokio::test]
    async fn test_payload_at_exactly_10mb() {
        // data_length == MAX_PAYLOAD_SIZE should be accepted (we only reject > MAX)
        let header = format!(
            "{{\"type\":\"audio_chunk\",\"audio\":\"\",\"rate\":16000,\"width\":2,\"channels\":1,\"data_length\":{}}}\n",
            MAX_PAYLOAD_SIZE
        );
        let mut data = header.into_bytes();
        // Append exactly MAX_PAYLOAD_SIZE bytes of "audio data"
        data.extend(vec![0u8; MAX_PAYLOAD_SIZE]);
        let cursor = std::io::Cursor::new(data);
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        // Should NOT be PayloadTooLarge
        assert!(
            !matches!(result, Err(ProtocolError::PayloadTooLarge)),
            "Should not be PayloadTooLarge for a payload at exactly the max size"
        );
    }

    // ---- Empty AudioChunk tests ----

    #[tokio::test]
    async fn test_audio_chunk_with_zero_data_length_and_empty_base64() {
        // AudioChunk with data_length=0 and empty audio in header
        let header = b"{\"type\":\"audio_chunk\",\"audio\":\"\",\"rate\":16000,\"width\":2,\"channels\":1,\"data_length\":0}\n";
        let cursor = std::io::Cursor::new(header.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            matches!(result, Err(ProtocolError::InvalidEvent(_))),
            "Expected InvalidEvent for empty AudioChunk, got: {:?}",
            result
        );
    }

    #[tokio::test]
    async fn test_audio_chunk_with_valid_binary_payload() {
        // AudioChunk with audio data in the binary payload
        let audio = vec![1u8, 2, 3, 4, 5, 6];
        let header = format!(
            "{{\"type\":\"audio_chunk\",\"audio\":\"\",\"rate\":16000,\"width\":2,\"channels\":1,\"data_length\":{}}}\n",
            audio.len()
        );
        let mut data = header.into_bytes();
        data.extend_from_slice(&audio);
        let cursor = std::io::Cursor::new(data);
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await.unwrap().unwrap();
        match result {
            WyomingEvent::AudioChunk(c) => {
                assert_eq!(c.audio, audio);
                assert_eq!(c.rate, 16000);
            }
            _ => panic!("Expected AudioChunk"),
        }
    }

    // ---- Large binary payload tests ----

    #[tokio::test]
    async fn test_large_audio_chunk_roundtrip() {
        // 1 second of 16kHz 16-bit mono = 32000 bytes
        let audio_data = vec![42u8; 32000];
        let event = WyomingEvent::AudioChunk(AudioChunk {
            audio: audio_data.clone(),
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: Some(0),
        });

        let decoded = roundtrip(&event).await;
        match decoded {
            WyomingEvent::AudioChunk(c) => {
                assert_eq!(c.audio.len(), 32000);
                assert_eq!(c.audio, audio_data);
            }
            _ => panic!("Expected AudioChunk"),
        }
    }

    #[tokio::test]
    async fn test_moderately_large_payload() {
        // 256KB of audio
        let audio_data = vec![0xABu8; 256 * 1024];
        let event = WyomingEvent::AudioChunk(AudioChunk {
            audio: audio_data.clone(),
            rate: 48000,
            width: 2,
            channels: 2,
            timestamp: None,
        });

        let decoded = roundtrip(&event).await;
        match decoded {
            WyomingEvent::AudioChunk(c) => {
                assert_eq!(c.audio.len(), 256 * 1024);
                assert_eq!(c.rate, 48000);
                assert_eq!(c.channels, 2);
            }
            _ => panic!("Expected AudioChunk"),
        }
    }

    // ---- EOF handling during payload read ----

    #[tokio::test]
    async fn test_eof_during_payload_read() {
        // Header says 1000 bytes of payload, but we only provide 100
        let header = b"{\"type\":\"audio_chunk\",\"audio\":\"\",\"rate\":16000,\"width\":2,\"channels\":1,\"data_length\":1000}\n";
        let mut data = header.to_vec();
        data.extend(vec![0u8; 100]); // Only 100 of the promised 1000 bytes
        let cursor = std::io::Cursor::new(data);
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            matches!(result, Err(ProtocolError::Io(_))),
            "Expected IO error (UnexpectedEof) when payload is truncated, got: {:?}",
            result
        );
    }

    #[tokio::test]
    async fn test_eof_during_payload_zero_bytes_available() {
        // Header says 500 bytes, but stream ends immediately after header
        let header = b"{\"type\":\"audio_chunk\",\"audio\":\"\",\"rate\":16000,\"width\":2,\"channels\":1,\"data_length\":500}\n";
        let cursor = std::io::Cursor::new(header.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            matches!(result, Err(ProtocolError::Io(_))),
            "Expected IO error when no payload bytes available, got: {:?}",
            result
        );
    }

    // ---- Text field size validation ----
    //
    // Note: MAX_TEXT_LENGTH (1MB) > MAX_HEADER_SIZE (64KB), so a text field exceeding
    // MAX_TEXT_LENGTH in a raw header will always trigger HeaderTooLarge first.
    // The FieldTooLarge check is defense-in-depth for when the header limit might be
    // raised in the future. We test both scenarios here.

    #[tokio::test]
    async fn test_transcript_text_exceeding_max_length_triggers_header_too_large() {
        // A text > 1MB in the header will exceed the 64KB header limit first
        let long_text = "a".repeat(MAX_TEXT_LENGTH + 1);
        let header = format!(
            "{{\"type\":\"transcript\",\"text\":\"{}\"}}\n",
            long_text
        );
        let cursor = std::io::Cursor::new(header.into_bytes());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            matches!(result, Err(ProtocolError::HeaderTooLarge)),
            "Expected HeaderTooLarge for header with >1MB text, got: {:?}",
            result
        );
    }

    #[tokio::test]
    async fn test_synthesize_text_exceeding_max_length_triggers_header_too_large() {
        let long_text = "b".repeat(MAX_TEXT_LENGTH + 1);
        let header = format!(
            "{{\"type\":\"synthesize\",\"text\":\"{}\"}}\n",
            long_text
        );
        let cursor = std::io::Cursor::new(header.into_bytes());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            matches!(result, Err(ProtocolError::HeaderTooLarge)),
            "Expected HeaderTooLarge for header with >1MB text, got: {:?}",
            result
        );
    }

    #[tokio::test]
    async fn test_transcript_text_at_header_limit_but_valid() {
        // A text that fits within the header size limit should parse fine
        // Leave room for JSON boilerplate: {"type":"transcript","text":"..."}\n
        let overhead = r#"{"type":"transcript","text":""}"#.len();
        let text_len = MAX_HEADER_SIZE - overhead - 100; // comfortably under the limit
        let text = "x".repeat(text_len);
        let header = format!(
            "{{\"type\":\"transcript\",\"text\":\"{}\"}}\n",
            text
        );
        let cursor = std::io::Cursor::new(header.into_bytes());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        match result {
            Ok(Some(WyomingEvent::Transcript(t))) => {
                assert_eq!(t.text.len(), text_len);
            }
            other => panic!("Expected successful Transcript parse, got: {:?}", other),
        }
    }

    // ---- Special characters in string fields ----

    #[tokio::test]
    async fn test_transcript_with_unicode() {
        let event = WyomingEvent::Transcript(Transcript {
            text: "Bonjour le monde \u{1F600}".to_string(),
            language: Some("fr".to_string()),
            confidence: None,
        });
        let decoded = roundtrip(&event).await;
        match decoded {
            WyomingEvent::Transcript(t) => {
                assert!(t.text.contains('\u{1F600}'));
                assert_eq!(t.language.as_deref(), Some("fr"));
            }
            _ => panic!("Expected Transcript"),
        }
    }

    #[tokio::test]
    async fn test_transcript_with_escaped_characters() {
        let event = WyomingEvent::Transcript(Transcript {
            text: "line1\nline2\ttab \"quoted\"".to_string(),
            language: None,
            confidence: None,
        });
        let decoded = roundtrip(&event).await;
        match decoded {
            WyomingEvent::Transcript(t) => {
                assert!(t.text.contains('\n'));
                assert!(t.text.contains('\t'));
                assert!(t.text.contains('"'));
            }
            _ => panic!("Expected Transcript"),
        }
    }

    #[tokio::test]
    async fn test_detection_with_special_name() {
        let event = WyomingEvent::Detection(Detection {
            name: "hey-alfred_v2.0".to_string(),
            confidence: Some(0.99),
            timestamp: None,
        });
        let decoded = roundtrip(&event).await;
        match decoded {
            WyomingEvent::Detection(d) => {
                assert_eq!(d.name, "hey-alfred_v2.0");
            }
            _ => panic!("Expected Detection"),
        }
    }

    // ---- Multiple events in sequence ----

    #[tokio::test]
    async fn test_multiple_events_in_stream() {
        let mut buf = Vec::new();

        let event1 = WyomingEvent::AudioStart(AudioStart {
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: None,
        });
        let event2 = WyomingEvent::AudioChunk(AudioChunk {
            audio: vec![1, 2, 3, 4],
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: Some(0),
        });
        let event3 = WyomingEvent::AudioStop(AudioStop { timestamp: None });

        write_event(&mut buf, &event1).await.unwrap();
        write_event(&mut buf, &event2).await.unwrap();
        write_event(&mut buf, &event3).await.unwrap();

        let cursor = std::io::Cursor::new(buf);

        // Read all three events back using the buffered reader to maintain state
        let mut reader = BufReader::new(cursor);

        let d1 = read_event_buffered(&mut reader).await.unwrap().unwrap();
        assert!(matches!(d1, WyomingEvent::AudioStart(_)));

        let d2 = read_event_buffered(&mut reader).await.unwrap().unwrap();
        assert!(matches!(d2, WyomingEvent::AudioChunk(_)));

        let d3 = read_event_buffered(&mut reader).await.unwrap().unwrap();
        assert!(matches!(d3, WyomingEvent::AudioStop(_)));

        // EOF
        let d4 = read_event_buffered(&mut reader).await.unwrap();
        assert!(d4.is_none());
    }

    // ---- Invalid UTF-8 in header ----

    #[tokio::test]
    async fn test_invalid_utf8_in_header() {
        // Invalid UTF-8 sequence followed by newline
        let data = vec![0xFF, 0xFE, 0xFD, b'\n'];
        let cursor = std::io::Cursor::new(data);
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        // BufReader's read_line will return an error on invalid UTF-8
        assert!(
            matches!(
                result,
                Err(ProtocolError::InvalidUtf8) | Err(ProtocolError::Io(_))
            ),
            "Expected InvalidUtf8 or Io error for invalid UTF-8, got: {:?}",
            result
        );
    }

    // ---- Write event combines header and newline ----

    #[tokio::test]
    async fn test_write_produces_single_newline_terminated_header() {
        let event = WyomingEvent::Info(Info {
            text: Some("test".to_string()),
            error: None,
        });
        let mut buf = Vec::new();
        write_event(&mut buf, &event).await.unwrap();

        // The output should contain exactly one newline (at end of header)
        let newline_count = buf.iter().filter(|&&b| b == b'\n').count();
        assert_eq!(newline_count, 1, "Expected exactly one newline in output");

        // And the newline should be the last byte before any payload
        // For non-audio events, it should be the last byte period
        assert_eq!(*buf.last().unwrap(), b'\n');
    }

    // ---- read_event_buffered can be used directly ----

    #[tokio::test]
    async fn test_read_event_buffered_directly() {
        let event = WyomingEvent::Transcript(Transcript {
            text: "buffered test".to_string(),
            language: None,
            confidence: None,
        });
        let mut buf = Vec::new();
        write_event(&mut buf, &event).await.unwrap();

        let cursor = std::io::Cursor::new(buf);
        let mut reader = BufReader::new(cursor);
        let decoded = read_event_buffered(&mut reader).await.unwrap().unwrap();
        match decoded {
            WyomingEvent::Transcript(t) => assert_eq!(t.text, "buffered test"),
            _ => panic!("Expected Transcript"),
        }
    }

    // ---- Negative data_length (deserialized as very large usize) ----

    #[tokio::test]
    async fn test_negative_data_length_in_header() {
        let header = b"{\"type\":\"audio_chunk\",\"audio\":\"\",\"rate\":16000,\"width\":2,\"channels\":1,\"data_length\":-1}\n";
        let cursor = std::io::Cursor::new(header.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        // A negative data_length cannot be parsed as u64, so it's treated as 0.
        // This means no payload is read, and the AudioChunk has no audio data.
        assert!(
            matches!(result, Err(ProtocolError::InvalidEvent(_))),
            "Expected InvalidEvent for AudioChunk with negative data_length, got: {:?}",
            result
        );
    }

    // ---- data_length as string ----

    #[tokio::test]
    async fn test_data_length_as_string() {
        let header = b"{\"type\":\"info\",\"data_length\":\"not_a_number\"}\n";
        let cursor = std::io::Cursor::new(header.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        // String data_length is not parseable as u64, so it defaults to 0.
        // The Info event parses successfully with no payload.
        assert!(
            result.is_ok(),
            "Info event with string data_length should parse (data_length defaults to 0), got: {:?}",
            result
        );
    }

    // ---- Whitespace-only header ----

    #[tokio::test]
    async fn test_whitespace_only_header() {
        let data = b"   \n";
        let cursor = std::io::Cursor::new(data.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            matches!(result, Err(ProtocolError::InvalidJson(_))),
            "Expected InvalidJson for whitespace-only header, got: {:?}",
            result
        );
    }

    // ---- Header with no newline (EOF before newline) ----

    #[tokio::test]
    async fn test_header_without_newline_eof() {
        // A partial header with no newline - reader reaches EOF
        let data = b"{\"type\":\"info\"";
        let cursor = std::io::Cursor::new(data.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        // read_line returns 0 on EOF without newline if buffer is empty,
        // or returns the bytes read without newline
        // Since the data doesn't end with \n, read_line will still read it
        // and we should get an error (missing required fields for WyomingEvent)
        assert!(
            result.is_err() || result.unwrap().is_none(),
            "Expected error or None for header without newline"
        );
    }

    // ---- Protocol version validation tests ----

    #[tokio::test]
    async fn test_version_none_accepted() {
        // No version field — should be accepted
        let header = b"{\"type\":\"info\",\"text\":\"hi\"}\n";
        let cursor = std::io::Cursor::new(header.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(result.is_ok(), "Version None should be accepted");
    }

    #[tokio::test]
    async fn test_version_0_accepted() {
        let header = b"{\"type\":\"info\",\"text\":\"hi\",\"version\":0}\n";
        let cursor = std::io::Cursor::new(header.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(result.is_ok(), "Version 0 should be accepted");
    }

    #[tokio::test]
    async fn test_version_1_accepted() {
        let header = b"{\"type\":\"info\",\"text\":\"hi\",\"version\":1}\n";
        let cursor = std::io::Cursor::new(header.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(result.is_ok(), "Version 1 (current) should be accepted");
    }

    #[tokio::test]
    async fn test_version_2_rejected() {
        let header = b"{\"type\":\"info\",\"text\":\"hi\",\"version\":2}\n";
        let cursor = std::io::Cursor::new(header.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            matches!(result, Err(ProtocolError::UnsupportedVersion(2))),
            "Version 2 should be rejected, got: {:?}",
            result
        );
    }

    #[tokio::test]
    async fn test_version_large_rejected() {
        let header = b"{\"type\":\"info\",\"text\":\"hi\",\"version\":999}\n";
        let cursor = std::io::Cursor::new(header.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            matches!(result, Err(ProtocolError::UnsupportedVersion(999))),
            "Version 999 should be rejected, got: {:?}",
            result
        );
    }

    // ---- Detection name validation at protocol level ----

    #[tokio::test]
    async fn test_detection_empty_name_rejected_at_protocol_level() {
        let header = b"{\"type\":\"detection\",\"name\":\"\",\"data_length\":0}\n";
        let cursor = std::io::Cursor::new(header.to_vec());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            matches!(result, Err(ProtocolError::InvalidEvent(_))),
            "Empty detection name should be rejected at protocol level, got: {:?}",
            result
        );
    }

    // ---- Integer overflow protection tests ----

    #[tokio::test]
    async fn test_data_length_overflow() {
        // data_length of u64::MAX should be rejected (overflows usize on 32-bit)
        // On 64-bit, it will fail with PayloadTooLarge since it exceeds MAX_PAYLOAD_SIZE
        let header = format!(
            "{{\"type\":\"audio_chunk\",\"audio\":\"\",\"rate\":16000,\"width\":2,\"channels\":1,\"data_length\":{}}}\n",
            u64::MAX
        );
        let cursor = std::io::Cursor::new(header.into_bytes());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            result.is_err(),
            "data_length u64::MAX should be rejected, got: {:?}",
            result
        );
    }

    #[tokio::test]
    async fn test_version_u64_max_rejected() {
        let header = format!(
            "{{\"type\":\"info\",\"text\":\"hi\",\"version\":{}}}\n",
            u64::MAX
        );
        let cursor = std::io::Cursor::new(header.into_bytes());
        let mut reader = BufReader::new(cursor);
        let result = read_event_buffered(&mut reader).await;
        assert!(
            matches!(result, Err(ProtocolError::UnsupportedVersion(u32::MAX))),
            "Version u64::MAX should be rejected with u32::MAX, got: {:?}",
            result
        );
    }
}
