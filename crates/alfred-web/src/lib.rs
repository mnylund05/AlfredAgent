pub mod auth;
pub mod cors;
pub mod error;
pub mod health;
pub mod spa;
pub mod websocket;

#[cfg(test)]
mod tests {
    #[test]
    fn test_module_reexports() {
        // Verify key types are importable from submodules
        let _err = crate::error::AppError::not_found("test");
        let _mgr = crate::websocket::ConnectionManager::new();
    }
}
