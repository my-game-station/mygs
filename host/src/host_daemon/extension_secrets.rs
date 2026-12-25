//! Adapter-to-host calls: `secret.get` and `secret.set`, scoped to the calling extension and kept
//! in the Secret Service under `app mygs extension <id> key <key>`. Nothing else is answered.
use anyhow::Result;
use mygs_extension::adapter::HostCalls;
use mygs_library::secret_tool;
use mygs_store_contract::codes;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

/// Where extension secrets live. Tests and hermetic hosts pass `MemorySecrets`.
pub trait SecretStore: Send + Sync {
    /// `None` only when the store answered and holds no such item. A locked or unreachable
    /// store is an error, never `None`.
    fn find(&self, attributes: &[String]) -> Result<Option<String>>;
    fn store(&self, label: &str, attributes: &[String], value: &str) -> Result<()>;
    /// Removes every item whose attributes include all of `attributes`.
    fn clear(&self, attributes: &[String]) -> Result<()>;
}

/// The desktop Secret Service through `secret-tool`. Call from a blocking thread of the runtime.
pub struct SecretService;

impl SecretStore for SecretService {
    fn find(&self, attributes: &[String]) -> Result<Option<String>> {
        tokio::runtime::Handle::current().block_on(secret_tool::find(attributes.to_vec()))
    }
    fn store(&self, label: &str, attributes: &[String], value: &str) -> Result<()> {
        tokio::runtime::Handle::current().block_on(secret_tool::store(
            label,
            attributes.to_vec(),
            value,
        ))
    }
    fn clear(&self, attributes: &[String]) -> Result<()> {
        tokio::runtime::Handle::current().block_on(secret_tool::clear(attributes.to_vec()))
    }
}

/// Secrets in memory, for tests: never the real keyring.
#[derive(Default)]
pub struct MemorySecrets(Mutex<Vec<(Vec<String>, String)>>);

impl SecretStore for MemorySecrets {
    fn find(&self, attributes: &[String]) -> Result<Option<String>> {
        let items = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Ok(items
            .iter()
            .find(|(a, _)| a == attributes)
            .map(|(_, v)| v.clone()))
    }
    fn store(&self, _label: &str, attributes: &[String], value: &str) -> Result<()> {
        let mut items = self.0.lock().unwrap_or_else(|e| e.into_inner());
        items.retain(|(a, _)| a != attributes);
        items.push((attributes.to_vec(), value.to_owned()));
        Ok(())
    }
    fn clear(&self, attributes: &[String]) -> Result<()> {
        let pairs = |a: &[String]| -> Vec<(String, String)> {
            a.chunks(2).map(|p| (p[0].clone(), p[1].clone())).collect()
        };
        let wanted = pairs(attributes);
        let mut items = self.0.lock().unwrap_or_else(|e| e.into_inner());
        items.retain(|(a, _)| {
            let have = pairs(a);
            !wanted.iter().all(|w| have.contains(w))
        });
        Ok(())
    }
}

fn attributes(ext: &str, key: Option<&str>) -> Vec<String> {
    let mut a = vec!["app", "mygs", "extension", ext];
    if let Some(key) = key {
        a.extend(["key", key]);
    }
    a.into_iter().map(str::to_owned).collect()
}

/// `[a-z0-9._-]{1,64}`
fn valid_key(key: &str) -> bool {
    (1..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

type Refusal = (String, String);

fn refuse(code: &str, message: &str) -> Refusal {
    (code.to_owned(), message.to_owned())
}

fn locked(ext: &str, method: &str, key: &str, e: anyhow::Error) -> Refusal {
    // The cause, never the value: secret_tool errors carry no secret.
    mygs_library::log::line("extension", &format!("{ext}: {method} {key} failed: {e:#}"));
    refuse(
        codes::KEYRING_LOCKED,
        "The keyring is locked or unavailable.",
    )
}

/// Answers an extension's `secret.*` calls. Each extension sees only its own keys.
pub struct ExtensionSecrets(Arc<dyn SecretStore>);

impl ExtensionSecrets {
    pub fn new(store: Arc<dyn SecretStore>) -> Self {
        Self(store)
    }

    /// Clears every secret of `ext`, when it is removed. Call from a blocking thread.
    pub fn forget(&self, ext: &str) -> Result<()> {
        self.0.clear(&attributes(ext, None))
    }
}

impl HostCalls for ExtensionSecrets {
    fn call(&self, ext: &str, method: &str, params: Value) -> Result<Value, Refusal> {
        if !matches!(method, "secret.get" | "secret.set") {
            return Err(refuse(
                codes::INVALID_REQUEST,
                "The host answers only secret.get and secret.set.",
            ));
        }
        let Some(key) = params["key"].as_str().filter(|k| valid_key(k)) else {
            return Err(refuse(
                codes::INVALID_REQUEST,
                "key must be 1 to 64 of a-z, 0-9, dot, underscore or dash.",
            ));
        };
        mygs_library::log::line("extension", &format!("{ext}: {method} {key}"));
        let attrs = attributes(ext, Some(key));
        if method == "secret.get" {
            return match self.0.find(&attrs) {
                Ok(value) => Ok(json!({"value": value})),
                Err(e) => Err(locked(ext, method, key, e)),
            };
        }
        match params.get("value") {
            Some(Value::Null) => self
                .0
                .clear(&attrs)
                .map_err(|e| locked(ext, method, key, e))?,
            Some(Value::String(value)) if secret_tool::valid_secret(value) => {
                self.0
                    .store(&format!("MyGS extension {ext}"), &attrs, value)
                    .map_err(|e| locked(ext, method, key, e))?;
                // A locked keyring can take the write and still not hold it.
                match self.0.find(&attrs) {
                    Ok(Some(stored)) if &stored == value => {}
                    Ok(_) => {
                        return Err(locked(ext, method, key, anyhow::anyhow!("not kept")));
                    }
                    Err(e) => return Err(locked(ext, method, key, e)),
                }
            }
            _ => {
                return Err(refuse(
                    codes::INVALID_REQUEST,
                    "value must be null or one line of at most 8 KiB.",
                ));
            }
        }
        Ok(json!({}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secrets() -> (Arc<MemorySecrets>, ExtensionSecrets) {
        let store = Arc::new(MemorySecrets::default());
        (store.clone(), ExtensionSecrets::new(store))
    }

    fn get(s: &ExtensionSecrets, ext: &str, key: &str) -> Result<Value, Refusal> {
        s.call(ext, "secret.get", json!({"key": key}))
    }

    fn set(s: &ExtensionSecrets, ext: &str, key: &str, value: Value) -> Result<Value, Refusal> {
        s.call(ext, "secret.set", json!({"key": key, "value": value}))
    }

    #[test]
    fn secret_keys_are_scoped_to_the_extension() {
        let (store, s) = secrets();
        assert_eq!(set(&s, "a", "token", json!("one")).unwrap(), json!({}));
        assert_eq!(get(&s, "a", "token").unwrap(), json!({"value": "one"}));
        assert_eq!(get(&s, "b", "token").unwrap(), json!({"value": null}));
        set(&s, "b", "token", json!("two")).unwrap();
        assert_eq!(get(&s, "a", "token").unwrap(), json!({"value": "one"}));
        assert_eq!(
            store
                .find(&attributes("a", Some("token")))
                .unwrap()
                .as_deref(),
            Some("one"),
            "kept under app mygs extension a key token"
        );
        set(&s, "a", "token", Value::Null).unwrap();
        assert_eq!(get(&s, "a", "token").unwrap(), json!({"value": null}));
        assert_eq!(get(&s, "b", "token").unwrap(), json!({"value": "two"}));
    }

    #[test]
    fn removing_an_extension_clears_its_secrets() {
        let (_store, s) = secrets();
        set(&s, "a", "token", json!("one")).unwrap();
        set(&s, "a", "refresh", json!("r")).unwrap();
        set(&s, "ab", "token", json!("other")).unwrap();
        s.forget("a").unwrap();
        assert_eq!(get(&s, "a", "token").unwrap(), json!({"value": null}));
        assert_eq!(get(&s, "a", "refresh").unwrap(), json!({"value": null}));
        assert_eq!(get(&s, "ab", "token").unwrap(), json!({"value": "other"}));
    }

    #[test]
    fn an_oversized_or_multiline_secret_is_refused() {
        let (_store, s) = secrets();
        for bad in [
            json!("a\nb"),
            json!("x".repeat(8 * 1024 + 1)),
            json!(""),
            json!(5),
        ] {
            let e = set(&s, "a", "token", bad).unwrap_err();
            assert_eq!(e.0, codes::INVALID_REQUEST);
        }
        // secret-tool stores at most 8192 bytes; a longer value never reads back.
        set(&s, "a", "big", json!("x".repeat(8 * 1024))).unwrap();
        let e = s
            .call("a", "secret.set", json!({"key": "token"}))
            .unwrap_err();
        assert_eq!(e.0, codes::INVALID_REQUEST, "value is required");
        assert_eq!(get(&s, "a", "token").unwrap(), json!({"value": null}));
    }

    #[test]
    fn bad_keys_and_other_methods_are_refused() {
        let (_store, s) = secrets();
        for key in ["", "Token", "a/b", "a b", "k".repeat(65).as_str()] {
            assert_eq!(get(&s, "a", key).unwrap_err().0, codes::INVALID_REQUEST);
        }
        assert!(get(&s, "a", &"k".repeat(64)).is_ok());
        let e = s
            .call("a", "files.read", json!({"key": "token"}))
            .unwrap_err();
        assert_eq!(e.0, codes::INVALID_REQUEST);
    }

    struct Locked;
    impl SecretStore for Locked {
        fn find(&self, _: &[String]) -> Result<Option<String>> {
            Err(anyhow::Error::new(secret_tool::Unavailable))
        }
        fn store(&self, _: &str, _: &[String], _: &str) -> Result<()> {
            Ok(())
        }
        fn clear(&self, _: &[String]) -> Result<()> {
            Err(anyhow::Error::new(secret_tool::Unavailable))
        }
    }

    #[test]
    fn a_locked_keyring_is_keyring_locked() {
        let s = ExtensionSecrets::new(Arc::new(Locked));
        assert_eq!(get(&s, "a", "token").unwrap_err().0, codes::KEYRING_LOCKED);
        assert_eq!(
            set(&s, "a", "token", json!("v")).unwrap_err().0,
            codes::KEYRING_LOCKED,
            "a write the keyring did not keep"
        );
    }
}
