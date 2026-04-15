pub mod wakeword;
pub mod vad;
pub mod audio;
pub mod transport;

use std::sync::Arc;

use tokio::sync::{broadcast, mpsc};
use tracing::info;

/// Start all satellite role tasks.
pub async fn run(shutdown: broadcast::Receiver<()>, session: Arc<zenoh::Session>, config: crate::SatelliteConfig) -> anyhow::Result<()> {
    info!("Starting satellite role tasks...");

    let (shutdown_tx, _) = broadcast::channel::<()>(16);

    // Audio broadcast: audio capture → wakeword + VAD
    let (audio_tx, _) = broadcast::channel::<audio::AudioFrame>(2048);

    // Wakeword → transport: detection events
    let (wakeword_tx, wakeword_rx) = mpsc::channel::<wakeword::WakeWordDetection>(64);

    // VAD → transport: completed utterances (raw audio)
    let (utterance_tx, utterance_rx) = mpsc::channel::<Vec<i16>>(16);

    // Transport → audio: TTS playback
    let (playback_tx, mut playback_rx) = mpsc::channel::<Vec<i16>>(16);

    // Build sub-task configs from the satellite config
    let audio_config = audio::AudioConfig {
        sample_rate: config.audio.sample_rate,
        channels: config.audio.channels,
        chunk_size: config.audio.chunk_size as usize,
        noise_gate_threshold: config.audio.noise_gate_threshold as f32,
        device: config.audio.device.clone(),
        max_retries: config.audio.max_retries,
        initial_backoff_secs: config.audio.initial_backoff_secs,
    };
    let wakeword_config = wakeword::WakeWordConfig {
        model_path: std::path::PathBuf::from(&config.wakeword.model_path),
        threshold: config.wakeword.threshold as f32,
        trigger_count: config.wakeword.trigger_count,
        refractory_frames: config.wakeword.refractory_frames,
    };
    let vad_config = vad::VadConfig {
        min_speech_frames: config.vad.min_speech_frames,
        max_silence_frames: config.vad.max_silence_frames,
        energy_threshold: config.vad.energy_threshold as f32,
        frame_size: config.vad.frame_size as usize,
        max_buffer_samples: config.vad.max_buffer_seconds as usize * 16000,
    };

    let audio_tx_clone = audio_tx.clone();
    let audio_shutdown = shutdown_tx.subscribe();
    let audio_handle = tokio::spawn(async move {
        if let Err(e) = audio::run(audio_tx_clone, audio_shutdown, audio_config).await {
            tracing::error!(error = %e, "Audio capture failed");
        }
    });
    let wakeword_handle = tokio::spawn(wakeword::run(audio_tx.subscribe(), wakeword_tx, shutdown_tx.subscribe(), wakeword_config));
    let vad_handle = tokio::spawn(vad::run(audio_tx.subscribe(), utterance_tx, shutdown_tx.subscribe(), vad_config));
    let transport_handle = tokio::spawn(transport::run(session, wakeword_rx, utterance_rx, playback_tx, shutdown_tx.subscribe()));

    // Audio playback task: receives TTS audio samples and plays via ALSA
    let playback_handle = tokio::spawn({
        let device = config.audio.device.clone();
        let sample_rate = config.audio.sample_rate;
        async move {
            while let Some(samples) = playback_rx.recv().await {
                info!(samples = samples.len(), "Playing TTS audio");
                let raw_bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
                match tokio::process::Command::new("aplay")
                    .args([
                        "-D", &device,
                        "-f", "S16_LE",
                        "-r", &sample_rate.to_string(),
                        "-c", "1",
                        "-t", "raw",
                    ])
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    Ok(mut child) => {
                        if let Some(mut stdin) = child.stdin.take() {
                            use tokio::io::AsyncWriteExt;
                            if let Err(e) = stdin.write_all(&raw_bytes).await {
                                tracing::warn!(error = %e, "Failed to write audio to aplay");
                            }
                            drop(stdin);
                        }
                        if let Err(e) = child.wait().await {
                            tracing::warn!(error = %e, "aplay process error");
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "Failed to start aplay for TTS playback");
                    }
                }
            }
            info!("Playback task stopped");
        }
    });

    // Wait for external shutdown
    let mut shutdown = shutdown;
    let _ = shutdown.recv().await;
    info!("Satellite role shutting down...");
    let _ = shutdown_tx.send(());

    let _ = tokio::join!(audio_handle, vad_handle, wakeword_handle, transport_handle, playback_handle);

    info!("Satellite role stopped");
    Ok(())
}
