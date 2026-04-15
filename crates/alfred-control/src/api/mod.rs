pub mod cluster;
pub mod services;
pub mod events;

#[cfg(test)]
mod tests {
    use crate::AppState;
    use axum::Router;

    #[test]
    fn test_api_modules_accessible() {
        // Verify each submodule's routes() function is accessible and compiles
        let _cluster_routes = super::cluster::routes;
        let _services_routes = super::services::routes;
        let _events_routes = super::events::routes;
    }

    #[test]
    fn test_all_api_routes_compose() {
        // Verify that all API sub-routers can be nested into a single Router
        let _app: Router<AppState> = Router::new()
            .nest("/api/cluster", super::cluster::routes())
            .nest("/api/services", super::services::routes())
            .nest("/api/events", super::events::routes());
    }
}
