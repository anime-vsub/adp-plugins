//! Host capabilities used by the Anime47 session manager.
//!
//! Credentials are configured through the plugin settings UI and stored in
//! the host defaults store, so authentication never needs a WebView. The
//! storage surface is hidden behind [`AuthEnvironment`] so native tests can
//! simulate settings and caches without pulling host bindings into the test
//! binary. The wasm build uses the host-backed implementation at the bottom of
//! this file.

use std::collections::HashMap;
use std::sync::Mutex;

use api::{Result, UserProfile};
use serde::{Deserialize, Serialize};

/// Setting keys declared in the package manifest.
pub const KEY_LOGIN: &str = "login";
pub const KEY_PASSWORD: &str = "password";

/// Persisted refresh token paired with the credentials fingerprint that
/// produced it. Raw credentials are never written into these keys.
pub const KEY_REFRESH_TOKEN: &str = "a47.session.refresh_token";
pub const KEY_REFRESH_FP: &str = "a47.session.refresh_fp";
pub const KEY_CACHED_SESSION: &str = "a47:auth:session";

/// Session persisted in memory for a short time between plugin calls.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedSession {
    pub access_token: String,
    /// Unix seconds.
    pub expires_at: i64,
    pub refresh_token: String,
    /// Fingerprint of the settings credentials this session belongs to.
    pub credential_fp: String,
    pub user: UserProfile,
}

/// Host operations needed for authentication and small in-memory caches.
pub trait AuthEnvironment: Send + Sync {
    fn defaults_get(&self, key: &str) -> Result<Option<String>>;
    fn defaults_set(&self, key: &str, value: &str) -> Result<()>;
    fn defaults_delete(&self, key: &str) -> Result<()>;

    fn cache_get(&self, key: &str) -> Result<Option<String>>;
    fn cache_set(&self, key: &str, value: &str) -> Result<()>;
    fn cache_delete(&self, key: &str) -> Result<()>;

    fn now_secs(&self) -> i64;
}

/// Stable short fingerprint for identifying a credentials pair. Raw secrets
/// never go into persisted defaults; only this hash is stored.
pub fn fingerprint(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}:{}", input.len())
}

/// In-memory environment used by native tests and non-wasm builds.
#[derive(Default)]
pub struct MemoryEnvironment {
    defaults: Mutex<HashMap<String, String>>,
    cache: Mutex<HashMap<String, String>>,
    now_override: Mutex<Option<i64>>,
}

impl MemoryEnvironment {
    pub fn new() -> Self {
        Self::default()
    }

    /// Simulate the user saving a plugin setting in the host settings UI.
    pub fn set_setting(&self, key: &str, value: &str) {
        lock(&self.defaults).insert(key.to_string(), value.to_string());
    }

    pub fn set_default(&self, key: &str, value: &str) {
        self.set_setting(key, value);
    }

    pub fn default_value(&self, key: &str) -> Option<String> {
        lock(&self.defaults).get(key).cloned()
    }

    pub fn set_now_secs(&self, now: i64) {
        *lock(&self.now_override) = Some(now);
    }

    pub fn cached_session_json(&self) -> Option<String> {
        lock(&self.cache).get(KEY_CACHED_SESSION).cloned()
    }
}

impl AuthEnvironment for MemoryEnvironment {
    fn defaults_get(&self, key: &str) -> Result<Option<String>> {
        Ok(lock(&self.defaults).get(key).cloned())
    }

    fn defaults_set(&self, key: &str, value: &str) -> Result<()> {
        lock(&self.defaults).insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn defaults_delete(&self, key: &str) -> Result<()> {
        lock(&self.defaults).remove(key);
        Ok(())
    }

    fn cache_get(&self, key: &str) -> Result<Option<String>> {
        Ok(lock(&self.cache).get(key).cloned())
    }

    fn cache_set(&self, key: &str, value: &str) -> Result<()> {
        lock(&self.cache).insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn cache_delete(&self, key: &str) -> Result<()> {
        lock(&self.cache).remove(key);
        Ok(())
    }

    fn now_secs(&self) -> i64 {
        if let Some(now) = *lock(&self.now_override) {
            return now;
        }
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
pub struct WasmAuthEnvironment;

#[cfg(target_arch = "wasm32")]
impl AuthEnvironment for WasmAuthEnvironment {
    fn defaults_get(&self, key: &str) -> Result<Option<String>> {
        sdk::host::defaults_get(key)
    }

    fn defaults_set(&self, key: &str, value: &str) -> Result<()> {
        sdk::host::defaults_set(key, value)
    }

    fn defaults_delete(&self, key: &str) -> Result<()> {
        sdk::host::defaults_delete(key)
    }

    fn cache_get(&self, key: &str) -> Result<Option<String>> {
        sdk::host::cache_get(key)
    }

    fn cache_set(&self, key: &str, value: &str) -> Result<()> {
        sdk::host::cache_set(key, value)
    }

    fn cache_delete(&self, key: &str) -> Result<()> {
        // The guest host surface only exposes get/set; an empty value is
        // treated as a miss by every reader in this plugin.
        sdk::host::cache_set(key, "")
    }

    fn now_secs(&self) -> i64 {
        sdk::host::now_secs()
    }
}
