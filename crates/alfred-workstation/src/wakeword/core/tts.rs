/// Piper TTS integration for synthetic sample generation.
///
/// Ported from `alfred-wake-word/backend/app/core/tts.py`.
use std::path::Path;

use reqwest::Client;
use tracing::{debug, warn};

/// Piper TTS client.
pub struct PiperTts {
    client: Client,
    http_url: Option<String>,
}

impl PiperTts {
    pub fn new(http_url: Option<String>) -> Self {
        // Validate URL scheme if provided (defense-in-depth against misconfiguration)
        let validated_url = http_url.filter(|url| {
            let trimmed = url.trim();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                true
            } else {
                warn!(url = %trimmed, "Ignoring TTS URL with invalid scheme (must be http:// or https://)");
                false
            }
        });
        Self {
            client: Client::new(),
            http_url: validated_url,
        }
    }

    /// Load availability check timeout from env (default 5s).
    fn availability_timeout() -> std::time::Duration {
        let secs = std::env::var("ALFRED_TTS_AVAILABILITY_TIMEOUT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5u64);
        std::time::Duration::from_secs(secs)
    }

    /// Load synthesis timeout from env (default 30s).
    fn synthesis_timeout() -> std::time::Duration {
        let secs = std::env::var("ALFRED_TTS_SYNTHESIS_TIMEOUT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30u64);
        std::time::Duration::from_secs(secs)
    }

    /// Check if TTS is available.
    pub async fn is_available(&self) -> bool {
        if let Some(ref url) = self.http_url {
            self.client
                .get(format!("{url}/api/voices"))
                .timeout(Self::availability_timeout())
                .send()
                .await
                .is_ok()
        } else {
            false
        }
    }

    /// Synthesize text to a WAV file.
    pub async fn synthesize(
        &self,
        text: &str,
        output_path: &Path,
        speaker_id: Option<i32>,
        length_scale: Option<f64>,
    ) -> Result<bool, String> {
        let url = self
            .http_url
            .as_ref()
            .ok_or("No TTS URL configured")?;

        let mut params = vec![("text", text.to_string())];
        if let Some(sid) = speaker_id {
            params.push(("speaker_id", sid.to_string()));
        }
        if let Some(ls) = length_scale {
            params.push(("length_scale", ls.to_string()));
        }

        let response = self
            .client
            .post(format!("{url}/api/tts"))
            .form(&params)
            .timeout(Self::synthesis_timeout())
            .send()
            .await
            .map_err(|e| e.to_string())?;

        if !response.status().is_success() {
            warn!(status = %response.status(), "TTS request failed");
            return Ok(false);
        }

        let bytes = response.bytes().await.map_err(|e| e.to_string())?;
        std::fs::write(output_path, &bytes).map_err(|e| e.to_string())?;

        debug!(?output_path, "TTS audio saved");
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_piper_tts_new_with_url() {
        let tts = PiperTts::new(Some("http://localhost:5000".to_string()));
        assert!(tts.http_url.is_some());
        assert_eq!(tts.http_url.as_deref(), Some("http://localhost:5000"));
    }

    #[test]
    fn test_piper_tts_new_without_url() {
        let tts = PiperTts::new(None);
        assert!(tts.http_url.is_none());
    }

    #[tokio::test]
    async fn test_piper_tts_unavailable_when_no_url() {
        let tts = PiperTts::new(None);
        assert!(
            !tts.is_available().await,
            "TTS without URL should not be available"
        );
    }

    #[test]
    fn test_piper_tts_rejects_invalid_scheme() {
        let tts = PiperTts::new(Some("ftp://malicious.server".to_string()));
        assert!(tts.http_url.is_none(), "ftp:// scheme should be rejected");

        let tts = PiperTts::new(Some("file:///etc/passwd".to_string()));
        assert!(tts.http_url.is_none(), "file:// scheme should be rejected");

        let tts = PiperTts::new(Some("gopher://old.server".to_string()));
        assert!(tts.http_url.is_none(), "gopher:// scheme should be rejected");
    }

    #[test]
    fn test_piper_tts_accepts_http_and_https() {
        let tts = PiperTts::new(Some("http://192.168.8.31:5000".to_string()));
        assert_eq!(tts.http_url.as_deref(), Some("http://192.168.8.31:5000"));

        let tts = PiperTts::new(Some("https://tts.local:5000".to_string()));
        assert_eq!(tts.http_url.as_deref(), Some("https://tts.local:5000"));
    }
}
