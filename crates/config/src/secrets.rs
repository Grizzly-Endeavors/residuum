use std::collections::HashMap;
use std::path::Path;

use aes_gcm_siv::aead::Aead;
use aes_gcm_siv::{Aes256GcmSiv, KeyInit, Nonce};

use residuum_core::util::FatalError;

pub(crate) const KEY_FILE: &str = "secrets.key";
pub const ENCRYPTED_FILE: &str = "secrets.toml.enc";

const NONCE_SIZE: usize = 12;

#[derive(serde::Serialize, serde::Deserialize)]
struct SecretsFile {
    #[serde(default)]
    secrets: HashMap<String, String>,
}

pub struct SecretStore {
    secrets: HashMap<String, String>,
}

impl SecretStore {
    #[must_use]
    pub(crate) fn empty() -> Self {
        Self {
            secrets: HashMap::new(),
        }
    }

    #[tracing::instrument(skip_all, fields(config_dir = %config_dir.display()))]
    pub fn load(config_dir: &Path) -> Result<Self, FatalError> {
        let enc_path = config_dir.join(ENCRYPTED_FILE);
        if !enc_path.exists() {
            return Ok(Self {
                secrets: HashMap::new(),
            });
        }

        let key = load_key(&config_dir.join(KEY_FILE))?;
        let ciphertext = std::fs::read(&enc_path).map_err(|e| {
            FatalError::Config(format!(
                "failed to read secrets file at {}: {e}",
                enc_path.display()
            ))
        })?;

        let plaintext = decrypt(&ciphertext, &key)?;
        let table = parse_secrets_toml(&plaintext)?;

        let store = Self { secrets: table };
        tracing::debug!(count = store.secrets.len(), "secrets loaded");
        Ok(store)
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.secrets.get(name).map(String::as_str)
    }

    pub fn set(&mut self, name: &str, value: &str, config_dir: &Path) -> Result<(), FatalError> {
        self.secrets.insert(name.to_owned(), value.to_owned());
        self.save(config_dir)
    }

    pub fn delete(&mut self, name: &str, config_dir: &Path) -> Result<(), FatalError> {
        self.secrets.remove(name);
        self.save(config_dir)
    }

    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.secrets.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    fn save(&self, config_dir: &Path) -> Result<(), FatalError> {
        let key = load_or_create_key(&config_dir.join(KEY_FILE))?;
        let plaintext = serialize_secrets_toml(&self.secrets)?;
        let ciphertext = encrypt(&plaintext, &key)?;

        let enc_path = config_dir.join(ENCRYPTED_FILE);
        let tmp_path = config_dir.join(format!(
            ".{ENCRYPTED_FILE}.{:08x}.residuum-tmp",
            rand::random::<u32>()
        ));
        write_new_owner_only(&tmp_path, &ciphertext).map_err(|e| {
            FatalError::Config(format!(
                "failed to write secrets file at {}: {e}",
                tmp_path.display()
            ))
        })?;
        // Unix already created it 0600; Windows needs its ACL set here.
        if let Err(error) = residuum_core::util::fs::set_file_mode_600(&tmp_path) {
            drop(std::fs::remove_file(&tmp_path));
            return Err(error);
        }
        if let Err(error) = std::fs::rename(&tmp_path, &enc_path) {
            drop(std::fs::remove_file(&tmp_path));
            return Err(FatalError::Config(format!(
                "failed to move secrets file into place at {}: {error}",
                enc_path.display()
            )));
        }
        Ok(())
    }
}

/// Create `path`, which must not exist yet, readable only by its owner from
/// the start, so the ciphertext is never briefly readable under the umask.
/// A file this call created but couldn't fill is removed; one that already
/// existed is left alone.
fn write_new_owner_only(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    let written = file.write_all(data).and_then(|()| file.sync_all());
    if written.is_err() {
        drop(file);
        drop(std::fs::remove_file(path));
    }
    written
}

pub(crate) fn load_key(key_path: &Path) -> Result<[u8; 32], FatalError> {
    let bytes = std::fs::read(key_path).map_err(|e| {
        FatalError::Config(format!(
            "failed to read secret key at {}: {e}",
            key_path.display()
        ))
    })?;

    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|err| {
        FatalError::Config(format!(
            "secret key at {} has invalid length (expected 32 bytes, got {}): {err}",
            key_path.display(),
            bytes.len()
        ))
    })
}

pub(crate) fn load_or_create_key(key_path: &Path) -> Result<[u8; 32], FatalError> {
    if key_path.exists() {
        return load_key(key_path);
    }

    let key: [u8; 32] = rand::random();

    if let Some(parent) = key_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            FatalError::Config(format!(
                "failed to create config directory {}: {e}",
                parent.display()
            ))
        })?;
    }

    std::fs::write(key_path, key).map_err(|e| {
        FatalError::Config(format!(
            "failed to write secret key at {}: {e}",
            key_path.display()
        ))
    })?;

    residuum_core::util::fs::set_file_mode_600(key_path)?;

    tracing::info!(path = %key_path.display(), "generated new encryption key");

    Ok(key)
}

pub(crate) fn encrypt(plaintext: &str, key: &[u8; 32]) -> Result<Vec<u8>, FatalError> {
    let cipher = Aes256GcmSiv::new(key.into());
    let nonce_bytes: [u8; NONCE_SIZE] = rand::random();
    let nonce = Nonce::from_slice(&nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_bytes())
        .map_err(|e| FatalError::Config(format!("failed to encrypt secrets: {e}")))?;

    let mut output = Vec::with_capacity(NONCE_SIZE + ciphertext.len());
    output.extend_from_slice(&nonce_bytes);
    output.extend_from_slice(&ciphertext);
    Ok(output)
}

pub(crate) fn decrypt(data: &[u8], key: &[u8; 32]) -> Result<String, FatalError> {
    if data.len() < NONCE_SIZE {
        return Err(FatalError::Config(
            "encrypted secrets file is too short (missing nonce)".to_string(),
        ));
    }

    let (nonce_bytes, ciphertext) = data.split_at(NONCE_SIZE);
    let cipher = Aes256GcmSiv::new(key.into());
    let nonce = Nonce::from_slice(nonce_bytes);

    let plaintext = cipher
        .decrypt(nonce, ciphertext)
        .map_err(|e| FatalError::Config(format!("failed to decrypt secrets: {e}")))?;

    String::from_utf8(plaintext)
        .map_err(|e| FatalError::Config(format!("decrypted secrets contain invalid UTF-8: {e}")))
}

fn parse_secrets_toml(toml_str: &str) -> Result<HashMap<String, String>, FatalError> {
    let file: SecretsFile = toml::from_str(toml_str)
        .map_err(|e| FatalError::Config(format!("failed to parse decrypted secrets TOML: {e}")))?;

    Ok(file.secrets)
}

fn serialize_secrets_toml(secrets: &HashMap<String, String>) -> Result<String, FatalError> {
    toml::to_string(&SecretsFile {
        secrets: secrets.clone(),
    })
    .map_err(|e| FatalError::Config(format!("failed to serialize secrets: {e}")))
}

#[must_use]
pub(crate) fn env_var_name(raw: &str) -> Option<&str> {
    raw.strip_prefix("${")
        .and_then(|s| s.strip_suffix('}'))
        .filter(|s| !s.is_empty())
}

#[must_use]
pub fn is_reference(value: &str) -> bool {
    value.starts_with("secret:") || env_var_name(value).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_key_and_encrypt_decrypt_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let key = load_or_create_key(&dir.path().join(KEY_FILE)).unwrap();

        let plaintext = "[secrets]\ntest_key = \"my-secret-value\"";
        let ciphertext = encrypt(plaintext, &key).unwrap();
        let decrypted = decrypt(&ciphertext, &key).unwrap();

        assert_eq!(decrypted, plaintext, "roundtrip should preserve content");
    }

    #[test]
    fn load_empty_returns_empty_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::load(dir.path()).unwrap();

        assert!(
            store.secrets.is_empty(),
            "missing file should yield empty store"
        );
    }

    #[cfg(unix)]
    #[test]
    fn saves_are_owner_only_and_leave_no_temp_file() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let mut store = SecretStore::load(dir.path()).unwrap();
        store.set("my_key", "first", dir.path()).unwrap();
        store.set("my_key", "second", dir.path()).unwrap();

        let mode = std::fs::metadata(dir.path().join(ENCRYPTED_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "the secrets file must be owner-only");
        let leftovers: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".residuum-tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files were left behind: {leftovers:?}"
        );
        assert_eq!(
            SecretStore::load(dir.path()).unwrap().get("my_key"),
            Some("second")
        );
    }

    #[test]
    fn set_get_delete_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SecretStore::load(dir.path()).unwrap();

        store.set("my_key", "my_value", dir.path()).unwrap();
        assert_eq!(
            store.get("my_key"),
            Some("my_value"),
            "should get back what was set"
        );

        let reloaded = SecretStore::load(dir.path()).unwrap();
        assert_eq!(
            reloaded.get("my_key"),
            Some("my_value"),
            "should persist across loads"
        );

        let mut store2 = reloaded;
        store2.delete("my_key", dir.path()).unwrap();
        assert!(
            store2.get("my_key").is_none(),
            "should be gone after delete"
        );

        let reloaded2 = SecretStore::load(dir.path()).unwrap();
        assert!(
            reloaded2.get("my_key").is_none(),
            "deletion should persist across loads"
        );
    }

    #[test]
    fn decrypt_short_ciphertext_returns_error() {
        let key: [u8; 32] = [0_u8; 32];
        let short_data = vec![0_u8; 5];
        let result = decrypt(&short_data, &key);
        assert!(result.is_err(), "short ciphertext should error");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("too short"),
            "error should mention too short: {err}"
        );
    }

    #[test]
    fn load_with_wrong_key_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SecretStore::load(dir.path()).unwrap();
        store.set("my_key", "my_value", dir.path()).unwrap();

        let wrong_key = [0xFF_u8; 32];
        std::fs::write(dir.path().join(KEY_FILE), wrong_key).unwrap();

        let result = SecretStore::load(dir.path());
        assert!(result.is_err(), "loading with wrong key should error");
    }

    #[test]
    fn set_overwrites_existing_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SecretStore::load(dir.path()).unwrap();

        store.set("my_key", "original", dir.path()).unwrap();
        store.set("my_key", "updated", dir.path()).unwrap();

        let reloaded = SecretStore::load(dir.path()).unwrap();
        assert_eq!(
            reloaded.get("my_key"),
            Some("updated"),
            "second set should overwrite first"
        );
    }

    #[test]
    fn names_returns_keys_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SecretStore::load(dir.path()).unwrap();

        store.set("beta_key", "val1", dir.path()).unwrap();
        store.set("alpha_key", "val2", dir.path()).unwrap();

        let names = store.names();
        assert_eq!(
            names,
            vec!["alpha_key", "beta_key"],
            "names should be sorted"
        );
    }
}
