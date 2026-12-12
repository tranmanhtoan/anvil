use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

/// BYOK key storage. Values never appear in `Debug` output or logs.
pub trait SecretStore: Send + Sync {
    fn set(&self, name: &str, value: &str) -> Result<(), String>;
    fn get(&self, name: &str) -> Result<Option<String>, String>;
    fn delete(&self, name: &str) -> Result<(), String>;
}

/// In-memory store for tests and headless CI.
// ponytail: the OS-keychain backend (keyring-rs) is not wired yet; implement `SecretStore`
// on top of `keyring::Entry` when the first live BYOK adapter needs it.
#[derive(Default)]
pub struct MemorySecretStore(Mutex<HashMap<String, String>>);

impl fmt::Debug for MemorySecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MemorySecretStore(<redacted>)")
    }
}

impl SecretStore for MemorySecretStore {
    fn set(&self, name: &str, value: &str) -> Result<(), String> {
        self.0
            .lock()
            .map_err(|e| e.to_string())?
            .insert(name.into(), value.into());
        Ok(())
    }
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().map_err(|e| e.to_string())?.get(name).cloned())
    }
    fn delete(&self, name: &str) -> Result<(), String> {
        self.0.lock().map_err(|e| e.to_string())?.remove(name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_redacted_debug() {
        let s = MemorySecretStore::default();
        s.set("k", "sk-secret").unwrap();
        assert_eq!(s.get("k").unwrap().as_deref(), Some("sk-secret"));
        assert!(!format!("{s:?}").contains("sk-secret"));
        s.delete("k").unwrap();
        assert_eq!(s.get("k").unwrap(), None);
    }
}
