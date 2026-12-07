//! A small key-value cache: carriers' reference lists (areas, cities, pickup locations) and the
//! router's cooldowns.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::Value;

/// Where lookups and cooldowns are kept. The default, [`MemoryCache`], lives in the process; put
/// one backed by Redis or your database behind this trait to share it between servers.
#[async_trait]
pub trait Cache: Send + Sync {
    /// The value under `key`, unless missing or expired.
    async fn get(&self, key: &str) -> Option<Value>;

    /// Keeps `value` under `key` for `ttl` (`None`: until forgotten).
    async fn put(&self, key: &str, value: Value, ttl: Option<Duration>);

    /// Drops `key`.
    async fn forget(&self, key: &str);
}

/// An in-process cache with expiry.
#[derive(Debug, Default)]
pub struct MemoryCache {
    entries: Mutex<HashMap<String, (Value, Option<Instant>)>>,
}

impl MemoryCache {
    /// An empty cache.
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl Cache for MemoryCache {
    async fn get(&self, key: &str) -> Option<Value> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match entries.get(key) {
            Some((_, Some(expires))) if *expires <= Instant::now() => {
                entries.remove(key);
                None
            }
            Some((value, _)) => Some(value.clone()),
            None => None,
        }
    }

    async fn put(&self, key: &str, value: Value, ttl: Option<Duration>) {
        let expires = ttl.map(|ttl| Instant::now() + ttl);
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_string(), (value, expires));
    }

    async fn forget(&self, key: &str) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
    }
}
