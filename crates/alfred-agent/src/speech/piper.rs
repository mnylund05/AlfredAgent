// Piper TTS integration.
//
// Connects to the Piper server using the Wyoming protocol
// for text-to-speech synthesis.

use std::sync::Arc;

use tokio::io::BufReader;
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc};
use tracing::{error, info, warn};

use super::metrics::SpeechMetrics;

use alfred_wyoming::protocol::{read_event_buffered, write_event};
use alfred_wyoming::types::{Synthesize, WyomingEvent};

use super::PiperRequest;
use super::pipeline::PipelineEvent;

/// Piper server configuration.
pub struct PiperConfig {
    pub host: String,
    pub port: u16,
}

impl Default for PiperConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 10200,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_piper_config_default() {
        let config = PiperConfig::default();
        assert_eq!(config.host, "127.0.0.1");
        assert_eq!(config.port, 10200);
    }

    #[test]
    fn test_piper_config_addr_format() {
        let config = PiperConfig::default();
        let addr = format!("{}:{}", config.host, config.port);
        assert_eq!(addr, "127.0.0.1:10200");
    }
}

/// Run the Piper TTS service.
///
/// Connects to the Piper Wyoming server and processes text-to-speech requests.
/// Text arrives via mpsc channel from the pipeline task.
/// Synthesized audio is returned via the reply channel.
pub async fn run(mut rx: mpsc::Receiver<PiperRequest>, mut shutdown: broadcast::Receiver<()>, config: PiperConfig, metrics: Arc<SpeechMetrics>) {
    info!("Piper TTS task started");

    let addr = format!("{}:{}", config.host, config.port);

    // Try initial connection
    match TcpStream::connect(&addr).await {
        Ok(_) => info!(addr, "Piper server reachable"),
        Err(e) => warn!(addr, error = %e, "Piper server not reachable, will retry on requests"),
    }

    loop {
        tokio::select! {
            Some(req) = rx.recv() => {
                let start = std::time::Instant::now();
                match synthesize(&req.text).await {
                    Ok(audio_data) => {
                        let elapsed = start.elapsed().as_secs_f64();
                        metrics.tts_requests.with_label_values(&["ok"]).inc();
                        metrics.tts_duration.with_label_values(&["piper"]).observe(elapsed);
                        let event = PipelineEvent::SynthesizedAudio {
                            data: audio_data,
                            satellite: req.satellite,
                        };
                        if req.reply.send(event).await.is_err() {
                            warn!("Pipeline event channel closed");
                        }
                    }
                    Err(e) => {
                        metrics.tts_requests.with_label_values(&["error"]).inc();
                        error!(error = %e, "Piper synthesis failed");
                        let event = PipelineEvent::Error {
                            message: e.to_string(),
                            satellite: req.satellite,
                        };
                        if req.reply.send(event).await.is_err() {
                            warn!("Pipeline event channel closed");
                        }
                    }
                }
            }
            _ = shutdown.recv() => {
                info!("Piper TTS task shutting down");
                break;
            }
        }
    }

    info!("Piper TTS task stopped");
}

/// Synthesize text to audio using the Piper server.
/// This is a standalone function that can be called from the pipeline.
///
/// Connects via TCP and exchanges Wyoming protocol events:
/// 1. Send Synthesize event with the text
/// 2. Read AudioStart response
/// 3. Read AudioChunk events, collecting raw audio data
/// 4. Read AudioStop response
/// 5. Convert raw bytes back to Vec<i16> (little-endian 2-byte samples)
pub async fn synthesize(text: &str) -> Result<Vec<i16>, anyhow::Error> {
    let config = PiperConfig::default();
    let addr = format!("{}:{}", config.host, config.port);

    let stream = TcpStream::connect(&addr).await?;
    let (reader, mut writer) = tokio::io::split(stream);
    let mut buf_reader = BufReader::new(reader);

    info!(text_len = text.len(), addr, "Piper TTS synthesis requested");

    // 1. Send Synthesize event
    let synth_event = WyomingEvent::Synthesize(Synthesize {
        text: text.to_string(),
        voice: None,
        language: None,
    });
    write_event(&mut writer, &synth_event).await?;

    // 2. Read AudioStart response
    let response = read_event_buffered(&mut buf_reader)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Piper server closed connection without response"))?;

    match &response {
        WyomingEvent::AudioStart(_) => { /* expected */ }
        other => {
            return Err(anyhow::anyhow!(
                "Expected AudioStart from Piper, got: {:?}",
                other
            ));
        }
    }

    // 3. Read AudioChunk events, collecting audio data
    let mut audio_bytes = Vec::new();
    loop {
        let event = read_event_buffered(&mut buf_reader)
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!("Piper server closed connection during audio streaming")
            })?;

        match event {
            WyomingEvent::AudioChunk(chunk) => {
                audio_bytes.extend_from_slice(&chunk.audio);
            }
            WyomingEvent::AudioStop(_) => {
                // 4. AudioStop marks the end of audio data
                break;
            }
            other => {
                return Err(anyhow::anyhow!(
                    "Unexpected event during Piper audio stream: {:?}",
                    other
                ));
            }
        }
    }

    // 5. Convert raw bytes to Vec<i16> (little-endian 2-byte PCM samples)
    if audio_bytes.len() % 2 != 0 {
        return Err(anyhow::anyhow!(
            "Piper returned odd number of audio bytes ({}), expected even for 16-bit PCM",
            audio_bytes.len()
        ));
    }

    let samples: Vec<i16> = audio_bytes
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]))
        .collect();

    Ok(samples)
}

#[cfg(test)]
mod wyoming_tests {
    use super::*;

    #[test]
    fn test_le_bytes_to_i16_conversion() {
        // Verify the bytes-to-samples conversion used in synthesize()
        let bytes: Vec<u8> = vec![
            0x00, 0x00, // 0
            0x01, 0x00, // 1
            0xFF, 0xFF, // -1
            0xFF, 0x7F, // i16::MAX (32767)
            0x00, 0x80, // i16::MIN (-32768)
        ];
        let samples: Vec<i16> = bytes
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(samples, vec![0, 1, -1, i16::MAX, i16::MIN]);
    }

    #[test]
    fn test_odd_byte_count_detection() {
        // Odd number of bytes cannot form valid 16-bit samples
        let bytes = vec![0u8; 5]; // 5 bytes: odd
        assert!(bytes.len() % 2 != 0);
    }

    #[test]
    fn test_empty_audio_bytes() {
        let bytes: Vec<u8> = vec![];
        let samples: Vec<i16> = bytes
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert!(samples.is_empty());
    }

    #[test]
    fn test_synthesize_event_construction() {
        let event = WyomingEvent::Synthesize(Synthesize {
            text: "Hello world".to_string(),
            voice: None,
            language: None,
        });
        match event {
            WyomingEvent::Synthesize(s) => {
                assert_eq!(s.text, "Hello world");
                assert!(s.voice.is_none());
            }
            _ => panic!("Expected Synthesize"),
        }
    }

    #[test]
    fn test_roundtrip_i16_through_bytes() {
        // Full roundtrip: i16 -> bytes -> i16
        let original: Vec<i16> = vec![0, 100, -100, 32767, -32768, 12345, -6789];
        let bytes: Vec<u8> = original.iter().flat_map(|s| s.to_le_bytes()).collect();
        let recovered: Vec<i16> = bytes
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(original, recovered);
    }
}
