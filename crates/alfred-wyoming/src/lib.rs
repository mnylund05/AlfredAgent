pub mod protocol;
pub mod types;

#[cfg(test)]
mod tests {
    #[test]
    fn test_types_reexported() {
        let _event = crate::types::WyomingEvent::Info(crate::types::Info {
            text: Some("test".into()),
            error: None,
        });
    }
}
