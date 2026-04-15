pub mod samples;
pub mod training;
pub mod library;
pub mod deployment;
pub mod generation;

#[cfg(test)]
mod tests {
    #[test]
    fn test_api_modules_exist() {
        // Smoke test: verify that all API sub-modules are accessible.
        // If this compiles, all five sub-modules are wired correctly.
        let _ = super::samples::routes;
        let _ = super::training::routes;
        let _ = super::library::routes;
        let _ = super::deployment::routes;
    }
}