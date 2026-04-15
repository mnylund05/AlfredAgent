/// Convert raw little-endian bytes to i16 audio samples.
pub fn bytes_to_i16_samples(bytes: &[u8]) -> Vec<i16> {
    bytes
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bytes_to_i16_samples_basic() {
        let bytes: Vec<u8> = vec![
            0x00, 0x00, // 0
            0x01, 0x00, // 1
            0xFF, 0xFF, // -1
            0xFF, 0x7F, // i16::MAX (32767)
            0x00, 0x80, // i16::MIN (-32768)
        ];
        let samples = bytes_to_i16_samples(&bytes);
        assert_eq!(samples, vec![0, 1, -1, i16::MAX, i16::MIN]);
    }

    #[test]
    fn test_bytes_to_i16_samples_empty() {
        let samples = bytes_to_i16_samples(&[]);
        assert!(samples.is_empty());
    }

    #[test]
    fn test_bytes_to_i16_samples_odd_byte_ignored() {
        // chunks_exact(2) discards trailing odd byte
        let bytes = vec![0x01, 0x00, 0xFF];
        let samples = bytes_to_i16_samples(&bytes);
        assert_eq!(samples, vec![1]);
    }

    #[test]
    fn test_roundtrip_i16_through_bytes() {
        let original: Vec<i16> = vec![0, 100, -100, 32767, -32768, 12345, -6789];
        let bytes: Vec<u8> = original.iter().flat_map(|s| s.to_le_bytes()).collect();
        let recovered = bytes_to_i16_samples(&bytes);
        assert_eq!(original, recovered);
    }
}
