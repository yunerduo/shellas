//! Per-account DEK cache in the system keychain.
//!
//! Uses an independent keyspace (`shellas-dek:<account_id>`) so DEKs are
//! isolated by account and never share `SecretRef` (which keys by SSH
//! endpoint or key file path). When the OS keychain is unavailable, falls
//! back to `NoDekCache` (in-memory only, no kernel keyring fallback).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use zeroize::Zeroizing;

use super::{KeychainSecretStore, SecretStore as _, SecretsUnavailable};

/// Prefix for per-account DEK entries in the OS keychain.
const DEK_PREFIX: &str = "shellas-dek:";

/// The keychain account name for one account's DEK.
pub fn dek_account_key(account_id: &str) -> String {
    format!("{DEK_PREFIX}{}", account_id.trim())
}

/// Persistent cache for per-account DEKs, separate from [`super::SecretStore`]
/// and [`super::SecretRef`]. All methods may block and must only be called
/// off the UI thread.
pub trait DekCache: Send + Sync + 'static {
    fn get(&self, account_id: &str) -> Result<Option<Zeroizing<String>>>;
    fn set(&self, account_id: &str, value: &str) -> Result<()>;
    fn delete(&self, account_id: &str) -> Result<()>;
    fn is_available(&self) -> bool;
}

pub type SharedDekCache = Arc<dyn DekCache>;

/// OS keychain implementation using `shellas-dek:<account_id>`.
pub struct KeychainDekCache {
    available: bool,
}

impl KeychainDekCache {
    pub fn new() -> Self {
        Self {
            available: KeychainSecretStore::new().is_available(),
        }
    }
}

impl Default for KeychainDekCache {
    fn default() -> Self {
        Self::new()
    }
}

impl DekCache for KeychainDekCache {
    fn get(&self, account_id: &str) -> Result<Option<Zeroizing<String>>> {
        if !self.available || account_id.trim().is_empty() {
            return Ok(None);
        }
        KeychainSecretStore::read_account(&dek_account_key(account_id))
    }

    fn set(&self, account_id: &str, value: &str) -> Result<()> {
        if !self.available {
            return Err(anyhow!(SecretsUnavailable));
        }
        if account_id.trim().is_empty() {
            return Err(anyhow!("empty account id"));
        }
        KeychainSecretStore::write_account(&dek_account_key(account_id), value)
    }

    fn delete(&self, account_id: &str) -> Result<()> {
        if !self.available || account_id.trim().is_empty() {
            return Ok(());
        }
        KeychainSecretStore::delete_account(&dek_account_key(account_id))
    }

    fn is_available(&self) -> bool {
        self.available
    }
}

/// In-memory DEK cache for unit and UI integration tests.
#[derive(Default)]
pub struct InMemoryDekCache {
    entries: Mutex<HashMap<String, Zeroizing<String>>>,
}

impl DekCache for InMemoryDekCache {
    fn get(&self, account_id: &str) -> Result<Option<Zeroizing<String>>> {
        let key = dek_account_key(account_id);
        let guard = self.entries.lock().expect("dek cache lock poisoned");
        Ok(guard.get(&key).cloned())
    }

    fn set(&self, account_id: &str, value: &str) -> Result<()> {
        let key = dek_account_key(account_id);
        let mut guard = self.entries.lock().expect("dek cache lock poisoned");
        guard.insert(key, Zeroizing::new(value.to_owned()));
        Ok(())
    }

    fn delete(&self, account_id: &str) -> Result<()> {
        let key = dek_account_key(account_id);
        let mut guard = self.entries.lock().expect("dek cache lock poisoned");
        guard.remove(&key);
        Ok(())
    }

    fn is_available(&self) -> bool {
        true
    }
}

/// Unavailable DEK cache: used when the system keychain is unavailable.
/// Never falls back to kernel keyring; DEKs remain in-memory only.
#[derive(Default)]
pub struct NoDekCache;

impl DekCache for NoDekCache {
    fn get(&self, _account_id: &str) -> Result<Option<Zeroizing<String>>> {
        Ok(None)
    }

    fn set(&self, _account_id: &str, _value: &str) -> Result<()> {
        Err(anyhow!(SecretsUnavailable))
    }

    fn delete(&self, _account_id: &str) -> Result<()> {
        Ok(())
    }

    fn is_available(&self) -> bool {
        false
    }
}

/// Production DEK cache: uses the OS keychain if available, otherwise degrades
/// to `NoDekCache` (in-memory only for the current session).
pub fn system_dek_cache() -> SharedDekCache {
    let cache = KeychainDekCache::new();
    if cache.is_available() {
        Arc::new(cache)
    } else {
        Arc::new(NoDekCache)
    }
}

#[cfg(test)]
mod tests {
    use super::{DekCache, InMemoryDekCache, NoDekCache, dek_account_key};

    #[test]
    fn dek_keys_are_isolated_by_account() {
        assert_eq!(dek_account_key("alice"), "shellas-dek:alice");
        assert_eq!(dek_account_key("bob"), "shellas-dek:bob");
        assert_ne!(dek_account_key("alice"), dek_account_key("bob"));

        let cache = InMemoryDekCache::default();
        cache.set("alice", "dek-a").unwrap();
        cache.set("bob", "dek-b").unwrap();
        assert_eq!(
            cache.get("alice").unwrap().as_deref().map(String::as_str),
            Some("dek-a")
        );
        assert_eq!(
            cache.get("bob").unwrap().as_deref().map(String::as_str),
            Some("dek-b")
        );
        cache.delete("alice").unwrap();
        assert!(cache.get("alice").unwrap().is_none());
        assert_eq!(
            cache.get("bob").unwrap().as_deref().map(String::as_str),
            Some("dek-b")
        );
    }

    #[test]
    fn no_dek_cache_is_unavailable_and_refuses_writes() {
        let cache = NoDekCache;
        assert!(!cache.is_available());
        assert!(cache.get("alice").unwrap().is_none());
        assert!(cache.set("alice", "dek-a").is_err());
        assert!(cache.delete("alice").is_ok());
    }
}
