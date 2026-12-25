//! Small in-process TTL cache for expensive reads (the Magento EAV queries).
//! `MAGENTO_CACHE_SECONDS` is 0 (off) by default; data may be that stale.
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use larust_support::serde_json::Value;

const MAX_ENTRIES: usize = 1000;

fn entries() -> MutexGuard<'static, HashMap<String, (Instant, Value)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Value)>>> = OnceLock::new();
    CACHE.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner())
}

fn lifetime() -> Duration {
    let seconds = larust_support::config_env::env("MAGENTO_CACHE_SECONDS").parse().unwrap_or(0);
    Duration::from_secs(seconds)
}

pub fn get(key: &str) -> Option<Value> {
    let ttl = lifetime();
    entries()
        .get(key)
        .filter(|(stored, _)| stored.elapsed() < ttl)
        .map(|(_, value)| value.clone())
}

pub fn put(key: String, value: &Value) {
    if lifetime().is_zero() {
        return;
    }
    let mut map = entries();
    // Keys come from requests, so the size has to stay bounded.
    if map.len() >= MAX_ENTRIES {
        map.clear();
    }
    map.insert(key, (Instant::now(), value.clone()));
}

/// How many entries there are, and how many seconds they are good for.
pub fn state() -> (usize, u64) {
    (entries().len(), lifetime().as_secs())
}

pub fn flush() {
    entries().clear();
}
