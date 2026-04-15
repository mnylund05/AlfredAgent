/// Wyoming protocol event types.
///
/// The Wyoming protocol uses length-prefixed JSON messages over TCP.
/// Each message has a `type` field identifying the event kind.
use serde::{Deserialize, Serialize};

/// Maximum allowed text length for transcript and synthesize text fields (1 MB).
/// Measured in bytes (`.len()`), not Unicode characters.
pub const MAX_TEXT_LENGTH: usize = 1024 * 1024;

/// Maximum allowed detection name length (256 bytes).
pub const MAX_DETECTION_NAME_LENGTH: usize = 256;

/// Maximum allowed header size on the wire (64 KB).
pub const MAX_HEADER_SIZE: usize = 65_536;

/// Maximum allowed payload size on the wire (10 MB).
pub const MAX_PAYLOAD_SIZE: usize = 10 * 1024 * 1024;

/// Validation error for Wyoming event fields.
#[derive(Debug, thiserror::Error)]
pub enum ValidationError {
    #[error("Text field exceeds maximum length ({len} > {max})")]
    TextTooLong { len: usize, max: usize },

    #[error("AudioChunk has no audio data")]
    EmptyAudioChunk,

    #[error("Detection name must not be empty")]
    EmptyDetectionName,

    #[error("Detection name too long ({len} > {max})")]
    DetectionNameTooLong { len: usize, max: usize },

    #[error("Invalid audio parameter: {field} must be > 0, got {value}")]
    InvalidAudioParam { field: &'static str, value: u32 },

    #[error("Invalid audio width: must be 1, 2, 3, or 4, got {0}")]
    InvalidAudioWidth(u16),

    #[error("Confidence must be between 0.0 and 1.0, got {0}")]
    InvalidConfidence(f32),
}

/// All Wyoming event types.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WyomingEvent {
    /// Audio playback/recording has started.
    AudioStart(AudioStart),
    /// A chunk of audio data.
    AudioChunk(AudioChunk),
    /// Audio playback/recording has stopped.
    AudioStop(AudioStop),
    /// Speech-to-text transcript result.
    Transcript(Transcript),
    /// Request text-to-speech synthesis.
    Synthesize(Synthesize),
    /// Voice activity started (speech detected).
    VoiceStarted(VoiceStarted),
    /// Voice activity stopped (silence detected).
    VoiceStopped(VoiceStopped),
    /// Run the satellite pipeline.
    RunSatellite(RunSatellite),
    /// Run the voice pipeline.
    RunPipeline(RunPipeline),
    /// Detection event (wake word, etc).
    Detection(Detection),
    /// Informational/error event.
    Info(Info),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioStart {
    /// Sample rate in Hz (e.g., 16000)
    pub rate: u32,
    /// Number of bytes per sample (e.g., 2 for 16-bit PCM)
    pub width: u16,
    /// Number of audio channels (e.g., 1 for mono)
    pub channels: u16,
    /// Timestamp in milliseconds (optional)
    #[serde(default)]
    pub timestamp: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioChunk {
    /// Raw audio data (PCM bytes, base64-encoded in JSON)
    #[serde(with = "base64_bytes")]
    pub audio: Vec<u8>,
    /// Sample rate (must match AudioStart)
    pub rate: u32,
    /// Bytes per sample
    pub width: u16,
    /// Number of channels
    pub channels: u16,
    /// Timestamp in milliseconds (optional)
    #[serde(default)]
    pub timestamp: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioStop {
    #[serde(default)]
    pub timestamp: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transcript {
    pub text: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub confidence: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Synthesize {
    pub text: String,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceStarted {
    #[serde(default)]
    pub timestamp: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceStopped {
    #[serde(default)]
    pub timestamp: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunSatellite {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunPipeline {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub start_stage: Option<String>,
    #[serde(default)]
    pub end_stage: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Detection {
    pub name: String,
    #[serde(default)]
    pub confidence: Option<f32>,
    #[serde(default)]
    pub timestamp: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Info {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub error: Option<bool>,
}

impl WyomingEvent {
    /// Validate the event fields against protocol constraints.
    ///
    /// Returns `Ok(())` if all fields are within acceptable limits.
    pub fn validate(&self) -> Result<(), ValidationError> {
        match self {
            WyomingEvent::Transcript(t) => t.validate(),
            WyomingEvent::Synthesize(s) => s.validate(),
            WyomingEvent::AudioChunk(c) => c.validate(),
            WyomingEvent::AudioStart(a) => a.validate(),
            WyomingEvent::Detection(d) => d.validate(),
            _ => Ok(()),
        }
    }
}

impl Transcript {
    /// Validate that transcript text is within the maximum length and confidence is in range.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.text.len() > MAX_TEXT_LENGTH {
            return Err(ValidationError::TextTooLong {
                len: self.text.len(),
                max: MAX_TEXT_LENGTH,
            });
        }
        if let Some(c) = self.confidence {
            if !(0.0..=1.0).contains(&c) {
                return Err(ValidationError::InvalidConfidence(c));
            }
        }
        Ok(())
    }

    /// Create a new `Transcript` and validate it before returning.
    ///
    /// Returns `Err(ValidationError::TextTooLong)` if the text exceeds
    /// `MAX_TEXT_LENGTH`.
    pub fn new_validated(text: impl Into<String>) -> Result<Self, ValidationError> {
        let transcript = Self {
            text: text.into(),
            language: None,
            confidence: None,
        };
        transcript.validate()?;
        Ok(transcript)
    }
}

impl Synthesize {
    /// Validate that synthesize text is within the maximum length.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.text.len() > MAX_TEXT_LENGTH {
            return Err(ValidationError::TextTooLong {
                len: self.text.len(),
                max: MAX_TEXT_LENGTH,
            });
        }
        Ok(())
    }

    /// Create a new `Synthesize` and validate it before returning.
    ///
    /// Returns `Err(ValidationError::TextTooLong)` if the text exceeds
    /// `MAX_TEXT_LENGTH`.
    pub fn new_validated(text: impl Into<String>) -> Result<Self, ValidationError> {
        let synth = Self {
            text: text.into(),
            voice: None,
            language: None,
        };
        synth.validate()?;
        Ok(synth)
    }
}

/// Validate common audio parameters (rate, channels, width).
fn validate_audio_params(rate: u32, channels: u16, width: u16) -> Result<(), ValidationError> {
    if rate == 0 {
        return Err(ValidationError::InvalidAudioParam { field: "rate", value: 0 });
    }
    if channels == 0 {
        return Err(ValidationError::InvalidAudioParam { field: "channels", value: 0 });
    }
    if width == 0 || width > 4 {
        return Err(ValidationError::InvalidAudioWidth(width));
    }
    Ok(())
}

impl AudioStart {
    /// Validate audio start parameters.
    pub fn validate(&self) -> Result<(), ValidationError> {
        validate_audio_params(self.rate, self.channels, self.width)
    }

    /// Create a new `AudioStart` and validate it before returning.
    ///
    /// Returns `Err(ValidationError)` if rate is 0, channels is 0,
    /// or width is not 1-4.
    pub fn new_validated(rate: u32, width: u16, channels: u16) -> Result<Self, ValidationError> {
        let start = Self {
            rate,
            width,
            channels,
            timestamp: None,
        };
        start.validate()?;
        Ok(start)
    }
}

impl AudioChunk {
    /// Validate that audio chunk contains data and has valid parameters.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.audio.is_empty() {
            return Err(ValidationError::EmptyAudioChunk);
        }
        validate_audio_params(self.rate, self.channels, self.width)
    }

    /// Create a new `AudioChunk` and validate it before returning.
    ///
    /// Returns `Err(ValidationError)` if `data` is empty, rate is 0,
    /// channels is 0, or width is not 1-4.
    pub fn new_validated(
        data: Vec<u8>,
        rate: u32,
        width: u16,
        channels: u16,
    ) -> Result<Self, ValidationError> {
        let chunk = Self {
            audio: data,
            rate,
            width,
            channels,
            timestamp: None,
        };
        chunk.validate()?;
        Ok(chunk)
    }
}

impl Detection {
    /// Validate that detection name is not empty, within length limits, and confidence is in range.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.name.is_empty() {
            return Err(ValidationError::EmptyDetectionName);
        }
        if self.name.len() > MAX_DETECTION_NAME_LENGTH {
            return Err(ValidationError::DetectionNameTooLong {
                len: self.name.len(),
                max: MAX_DETECTION_NAME_LENGTH,
            });
        }
        if let Some(confidence) = self.confidence {
            if !(0.0..=1.0).contains(&confidence) {
                return Err(ValidationError::InvalidConfidence(confidence));
            }
        }
        Ok(())
    }

    /// Create a new `Detection` and validate it before returning.
    ///
    /// The `confidence` parameter is required here (unlike the struct field
    /// which is `Option<f32>`) because callers using a validated constructor
    /// typically have a confidence score. Pass `None` via the struct literal
    /// if you don't have one.
    ///
    /// Returns `Err(ValidationError)` if `name` is empty, exceeds length
    /// limits, or `confidence` is outside 0.0..=1.0.
    pub fn new_validated(
        name: impl Into<String>,
        confidence: f32,
    ) -> Result<Self, ValidationError> {
        let detection = Self {
            name: name.into(),
            confidence: Some(confidence),
            timestamp: None,
        };
        detection.validate()?;
        Ok(detection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_audio_chunk_serialization() {
        let chunk = AudioChunk {
            audio: vec![1, 2, 3, 4],
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: Some(100),
        };
        let event = WyomingEvent::AudioChunk(chunk);
        let json = serde_json::to_string(&event).unwrap();
        let roundtrip: WyomingEvent = serde_json::from_str(&json).unwrap();
        match roundtrip {
            WyomingEvent::AudioChunk(c) => {
                assert_eq!(c.audio, vec![1, 2, 3, 4]);
                assert_eq!(c.rate, 16000);
            }
            _ => panic!("Expected AudioChunk"),
        }
    }

    #[test]
    fn test_transcript_serialization() {
        let t = Transcript {
            text: "hello".into(),
            language: Some("en".into()),
            confidence: Some(0.99),
        };
        let event = WyomingEvent::Transcript(t);
        let json = serde_json::to_string(&event).unwrap();
        let roundtrip: WyomingEvent = serde_json::from_str(&json).unwrap();
        match roundtrip {
            WyomingEvent::Transcript(t) => assert_eq!(t.text, "hello"),
            _ => panic!("Expected Transcript"),
        }
    }

    #[test]
    fn test_synthesize_serialization() {
        let s = Synthesize {
            text: "speak this".into(),
            voice: Some("amy".into()),
            language: None,
        };
        let event = WyomingEvent::Synthesize(s);
        let json = serde_json::to_string(&event).unwrap();
        let roundtrip: WyomingEvent = serde_json::from_str(&json).unwrap();
        match roundtrip {
            WyomingEvent::Synthesize(s) => assert_eq!(s.text, "speak this"),
            _ => panic!("Expected Synthesize"),
        }
    }

    #[test]
    fn test_audio_start_construction() {
        let start = AudioStart {
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: None,
        };
        assert_eq!(start.rate, 16000);
        assert_eq!(start.width, 2);
        assert_eq!(start.channels, 1);
    }

    #[test]
    fn test_audio_stop_construction() {
        let stop = AudioStop { timestamp: Some(5000) };
        assert_eq!(stop.timestamp, Some(5000));
    }

    #[test]
    fn test_detection_serialization() {
        let d = Detection {
            name: "hey_alfred".into(),
            confidence: Some(0.95),
            timestamp: Some(1234),
        };
        let event = WyomingEvent::Detection(d);
        let json = serde_json::to_string(&event).unwrap();
        let roundtrip: WyomingEvent = serde_json::from_str(&json).unwrap();
        match roundtrip {
            WyomingEvent::Detection(d) => {
                assert_eq!(d.name, "hey_alfred");
                assert_eq!(d.confidence, Some(0.95));
            }
            _ => panic!("Expected Detection"),
        }
    }

    #[test]
    fn test_transcript_validation_ok() {
        let t = Transcript {
            text: "hello".into(),
            language: None,
            confidence: None,
        };
        assert!(t.validate().is_ok());
    }

    #[test]
    fn test_transcript_validation_too_long() {
        let t = Transcript {
            text: "x".repeat(MAX_TEXT_LENGTH + 1),
            language: None,
            confidence: None,
        };
        assert!(matches!(
            t.validate(),
            Err(ValidationError::TextTooLong { .. })
        ));
    }

    #[test]
    fn test_transcript_confidence_out_of_range() {
        let t = Transcript {
            text: "hello".into(),
            language: None,
            confidence: Some(1.5),
        };
        assert!(matches!(
            t.validate(),
            Err(ValidationError::InvalidConfidence(_))
        ));
    }

    #[test]
    fn test_transcript_confidence_valid() {
        let t = Transcript {
            text: "hello".into(),
            language: None,
            confidence: Some(0.95),
        };
        assert!(t.validate().is_ok());

        let t2 = Transcript {
            text: "hello".into(),
            language: None,
            confidence: Some(0.0),
        };
        assert!(t2.validate().is_ok());

        let t3 = Transcript {
            text: "hello".into(),
            language: None,
            confidence: Some(1.0),
        };
        assert!(t3.validate().is_ok());
    }

    #[test]
    fn test_transcript_confidence_negative() {
        let t = Transcript {
            text: "hello".into(),
            language: None,
            confidence: Some(-0.1),
        };
        assert!(t.validate().is_err());
    }

    #[test]
    fn test_transcript_validation_at_limit() {
        let t = Transcript {
            text: "x".repeat(MAX_TEXT_LENGTH),
            language: None,
            confidence: None,
        };
        assert!(t.validate().is_ok());
    }

    #[test]
    fn test_synthesize_validation_ok() {
        let s = Synthesize {
            text: "hello".into(),
            voice: None,
            language: None,
        };
        assert!(s.validate().is_ok());
    }

    #[test]
    fn test_synthesize_validation_too_long() {
        let s = Synthesize {
            text: "x".repeat(MAX_TEXT_LENGTH + 1),
            voice: None,
            language: None,
        };
        assert!(matches!(
            s.validate(),
            Err(ValidationError::TextTooLong { .. })
        ));
    }

    #[test]
    fn test_audio_chunk_validation_ok() {
        let c = AudioChunk {
            audio: vec![1, 2, 3],
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: None,
        };
        assert!(c.validate().is_ok());
    }

    #[test]
    fn test_audio_chunk_validation_empty() {
        let c = AudioChunk {
            audio: vec![],
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: None,
        };
        assert!(matches!(
            c.validate(),
            Err(ValidationError::EmptyAudioChunk)
        ));
    }

    #[test]
    fn test_detection_validation_ok() {
        let d = Detection {
            name: "hey_alfred".into(),
            confidence: None,
            timestamp: None,
        };
        assert!(d.validate().is_ok());
    }

    #[test]
    fn test_detection_validation_empty_name() {
        let d = Detection {
            name: "".into(),
            confidence: None,
            timestamp: None,
        };
        assert!(matches!(
            d.validate(),
            Err(ValidationError::EmptyDetectionName)
        ));
    }

    #[test]
    fn test_event_validation_delegates() {
        // Transcript through WyomingEvent::validate()
        let event = WyomingEvent::Transcript(Transcript {
            text: "x".repeat(MAX_TEXT_LENGTH + 1),
            language: None,
            confidence: None,
        });
        assert!(event.validate().is_err());

        // AudioStop has no validation, should be Ok
        let event = WyomingEvent::AudioStop(AudioStop { timestamp: None });
        assert!(event.validate().is_ok());

        // Info has no validation, should be Ok
        let event = WyomingEvent::Info(Info {
            text: None,
            error: None,
        });
        assert!(event.validate().is_ok());
    }

    #[test]
    fn test_special_characters_in_text_fields() {
        let t = Transcript {
            text: "Hello \u{1F600} world \n\t\r\0 \"quotes\" <xml>".into(),
            language: Some("en-\u{00E9}".into()),
            confidence: None,
        };
        assert!(t.validate().is_ok());
        let json = serde_json::to_string(&WyomingEvent::Transcript(t)).unwrap();
        let roundtrip: WyomingEvent = serde_json::from_str(&json).unwrap();
        match roundtrip {
            WyomingEvent::Transcript(t) => {
                assert!(t.text.contains('\u{1F600}'));
                assert!(t.text.contains("<xml>"));
            }
            _ => panic!("Expected Transcript"),
        }
    }

    #[test]
    fn test_special_characters_in_detection_name() {
        let d = Detection {
            name: "hey_alfred-\u{00E9}\u{00E8}".into(),
            confidence: None,
            timestamp: None,
        };
        assert!(d.validate().is_ok());
        let json = serde_json::to_string(&WyomingEvent::Detection(d)).unwrap();
        let roundtrip: WyomingEvent = serde_json::from_str(&json).unwrap();
        match roundtrip {
            WyomingEvent::Detection(d) => {
                assert!(d.name.contains('\u{00E9}'));
            }
            _ => panic!("Expected Detection"),
        }
    }

    // ---- Detection name length tests (L3) ----

    #[test]
    fn test_detection_name_at_limit() {
        let d = Detection {
            name: "x".repeat(MAX_DETECTION_NAME_LENGTH),
            confidence: None,
            timestamp: None,
        };
        assert!(d.validate().is_ok());
    }

    #[test]
    fn test_detection_name_over_limit() {
        let d = Detection {
            name: "x".repeat(MAX_DETECTION_NAME_LENGTH + 1),
            confidence: None,
            timestamp: None,
        };
        assert!(matches!(
            d.validate(),
            Err(ValidationError::DetectionNameTooLong { .. })
        ));
    }

    // ---- AudioStart validation tests (L9) ----

    #[test]
    fn test_audio_start_validation_ok() {
        let a = AudioStart {
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: None,
        };
        assert!(a.validate().is_ok());
    }

    #[test]
    fn test_audio_start_validation_zero_rate() {
        let a = AudioStart {
            rate: 0,
            width: 2,
            channels: 1,
            timestamp: None,
        };
        assert!(matches!(
            a.validate(),
            Err(ValidationError::InvalidAudioParam { field: "rate", value: 0 })
        ));
    }

    #[test]
    fn test_audio_start_validation_zero_channels() {
        let a = AudioStart {
            rate: 16000,
            width: 2,
            channels: 0,
            timestamp: None,
        };
        assert!(matches!(
            a.validate(),
            Err(ValidationError::InvalidAudioParam { field: "channels", value: 0 })
        ));
    }

    #[test]
    fn test_audio_start_validation_invalid_width_zero() {
        let a = AudioStart {
            rate: 16000,
            width: 0,
            channels: 1,
            timestamp: None,
        };
        assert!(matches!(
            a.validate(),
            Err(ValidationError::InvalidAudioWidth(0))
        ));
    }

    #[test]
    fn test_audio_start_validation_invalid_width_five() {
        let a = AudioStart {
            rate: 16000,
            width: 5,
            channels: 1,
            timestamp: None,
        };
        assert!(matches!(
            a.validate(),
            Err(ValidationError::InvalidAudioWidth(5))
        ));
    }

    #[test]
    fn test_audio_start_validation_valid_widths() {
        for w in 1..=4 {
            let a = AudioStart {
                rate: 16000,
                width: w,
                channels: 1,
                timestamp: None,
            };
            assert!(a.validate().is_ok(), "Width {} should be valid", w);
        }
    }

    #[test]
    fn test_audio_chunk_validation_zero_rate() {
        let c = AudioChunk {
            audio: vec![1, 2, 3],
            rate: 0,
            width: 2,
            channels: 1,
            timestamp: None,
        };
        assert!(matches!(
            c.validate(),
            Err(ValidationError::InvalidAudioParam { field: "rate", value: 0 })
        ));
    }

    #[test]
    fn test_audio_chunk_validation_zero_channels() {
        let c = AudioChunk {
            audio: vec![1, 2, 3],
            rate: 16000,
            width: 2,
            channels: 0,
            timestamp: None,
        };
        assert!(matches!(
            c.validate(),
            Err(ValidationError::InvalidAudioParam { field: "channels", value: 0 })
        ));
    }

    #[test]
    fn test_audio_chunk_validation_invalid_width() {
        let c = AudioChunk {
            audio: vec![1, 2, 3],
            rate: 16000,
            width: 5,
            channels: 1,
            timestamp: None,
        };
        assert!(matches!(
            c.validate(),
            Err(ValidationError::InvalidAudioWidth(5))
        ));
    }

    #[test]
    fn test_audio_start_event_validation_delegates() {
        let event = WyomingEvent::AudioStart(AudioStart {
            rate: 0,
            width: 2,
            channels: 1,
            timestamp: None,
        });
        assert!(event.validate().is_err());

        let event = WyomingEvent::AudioStart(AudioStart {
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: None,
        });
        assert!(event.validate().is_ok());
    }

    // ---- Detection confidence validation tests (P3.9) ----

    #[test]
    fn test_detection_validation_confidence_out_of_range() {
        let d = Detection {
            name: "test".into(),
            confidence: Some(1.5),
            timestamp: None,
        };
        assert!(matches!(
            d.validate(),
            Err(ValidationError::InvalidConfidence(_))
        ));
    }

    #[test]
    fn test_detection_validation_confidence_negative() {
        let d = Detection {
            name: "test".into(),
            confidence: Some(-0.1),
            timestamp: None,
        };
        assert!(d.validate().is_err());
    }

    #[test]
    fn test_detection_validation_confidence_valid_boundary() {
        let d1 = Detection { name: "test".into(), confidence: Some(0.0), timestamp: None };
        assert!(d1.validate().is_ok());
        let d2 = Detection { name: "test".into(), confidence: Some(1.0), timestamp: None };
        assert!(d2.validate().is_ok());
    }

    // ---- Validated constructor tests (P5.8) ----

    #[test]
    fn test_audio_chunk_new_validated_ok() {
        let chunk = AudioChunk::new_validated(vec![1, 2, 3, 4], 16000, 2, 1).unwrap();
        assert_eq!(chunk.audio, vec![1, 2, 3, 4]);
        assert_eq!(chunk.rate, 16000);
        assert_eq!(chunk.width, 2);
        assert_eq!(chunk.channels, 1);
        assert!(chunk.timestamp.is_none());
    }

    #[test]
    fn test_audio_chunk_new_validated_empty_data() {
        let result = AudioChunk::new_validated(vec![], 16000, 2, 1);
        assert!(matches!(result, Err(ValidationError::EmptyAudioChunk)));
    }

    #[test]
    fn test_audio_chunk_new_validated_zero_rate() {
        let result = AudioChunk::new_validated(vec![1, 2], 0, 2, 1);
        assert!(matches!(
            result,
            Err(ValidationError::InvalidAudioParam { field: "rate", value: 0 })
        ));
    }

    #[test]
    fn test_audio_chunk_new_validated_invalid_width() {
        let result = AudioChunk::new_validated(vec![1, 2], 16000, 5, 1);
        assert!(matches!(result, Err(ValidationError::InvalidAudioWidth(5))));
    }

    #[test]
    fn test_audio_start_new_validated_ok() {
        let start = AudioStart::new_validated(16000, 2, 1).unwrap();
        assert_eq!(start.rate, 16000);
        assert_eq!(start.width, 2);
        assert_eq!(start.channels, 1);
        assert!(start.timestamp.is_none());
    }

    #[test]
    fn test_audio_start_new_validated_zero_rate() {
        let result = AudioStart::new_validated(0, 2, 1);
        assert!(matches!(
            result,
            Err(ValidationError::InvalidAudioParam { field: "rate", value: 0 })
        ));
    }

    #[test]
    fn test_audio_start_new_validated_zero_channels() {
        let result = AudioStart::new_validated(16000, 2, 0);
        assert!(matches!(
            result,
            Err(ValidationError::InvalidAudioParam { field: "channels", value: 0 })
        ));
    }

    #[test]
    fn test_audio_start_new_validated_invalid_width() {
        let result = AudioStart::new_validated(16000, 0, 1);
        assert!(matches!(result, Err(ValidationError::InvalidAudioWidth(0))));
    }

    #[test]
    fn test_detection_new_validated_ok() {
        let det = Detection::new_validated("hey_alfred", 0.95).unwrap();
        assert_eq!(det.name, "hey_alfred");
        assert_eq!(det.confidence, Some(0.95));
        assert!(det.timestamp.is_none());
    }

    #[test]
    fn test_detection_new_validated_empty_name() {
        let result = Detection::new_validated("", 0.5);
        assert!(matches!(result, Err(ValidationError::EmptyDetectionName)));
    }

    #[test]
    fn test_detection_new_validated_name_too_long() {
        let result = Detection::new_validated("x".repeat(MAX_DETECTION_NAME_LENGTH + 1), 0.5);
        assert!(matches!(
            result,
            Err(ValidationError::DetectionNameTooLong { .. })
        ));
    }

    #[test]
    fn test_detection_new_validated_confidence_out_of_range() {
        let result = Detection::new_validated("test", 1.5);
        assert!(matches!(result, Err(ValidationError::InvalidConfidence(_))));
    }

    #[test]
    fn test_detection_new_validated_confidence_negative() {
        let result = Detection::new_validated("test", -0.1);
        assert!(matches!(result, Err(ValidationError::InvalidConfidence(_))));
    }

    #[test]
    fn test_detection_new_validated_confidence_boundaries() {
        assert!(Detection::new_validated("test", 0.0).is_ok());
        assert!(Detection::new_validated("test", 1.0).is_ok());
    }

    #[test]
    fn test_transcript_new_validated_ok() {
        let t = Transcript::new_validated("hello world").unwrap();
        assert_eq!(t.text, "hello world");
        assert!(t.language.is_none());
        assert!(t.confidence.is_none());
    }

    #[test]
    fn test_transcript_new_validated_too_long() {
        let result = Transcript::new_validated("x".repeat(MAX_TEXT_LENGTH + 1));
        assert!(matches!(
            result,
            Err(ValidationError::TextTooLong { .. })
        ));
    }

    #[test]
    fn test_transcript_new_validated_at_limit() {
        let t = Transcript::new_validated("x".repeat(MAX_TEXT_LENGTH));
        assert!(t.is_ok());
    }

    #[test]
    fn test_synthesize_new_validated_ok() {
        let s = Synthesize::new_validated("speak this").unwrap();
        assert_eq!(s.text, "speak this");
        assert!(s.voice.is_none());
        assert!(s.language.is_none());
    }

    #[test]
    fn test_synthesize_new_validated_too_long() {
        let result = Synthesize::new_validated("x".repeat(MAX_TEXT_LENGTH + 1));
        assert!(matches!(
            result,
            Err(ValidationError::TextTooLong { .. })
        ));
    }

    #[test]
    fn test_synthesize_new_validated_at_limit() {
        let s = Synthesize::new_validated("x".repeat(MAX_TEXT_LENGTH));
        assert!(s.is_ok());
    }
}

/// Base64 encoding/decoding for binary audio data in JSON.
mod base64_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        use base64::Engine;
        serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        use base64::Engine;
        let s = String::deserialize(deserializer)?;
        base64::engine::general_purpose::STANDARD
            .decode(&s)
            .map_err(serde::de::Error::custom)
    }
}
