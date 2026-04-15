/// Alfred Agent library: shared modules for the per-node cluster agent.
///
/// This lib target re-exports agent modules so integration tests can access them.
/// The binary entry point remains in `main.rs`.

pub mod config;

#[cfg(any(feature = "speech", feature = "satellite"))]
pub mod audio_util;
pub mod health;
pub mod metrics;

#[cfg(feature = "speech")]
pub mod speech;

#[cfg(feature = "ai")]
pub mod ai;

#[cfg(feature = "satellite")]
pub mod satellite;

#[cfg(feature = "db")]
pub mod memory;

// Re-export config types at crate root so existing `crate::SatelliteConfig` references
// in role modules continue to resolve.
pub use config::*;
