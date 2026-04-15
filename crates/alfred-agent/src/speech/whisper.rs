// Whisper STT integration.
//
// Connects to the Whisper server (wyoming-whisper-hailo or standard whisper)
// using the Wyoming protocol for speech-to-text.

use std::sync::Arc;

use tokio::io::BufReader;
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc};
use tracing::{error, info, warn};

use super::metrics::SpeechMetrics;

use alfred_wyoming::protocol::{read_event_buffered, write_event};
use alfred_wyoming::types::{AudioChunk, AudioStart, AudioStop, WyomingEvent};

use super::WhisperRequest;
use super::pipeline::PipelineEvent;

/// Whisper server configuration.
pub struct WhisperConfig {
    pub host: String,
    pub port: u16,
}

impl Default for WhisperConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 10300,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_whisper_config_default() {
        let config = WhisperConfig::default();
        assert_eq!(config.host, "127.0.0.1");
        assert_eq!(config.port, 10300);
    }

    #[test]
    fn test_whisper_config_addr_format() {
        let config = WhisperConfig::default();
        let addr = format!("{}:{}", config.host, config.port);
        assert_eq!(addr, "127.0.0.1:10300");
    }
}

/// Run the Whisper STT service.
///
/// Connects to the Whisper Wyoming server and processes audio-to-text requests.
/// Audio arrives via mpsc channel from the pipeline task.
/// Transcripts are returned via the reply channel.
pub async fn run(mut rx: mpsc::Receiver<WhisperRequest>, mut shutdown: broadcast::Receiver<()>, config: WhisperConfig, metrics: Arc<SpeechMetrics>) {
    info!("Whisper STT task started");

    let addr = format!("{}:{}", config.host, config.port);

    // Try initial connection to verify Whisper is available
    match TcpStream::connect(&addr).await {
        Ok(_) => info!(addr, "Whisper server reachable"),
        Err(e) => warn!(addr, error = %e, "Whisper server not reachable, will retry on requests"),
    }

    loop {
        tokio::select! {
            Some(req) = rx.recv() => {
                let start = std::time::Instant::now();
                match transcribe(&req.audio, 16000).await {
                    Ok(text) => {
                        let elapsed = start.elapsed().as_secs_f64();
                        metrics.stt_requests.with_label_values(&["ok"]).inc();
                        metrics.stt_duration.with_label_values(&["whisper"]).observe(elapsed);
                        let event = PipelineEvent::Transcript {
                            text,
                            satellite: req.satellite,
                        };
                        if req.reply.send(event).await.is_err() {
                            warn!("Pipeline event channel closed");
                        }
                    }
                    Err(e) => {
                        metrics.stt_requests.with_label_values(&["error"]).inc();
                        error!(error = %e, "Whisper transcription failed");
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
                info!("Whisper STT task shutting down");
                break;
            }
        }
    }

    info!("Whisper STT task stopped");
}

/// Transcribe audio using the Whisper server.
/// This is a standalone function that can be called from the pipeline.
///
/// Connects via TCP and exchanges Wyoming protocol events:
/// 1. Send AudioStart (rate, width=2, channels=1)
/// 2. Send AudioChunk with raw PCM bytes (i16 little-endian)
/// 3. Send AudioStop
/// 4. Read Transcript response
pub async fn transcribe(audio: &[i16], sample_rate: u32) -> Result<String, anyhow::Error> {
    let config = WhisperConfig::default();
    let addr = format!("{}:{}", config.host, config.port);

    let stream = TcpStream::connect(&addr).await?;
    let (reader, mut writer) = tokio::io::split(stream);
    let mut buf_reader = BufReader::new(reader);

    // 1. Send AudioStart event
    let audio_start = WyomingEvent::AudioStart(AudioStart {
        rate: sample_rate,
        width: 2,
        channels: 1,
        timestamp: None,
    });
    write_event(&mut writer, &audio_start).await?;

    // 2. Send AudioChunk event with PCM data (i16 samples as little-endian bytes)
    let raw_bytes: Vec<u8> = audio
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect();
    let audio_chunk = WyomingEvent::AudioChunk(AudioChunk {
        audio: raw_bytes,
        rate: sample_rate,
        width: 2,
        channels: 1,
        timestamp: None,
    });
    write_event(&mut writer, &audio_chunk).await?;

    // 3. Send AudioStop event
    let audio_stop = WyomingEvent::AudioStop(AudioStop { timestamp: None });
    write_event(&mut writer, &audio_stop).await?;

    // 4. Read response - expect a Transcript event
    let response = read_event_buffered(&mut buf_reader)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Whisper server closed connection without response"))?;

    match response {
        WyomingEvent::Transcript(t) => Ok(t.text),
        other => Err(anyhow::anyhow!(
            "Unexpected Wyoming event from Whisper: {:?}",
            other
        )),
    }
}

#[cfg(test)]
mod wyoming_tests {
    use super::*;

    #[test]
    fn test_i16_to_le_bytes_conversion() {
        // Verify the sample-to-bytes conversion used in transcribe()
        let samples: Vec<i16> = vec![0, 1, -1, i16::MAX, i16::MIN];
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(bytes.len(), samples.len() * 2);
        // 0 -> [0x00, 0x00]
        assert_eq!(bytes[0], 0x00);
        assert_eq!(bytes[1], 0x00);
        // 1 -> [0x01, 0x00]
        assert_eq!(bytes[2], 0x01);
        assert_eq!(bytes[3], 0x00);
        // -1 -> [0xFF, 0xFF]
        assert_eq!(bytes[4], 0xFF);
        assert_eq!(bytes[5], 0xFF);
        // i16::MAX (32767) -> [0xFF, 0x7F]
        assert_eq!(bytes[6], 0xFF);
        assert_eq!(bytes[7], 0x7F);
        // i16::MIN (-32768) -> [0x00, 0x80]
        assert_eq!(bytes[8], 0x00);
        assert_eq!(bytes[9], 0x80);
    }

    #[test]
    fn test_audio_start_event_construction() {
        let event = WyomingEvent::AudioStart(AudioStart {
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: None,
        });
        match event {
            WyomingEvent::AudioStart(a) => {
                assert_eq!(a.rate, 16000);
                assert_eq!(a.width, 2);
                assert_eq!(a.channels, 1);
            }
            _ => panic!("Expected AudioStart"),
        }
    }

    #[test]
    fn test_audio_chunk_from_samples() {
        let samples = vec![100i16, -200, 300];
        let raw_bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let chunk = AudioChunk {
            audio: raw_bytes.clone(),
            rate: 16000,
            width: 2,
            channels: 1,
            timestamp: None,
        };
        assert_eq!(chunk.audio.len(), 6);
        // Verify roundtrip: bytes back to i16
        let recovered: Vec<i16> = chunk
            .audio
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(recovered, samples);
    }

    #[test]
    fn test_empty_audio_produces_empty_bytes() {
        let samples: Vec<i16> = vec![];
        let raw_bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        assert!(raw_bytes.is_empty());
    }
}
