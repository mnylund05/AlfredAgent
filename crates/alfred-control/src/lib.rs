/// Alfred Control library: shared types and API modules for the control plane.
///
/// This lib crate re-exports the key types and route constructors so that
/// integration tests can build a Router without importing private modules.
use std::sync::Arc;

use axum::middleware;
use axum::routing::get;
use axum::Router;
use bollard::Docker;
use serde::Deserialize;

use alfred_common::config::BaseConfig;
use alfred_common::ssh::SshManager;

pub mod api;

/// Control plane configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ControlConfig {
    #[serde(flatten)]
    pub base: BaseConfig,
    #[serde(default = "default_bind_address")]
    pub bind_address: String,
}

fn default_bind_address() -> String {
    "0.0.0.0:8200".into()
}

impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            base: BaseConfig {
                debug: false,
                dry_run: false,
                address_mode: "hostname".to_string(),
                cluster_network: "192.168.8.0/24".to_string(),
                ssh: Default::default(),
                ollama: Default::default(),
                zenoh: Default::default(),
                nodes: alfred_common::cluster_topology::default_nodes(),
            },
            bind_address: default_bind_address(),
        }
    }
}

/// Shared application state for the control plane.
#[derive(Clone)]
pub struct AppState {
    pub docker: Option<Arc<Docker>>,
    pub ssh: SshManager,
    pub zenoh: Option<Arc<zenoh::Session>>,
}

/// Build the full application [`Router`] for the control plane.
///
/// This is the same router used in `main.rs`, extracted here so that
/// integration tests can exercise routes via `tower::ServiceExt::oneshot`.
pub fn build_router(state: AppState) -> Router {
    let api_auth = alfred_web::auth::ApiKeyAuth::from_env();

    let api_routes = Router::new()
        .nest("/api/cluster", api::cluster::routes())
        .nest("/api/services", api::services::routes())
        .nest("/api/events", api::events::routes())
        .layer(middleware::from_fn_with_state(
            api_auth,
            alfred_web::auth::require_api_key,
        ));

    Router::new()
        .merge(api_routes)
        .route("/ping", get(alfred_web::health::ping))
        .route("/api/health", get(alfred_web::health::health))
        .layer(alfred_web::cors::from_env())
        .with_state(state)
}
