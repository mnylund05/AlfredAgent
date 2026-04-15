// Hailo NPU inference stub.
//
// Feature-gated behind `hailo`. When the HailoRT SDK is available,
// this module will provide inference through the Hailo-10H NPU.
// For now, it returns a stub error indicating the SDK is not yet linked.

use tracing::warn;

/// Run inference on the Hailo NPU.
///
/// This is a placeholder for future HailoRT SDK integration.
/// The actual implementation will use the HailoRT C API bindings.
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_infer_returns_stub_error() {
        let result = infer("test_model", &[1.0, 2.0, 3.0]).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not yet implemented"));
    }
}

pub async fn infer(model: &str, input: &[f32]) -> Result<Vec<f32>, String> {
    warn!(
        model,
        input_len = input.len(),
        "Hailo NPU inference called but HailoRT SDK not yet linked"
    );
    Err(format!(
        "Hailo NPU inference not yet implemented for model '{model}'. \
         HailoRT SDK integration pending."
    ))
}
