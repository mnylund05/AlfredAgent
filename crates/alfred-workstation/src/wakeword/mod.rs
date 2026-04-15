pub mod api;
pub mod core;

#[cfg(test)]
mod tests {
    #[test]
    fn test_core_and_api_modules_exist() {
        // Smoke test: verify that both sub-modules are accessible.
        // If this compiles and runs, the module tree is wired correctly.
        // Access a type from core to prove the module is reachable.
        let _cfg = crate::WakewordValidationConfig::default();
        // The api module is verified by its own tests; compilation proves it exists.
    }
}
