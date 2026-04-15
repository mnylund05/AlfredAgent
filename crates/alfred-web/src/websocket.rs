/// Generic WebSocket connection manager with channel-based broadcasting.
///
/// Ported from `alfred-deploy-manager/backend/app/api/websocket.py`.
/// Uses `tokio::sync::broadcast` for efficient fan-out to all connected clients.
use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::{broadcast, RwLock};
use tracing::{debug, info, warn};

/// Maximum number of named channels allowed before cleanup is triggered.
const MAX_CHANNELS: usize = 256;

/// Maximum number of deployment subscription channels allowed.
const MAX_DEPLOYMENT_SUBS: usize = 512;

/// Default broadcast channel capacity used when none is specified.
const DEFAULT_CHANNEL_CAPACITY: usize = 256;

/// A WebSocket connection manager that supports named channels
/// and deployment-specific subscriptions.
///
/// Includes automatic cleanup of channels with no active subscribers
/// when the channel count exceeds configured limits.
#[derive(Clone)]
pub struct ConnectionManager {
    /// Named broadcast channels (e.g., "deployments", "cluster")
    channels: Arc<RwLock<HashMap<String, broadcast::Sender<String>>>>,
    /// Per-deployment subscription channels
    deployment_subs: Arc<RwLock<HashMap<String, broadcast::Sender<String>>>>,
    /// Capacity for each broadcast channel (number of buffered messages)
    capacity: usize,
}

/// Remove stale (zero-subscriber) entries from a channel map when the limit is reached.
fn cleanup_stale_entries(
    map: &mut HashMap<String, broadcast::Sender<String>>,
    new_key: &str,
    limit: usize,
    label: &str,
) {
    if map.len() >= limit && !map.contains_key(new_key) {
        let before = map.len();
        map.retain(|_, sender| sender.receiver_count() > 0);
        let removed = before - map.len();
        if removed > 0 {
            info!(removed, remaining = map.len(), "Cleaned up stale {}", label);
        }
        if map.len() >= limit {
            warn!(max = limit, "Limit reached even after cleanup for {}", label);
        }
    }
}

impl ConnectionManager {
    pub fn new() -> Self {
        Self {
            channels: Arc::new(RwLock::new(HashMap::new())),
            deployment_subs: Arc::new(RwLock::new(HashMap::new())),
            capacity: DEFAULT_CHANNEL_CAPACITY,
        }
    }

    /// Create a new `ConnectionManager` with a custom broadcast channel capacity.
    pub fn new_with_capacity(capacity: usize) -> Self {
        Self {
            channels: Arc::new(RwLock::new(HashMap::new())),
            deployment_subs: Arc::new(RwLock::new(HashMap::new())),
            capacity,
        }
    }

    /// Subscribe to a named channel. Returns a receiver for messages.
    ///
    /// If the channel count exceeds `MAX_CHANNELS`, stale channels (those with
    /// zero active receivers) are cleaned up before creating a new one.
    pub async fn subscribe(&self, channel: &str) -> broadcast::Receiver<String> {
        let mut channels = self.channels.write().await;
        cleanup_stale_entries(&mut channels, channel, MAX_CHANNELS, "WebSocket channels");
        let sender = channels
            .entry(channel.to_string())
            .or_insert_with(|| broadcast::channel(self.capacity).0);
        debug!(channel, "New WebSocket subscription");
        sender.subscribe()
    }

    /// Broadcast a message to all subscribers of a named channel.
    pub async fn broadcast(&self, channel: &str, message: &str) {
        let channels = self.channels.read().await;
        if let Some(sender) = channels.get(channel) {
            // Ignore errors (no active subscribers)
            let _ = sender.send(message.to_string());
        }
    }

    /// Subscribe to deployment-specific updates.
    ///
    /// If the deployment subscription count exceeds `MAX_DEPLOYMENT_SUBS`,
    /// stale subscriptions are cleaned up before creating a new one.
    pub async fn subscribe_deployment(
        &self,
        deployment_id: &str,
    ) -> broadcast::Receiver<String> {
        let mut subs = self.deployment_subs.write().await;
        cleanup_stale_entries(&mut subs, deployment_id, MAX_DEPLOYMENT_SUBS, "deployment subscriptions");
        let sender = subs
            .entry(deployment_id.to_string())
            .or_insert_with(|| broadcast::channel(self.capacity).0);
        debug!(deployment_id, "New deployment subscription");
        sender.subscribe()
    }

    /// Broadcast a deployment progress update.
    pub async fn broadcast_deployment(&self, deployment_id: &str, message: &str) {
        let subs = self.deployment_subs.read().await;
        if let Some(sender) = subs.get(deployment_id) {
            let _ = sender.send(message.to_string());
        }
    }

    /// Remove a deployment subscription channel (cleanup after deployment completes).
    pub async fn remove_deployment(&self, deployment_id: &str) {
        let mut subs = self.deployment_subs.write().await;
        if subs.remove(deployment_id).is_some() {
            info!(deployment_id, "Deployment subscription removed");
        }
    }

    /// Remove a named channel explicitly.
    pub async fn remove_channel(&self, channel: &str) {
        let mut channels = self.channels.write().await;
        if channels.remove(channel).is_some() {
            info!(channel, "WebSocket channel removed");
        }
    }

    /// Return the number of active named channels.
    pub async fn channel_count(&self) -> usize {
        self.channels.read().await.len()
    }

    /// Return the number of active deployment subscriptions.
    pub async fn deployment_sub_count(&self) -> usize {
        self.deployment_subs.read().await.len()
    }

    /// Clean up all channels with zero active receivers.
    /// Returns the number of channels removed.
    pub async fn cleanup_stale(&self) -> usize {
        let mut total_removed = 0;

        {
            let mut channels = self.channels.write().await;
            let before = channels.len();
            channels.retain(|_, sender| sender.receiver_count() > 0);
            total_removed += before - channels.len();
        }

        {
            let mut subs = self.deployment_subs.write().await;
            let before = subs.len();
            subs.retain(|_, sender| sender.receiver_count() > 0);
            total_removed += before - subs.len();
        }

        if total_removed > 0 {
            info!(total_removed, "Cleaned up stale WebSocket channels");
        }

        total_removed
    }
}

impl Default for ConnectionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_connection_manager_new() {
        let _mgr = ConnectionManager::new();
    }

    #[test]
    fn test_default_impl() {
        let _mgr = ConnectionManager::default();
    }

    #[tokio::test]
    async fn test_subscribe_creates_channel() {
        let mgr = ConnectionManager::new();
        let _rx = mgr.subscribe("test").await;
    }

    #[tokio::test]
    async fn test_broadcast_delivers() {
        let mgr = ConnectionManager::new();
        let mut rx = mgr.subscribe("events").await;
        mgr.broadcast("events", "hello").await;
        let msg = rx.recv().await.unwrap();
        assert_eq!(msg, "hello");
    }

    #[tokio::test]
    async fn test_deployment_subscribe_and_broadcast() {
        let mgr = ConnectionManager::new();
        let mut rx = mgr.subscribe_deployment("deploy-1").await;
        mgr.broadcast_deployment("deploy-1", "phase 1 complete").await;
        let msg = rx.recv().await.unwrap();
        assert_eq!(msg, "phase 1 complete");
    }

    #[tokio::test]
    async fn test_remove_deployment() {
        let mgr = ConnectionManager::new();
        let _rx = mgr.subscribe_deployment("deploy-2").await;
        mgr.remove_deployment("deploy-2").await;
        // After removal, broadcast does nothing (no panic)
        mgr.broadcast_deployment("deploy-2", "should not deliver").await;
    }

    #[tokio::test]
    async fn test_concurrent_subscribers_receive_same_message() {
        let mgr = ConnectionManager::new();
        let mut rx1 = mgr.subscribe("multi").await;
        let mut rx2 = mgr.subscribe("multi").await;
        let mut rx3 = mgr.subscribe("multi").await;

        mgr.broadcast("multi", "to-all").await;

        assert_eq!(rx1.recv().await.unwrap(), "to-all");
        assert_eq!(rx2.recv().await.unwrap(), "to-all");
        assert_eq!(rx3.recv().await.unwrap(), "to-all");
    }

    #[tokio::test]
    async fn test_lagged_subscriber_gets_error() {
        let mgr = ConnectionManager::new();
        // The channel capacity is 256, so sending 257 messages should cause lag
        let mut rx = mgr.subscribe("lag-test").await;

        // Fill the buffer beyond capacity
        for i in 0..260 {
            mgr.broadcast("lag-test", &format!("msg-{i}")).await;
        }

        // The first recv should return a Lagged error because oldest messages were dropped
        let result = rx.recv().await;
        match result {
            Err(broadcast::error::RecvError::Lagged(count)) => {
                assert!(count > 0, "Should report lagged messages: {count}");
            }
            Ok(msg) => {
                // After lagging, the receiver skips to the earliest available message.
                // The message should be one of the later ones, not msg-0.
                assert!(
                    !msg.starts_with("msg-0"),
                    "Should have skipped early messages due to lag, got: {msg}"
                );
            }
            Err(e) => panic!("Unexpected error: {e:?}"),
        }
    }

    #[tokio::test]
    async fn test_channel_count() {
        let mgr = ConnectionManager::new();
        assert_eq!(mgr.channel_count().await, 0);

        let _rx1 = mgr.subscribe("a").await;
        let _rx2 = mgr.subscribe("b").await;
        assert_eq!(mgr.channel_count().await, 2);

        // Subscribing to same channel doesn't increase count
        let _rx3 = mgr.subscribe("a").await;
        assert_eq!(mgr.channel_count().await, 2);
    }

    #[tokio::test]
    async fn test_deployment_sub_count() {
        let mgr = ConnectionManager::new();
        assert_eq!(mgr.deployment_sub_count().await, 0);

        let _rx = mgr.subscribe_deployment("d1").await;
        assert_eq!(mgr.deployment_sub_count().await, 1);

        mgr.remove_deployment("d1").await;
        assert_eq!(mgr.deployment_sub_count().await, 0);
    }

    #[tokio::test]
    async fn test_cleanup_stale_removes_dead_channels() {
        let mgr = ConnectionManager::new();

        // Create subscriptions then drop the receivers
        {
            let _rx1 = mgr.subscribe("stale-1").await;
            let _rx2 = mgr.subscribe("stale-2").await;
            let _rx3 = mgr.subscribe_deployment("stale-deploy").await;
            // All receivers dropped at end of block
        }

        assert_eq!(mgr.channel_count().await, 2);
        assert_eq!(mgr.deployment_sub_count().await, 1);

        let removed = mgr.cleanup_stale().await;
        assert_eq!(removed, 3);
        assert_eq!(mgr.channel_count().await, 0);
        assert_eq!(mgr.deployment_sub_count().await, 0);
    }

    #[tokio::test]
    async fn test_cleanup_preserves_active_channels() {
        let mgr = ConnectionManager::new();

        // Create one active and one stale channel
        let _active_rx = mgr.subscribe("active").await;
        {
            let _stale_rx = mgr.subscribe("stale").await;
        }

        assert_eq!(mgr.channel_count().await, 2);

        let removed = mgr.cleanup_stale().await;
        assert_eq!(removed, 1);
        assert_eq!(mgr.channel_count().await, 1);

        // Active channel still works
        mgr.broadcast("active", "still-alive").await;
        // (receiver is alive, message delivered)
    }

    #[tokio::test]
    async fn test_remove_channel() {
        let mgr = ConnectionManager::new();
        let _rx = mgr.subscribe("to-remove").await;
        assert_eq!(mgr.channel_count().await, 1);

        mgr.remove_channel("to-remove").await;
        assert_eq!(mgr.channel_count().await, 0);
    }

    #[tokio::test]
    async fn test_broadcast_to_nonexistent_channel_is_noop() {
        let mgr = ConnectionManager::new();
        // Should not panic
        mgr.broadcast("nonexistent", "hello").await;
        mgr.broadcast_deployment("nonexistent", "hello").await;
    }

    #[test]
    fn test_new_with_capacity_custom() {
        let mgr = ConnectionManager::new_with_capacity(64);
        assert_eq!(mgr.capacity, 64);
    }

    #[tokio::test]
    async fn test_new_with_capacity_limits_buffer() {
        // Create a manager with a very small capacity (4 messages)
        let mgr = ConnectionManager::new_with_capacity(4);
        let mut rx = mgr.subscribe("small-buf").await;

        // Send more messages than the buffer can hold
        for i in 0..8 {
            mgr.broadcast("small-buf", &format!("msg-{i}")).await;
        }

        // The receiver should report lag because 8 > 4
        let result = rx.recv().await;
        match result {
            Err(broadcast::error::RecvError::Lagged(count)) => {
                assert!(count > 0, "Should report lagged messages with small capacity");
            }
            Ok(msg) => {
                // After lagging, the oldest messages are dropped. We should NOT see msg-0.
                assert!(
                    !msg.starts_with("msg-0"),
                    "Should have skipped early messages due to small buffer, got: {msg}"
                );
            }
            Err(e) => panic!("Unexpected error: {e:?}"),
        }
    }

    #[test]
    fn test_new_with_capacity_default_is_256() {
        let mgr = ConnectionManager::new();
        assert_eq!(mgr.capacity, DEFAULT_CHANNEL_CAPACITY);
        assert_eq!(mgr.capacity, 256);
    }
}
