use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use residuum_config::agent_keys::SharedAgentKeys;
use rmcp::transport::auth::{
    AuthError, AuthorizationManager, AuthorizationRequest, CredentialRefreshGuard, CredentialStore,
    OAuthClientConfig, OAuthState, StoredCredentials,
};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::types::{McpOAuthConfig, McpServerEntry};

const AUTHORIZATION_LIFETIME: Duration = Duration::from_mins(15);

#[derive(Clone)]
pub struct McpOAuthService {
    inner: Arc<OAuthServiceInner>,
}

struct OAuthServiceInner {
    hub_dir: PathBuf,
    store_dir: PathBuf,
    agent_keys: SharedAgentKeys,
    write_lock: Arc<tokio::sync::Mutex<()>>,
    pending: Arc<Mutex<HashMap<String, PendingAuthorization>>>,
    cache: Mutex<Option<StoreCache>>,
    #[cfg(test)]
    decrypt_count: AtomicUsize,
}

struct PendingAuthorization {
    agent: String,
    server: String,
    redirect_uri: String,
    state: OAuthState,
    started: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpOAuthStatus {
    pub authorized: bool,
    pub pending: bool,
}

#[derive(Serialize, Deserialize)]
struct StoredOAuthRecord {
    resource: String,
    redirect_uri: Option<String>,
    credentials: StoredCredentials,
}

impl McpOAuthService {
    #[must_use]
    pub fn new(hub_dir: PathBuf, agent_keys: SharedAgentKeys) -> Self {
        let store_dir = residuum_config::HubPaths::new(&hub_dir).mcp_oauth_dir();
        Self {
            inner: Arc::new(OAuthServiceInner {
                hub_dir,
                store_dir,
                agent_keys,
                write_lock: Arc::new(tokio::sync::Mutex::new(())),
                pending: Arc::new(Mutex::new(HashMap::new())),
                cache: Mutex::new(None),
                #[cfg(test)]
                decrypt_count: AtomicUsize::new(0),
            }),
        }
    }

    pub(crate) fn credential_store(
        &self,
        agent: &str,
        entry: &McpServerEntry,
        redirect_uri: Option<String>,
    ) -> OAuthCredentialStore {
        OAuthCredentialStore {
            service: self.clone(),
            key: credential_key(agent, &entry.name),
            resource: entry.command.clone(),
            configured_client_id: entry
                .oauth
                .as_ref()
                .and_then(|oauth| oauth.client_id.clone()),
            redirect_uri,
        }
    }

    pub async fn status(
        &self,
        agent: &str,
        entry: &McpServerEntry,
    ) -> Result<McpOAuthStatus, AuthError> {
        let authorized = self
            .credential_store(agent, entry, None)
            .load()
            .await?
            .is_some_and(|credentials| credentials.token_response.is_some());
        let mut flows = self.lock_pending();
        let now = Instant::now();
        flows.retain(|_, flow| now.duration_since(flow.started) < AUTHORIZATION_LIFETIME);
        let pending = flows
            .values()
            .any(|pending| pending.agent == agent && pending.server == entry.name);
        Ok(McpOAuthStatus {
            authorized,
            pending,
        })
    }

    pub async fn begin_authorization(
        &self,
        agent: &str,
        entry: &McpServerEntry,
        redirect_uri: &str,
        challenge: Option<String>,
    ) -> anyhow::Result<String> {
        if !entry.supports_oauth() {
            anyhow::bail!("MCP server '{}' is not eligible for OAuth", entry.name);
        }
        validate_redirect_uri(redirect_uri)?;
        let oauth = self.resolve_client_secret(entry).await?;
        let store = self.credential_store(agent, entry, Some(redirect_uri.to_string()));
        let mut manager = AuthorizationManager::new(entry.command.as_str()).await?;
        manager.set_credential_store(store);
        let mut state = OAuthState::Unauthorized(manager);
        let mut request = AuthorizationRequest::new(redirect_uri).with_client_name("Residuum");
        if !oauth.scopes.is_empty() {
            request = request.with_scopes(oauth.scopes.clone());
        }
        if let Some(client_id) = nonempty(oauth.client_id.as_deref()) {
            request = request.with_preregistered_client(client_id);
        }
        if let Some(client_secret) = nonempty(oauth.client_secret.as_deref()) {
            request = request.with_client_secret(client_secret);
        }
        if let Some(metadata_url) = nonempty(oauth.client_metadata_url.as_deref()) {
            request = request.with_client_metadata_url(metadata_url);
        }
        if let Some(challenge) = challenge {
            request = request.with_challenge(challenge);
        }
        state.start_authorization(request).await?;
        let authorization_url = state.get_authorization_url().await?;
        let csrf = query_value(&authorization_url, "state")
            .ok_or_else(|| anyhow::anyhow!("OAuth authorization URL has no state"))?;

        let mut pending = self.lock_pending();
        let now = Instant::now();
        pending.retain(|_, flow| {
            now.duration_since(flow.started) < AUTHORIZATION_LIFETIME
                && !(flow.agent == agent && flow.server == entry.name)
        });
        pending.insert(
            csrf,
            PendingAuthorization {
                agent: agent.to_string(),
                server: entry.name.clone(),
                redirect_uri: redirect_uri.to_string(),
                state,
                started: now,
            },
        );
        Ok(authorization_url)
    }

    pub async fn finish_authorization(&self, agent: &str, query: &str) -> anyhow::Result<String> {
        let csrf = form_query_value(query, "state")
            .ok_or_else(|| anyhow::anyhow!("The OAuth callback has no state"))?;
        let pending = {
            let mut flows = self.lock_pending();
            let valid = flows.get(&csrf).is_some_and(|flow| {
                flow.agent == agent && flow.started.elapsed() < AUTHORIZATION_LIFETIME
            });
            valid.then(|| flows.remove(&csrf)).flatten()
        };
        let Some(mut pending) = pending else {
            anyhow::bail!(
                "This sign-in is unknown, expired, already used, or belongs to another agent. Start it again."
            );
        };
        let callback_url = format!("{}?{query}", pending.redirect_uri);
        let _guard = self.inner.write_lock.lock().await;
        pending.state.handle_callback_url(&callback_url).await?;
        Ok(pending.server)
    }

    pub fn cancel_authorization(&self, agent: &str, server: &str) -> bool {
        let mut pending = self.lock_pending();
        let states: Vec<String> = pending
            .iter()
            .filter(|(_, flow)| flow.agent == agent && flow.server == server)
            .map(|(state, _)| state.clone())
            .collect();
        let cancelled = !states.is_empty();
        for state in states {
            pending.remove(&state);
        }
        cancelled
    }

    pub async fn clear_credentials(
        &self,
        agent: &str,
        entry: &McpServerEntry,
    ) -> Result<(), AuthError> {
        self.cancel_authorization(agent, &entry.name);
        let store = self.credential_store(agent, entry, None);
        let _guard = self.inner.write_lock.lock().await;
        store.clear().await
    }

    pub(crate) async fn restore_client_config(
        &self,
        manager: &mut AuthorizationManager,
        agent: &str,
        entry: &McpServerEntry,
    ) -> anyhow::Result<()> {
        let Some(oauth) = &entry.oauth else {
            return Ok(());
        };
        let Some(client_secret) = nonempty(oauth.client_secret.as_deref()) else {
            return Ok(());
        };
        let client_id = nonempty(oauth.client_id.as_deref())
            .ok_or_else(|| anyhow::anyhow!("OAuth client secret requires a client ID"))?;
        let store = self.credential_store(agent, entry, None);
        let redirect_uri = store
            .redirect_uri()
            .await?
            .or_else(|| oauth.redirect_uri.clone())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Stored OAuth credentials for '{}' have no callback address; reauthorize the server",
                    entry.name
                )
            })?;
        manager.configure_client(
            OAuthClientConfig::new(client_id, redirect_uri).with_client_secret(client_secret),
        )?;
        Ok(())
    }

    async fn resolve_client_secret(
        &self,
        entry: &McpServerEntry,
    ) -> anyhow::Result<McpOAuthConfig> {
        let mut oauth = entry.oauth.clone().unwrap_or_default();
        let Some(secret) = oauth.client_secret.clone() else {
            return Ok(oauth);
        };
        if let Some(name) = secret.strip_prefix("secret:") {
            let dir = self.inner.hub_dir.clone();
            let name = name.to_string();
            let value = residuum_core::util::spawn_blocking_in_span(move || {
                let store = residuum_config::secrets::SecretStore::load(&dir)
                    .map_err(|error| error.to_string())?;
                store
                    .get(&name)
                    .map(str::to_string)
                    .ok_or_else(|| format!("no secret named '{name}'"))
            })
            .await
            .map_err(|error| anyhow::anyhow!("secret store task failed: {error}"))?
            .map_err(|error| anyhow::anyhow!(error))?;
            oauth.client_secret = Some(value);
        } else if residuum_config::agent_keys::has_references(&secret) {
            let snapshot = self.inner.agent_keys.snapshot().await?;
            oauth.client_secret = Some(
                residuum_config::agent_keys::expand_references(&secret, &snapshot.store)
                    .map_err(|error| anyhow::anyhow!(error.to_string()))?,
            );
        }
        Ok(oauth)
    }

    fn lock_pending(&self) -> MutexGuard<'_, HashMap<String, PendingAuthorization>> {
        self.inner
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl OAuthServiceInner {
    fn lock_cache(&self) -> MutexGuard<'_, Option<StoreCache>> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `key`'s cached value if the cache was filled from exactly the encrypted
    /// file currently on disk. The lock is never held across an await or a
    /// blocking decrypt, so it cannot deadlock against `write_lock`.
    fn cached_value(&self, key: &str, fingerprint: Option<&StoreFingerprint>) -> CacheLookup {
        let Some(fingerprint) = fingerprint else {
            return CacheLookup::Miss;
        };
        match self.lock_cache().as_ref() {
            Some(cached) if cached.fingerprint == *fingerprint => {
                CacheLookup::Hit(cached.secrets.get(key).cloned())
            }
            _ => CacheLookup::Miss,
        }
    }

    /// Replace the cache. A late reader may store older contents than a
    /// concurrent writer, but under the older file's fingerprint, which the
    /// next lookup rejects because every write re-encrypts with a fresh nonce.
    fn remember_secrets(
        &self,
        fingerprint: Option<StoreFingerprint>,
        secrets: HashMap<String, String>,
    ) {
        *self.lock_cache() = fingerprint.map(|fingerprint| StoreCache {
            fingerprint,
            secrets,
        });
    }

    #[cfg(test)]
    fn count_decrypt(&self) {
        self.decrypt_count.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Clone)]
pub(crate) struct OAuthCredentialStore {
    service: McpOAuthService,
    key: String,
    resource: String,
    configured_client_id: Option<String>,
    redirect_uri: Option<String>,
}

impl OAuthCredentialStore {
    fn matches(&self, record: &StoredOAuthRecord) -> bool {
        record.resource == self.resource
            && self
                .configured_client_id
                .as_ref()
                .is_none_or(|client_id| record.credentials.client_id == *client_id)
    }

    async fn read_record(&self) -> Result<Option<StoredOAuthRecord>, AuthError> {
        let dir = self.service.inner.store_dir.clone();
        let key = self.key.clone();

        let fingerprint = current_store_fingerprint(&dir).await;
        if let CacheLookup::Hit(value) = self.service.inner.cached_value(&key, fingerprint.as_ref())
        {
            return stored_record(value.as_ref());
        }

        #[cfg(test)]
        self.service.inner.count_decrypt();
        let (fingerprint, secrets) = residuum_core::util::spawn_blocking_in_span(move || {
            // Fingerprint before loading: one taken after could pair the older
            // contents with a newer file and serve them as current forever.
            let fingerprint = store_fingerprint(&dir);
            let store = residuum_config::secrets::SecretStore::load(&dir)
                .map_err(|error| error.to_string())?;
            let secrets = decrypted_secrets(&store);
            Ok::<_, String>((fingerprint, secrets))
        })
        .await
        .map_err(|error| AuthError::CredentialStoreError(error.to_string()))?
        .map_err(AuthError::CredentialStoreError)?;
        let record = stored_record(secrets.get(&key));
        self.service.inner.remember_secrets(fingerprint, secrets);
        record
    }

    async fn redirect_uri(&self) -> Result<Option<String>, AuthError> {
        Ok(self
            .read_record()
            .await?
            .filter(|record| self.matches(record))
            .and_then(|record| record.redirect_uri))
    }

    async fn write_record(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let dir = self.service.inner.store_dir.clone();
        let key = self.key.clone();
        let resource = self.resource.clone();
        let redirect_uri = self.redirect_uri.clone();
        let (fingerprint, secrets) = residuum_core::util::spawn_blocking_in_span(move || {
            let mut store = residuum_config::secrets::SecretStore::load(&dir)
                .map_err(|error| error.to_string())?;
            let previous_redirect = store
                .get(&key)
                .and_then(|stored| serde_json::from_str::<StoredOAuthRecord>(stored).ok())
                .and_then(|record| record.redirect_uri);
            let record = StoredOAuthRecord {
                resource,
                redirect_uri: redirect_uri.or(previous_redirect),
                credentials,
            };
            let json = serde_json::to_string(&record)
                .map_err(|error| format!("couldn't serialize MCP OAuth credentials: {error}"))?;
            store
                .set(&key, &json, &dir)
                .map_err(|error| error.to_string())?;
            Ok::<_, String>((store_fingerprint(&dir), decrypted_secrets(&store)))
        })
        .await
        .map_err(|error| AuthError::CredentialStoreError(error.to_string()))?
        .map_err(AuthError::CredentialStoreError)?;
        self.service.inner.remember_secrets(fingerprint, secrets);
        Ok(())
    }
}

#[async_trait]
impl CredentialStore for OAuthCredentialStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        Ok(self
            .read_record()
            .await?
            .filter(|record| self.matches(record))
            .map(|record| record.credentials))
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        self.write_record(credentials).await
    }

    async fn clear(&self) -> Result<(), AuthError> {
        let dir = self.service.inner.store_dir.clone();
        let key = self.key.clone();
        let (fingerprint, secrets) = residuum_core::util::spawn_blocking_in_span(move || {
            let mut store = residuum_config::secrets::SecretStore::load(&dir)
                .map_err(|error| error.to_string())?;
            if store.get(&key).is_some() {
                store
                    .delete(&key, &dir)
                    .map_err(|error| error.to_string())?;
            }
            Ok::<_, String>((store_fingerprint(&dir), decrypted_secrets(&store)))
        })
        .await
        .map_err(|error| AuthError::CredentialStoreError(error.to_string()))?
        .map_err(AuthError::CredentialStoreError)?;
        self.service.inner.remember_secrets(fingerprint, secrets);
        Ok(())
    }

    async fn on_refresh_token_rejected(
        &self,
        _credentials: &StoredCredentials,
    ) -> Result<(), AuthError> {
        self.clear().await
    }

    async fn acquire_refresh_guard(&self) -> Result<Option<CredentialRefreshGuard>, AuthError> {
        let guard = Arc::clone(&self.service.inner.write_lock)
            .lock_owned()
            .await;
        Ok(Some(CredentialRefreshGuard::new(guard)))
    }
}

/// The encrypted store file's exact bytes. Every save re-encrypts with a fresh
/// nonce, so any change, in or out of this process, changes the fingerprint;
/// comparing it costs a small read but no decrypt.
#[derive(PartialEq, Eq)]
enum StoreFingerprint {
    Absent,
    Contents(Vec<u8>),
}

/// The decrypted contents of one store directory, valid for the fingerprinted
/// file. Shared by every agent through `OAuthServiceInner`.
struct StoreCache {
    fingerprint: StoreFingerprint,
    secrets: HashMap<String, String>,
}

enum CacheLookup {
    Hit(Option<String>),
    Miss,
}

fn store_fingerprint(dir: &Path) -> Option<StoreFingerprint> {
    fingerprint_from(std::fs::read(
        dir.join(residuum_config::secrets::ENCRYPTED_FILE),
    ))
}

async fn current_store_fingerprint(dir: &Path) -> Option<StoreFingerprint> {
    fingerprint_from(tokio::fs::read(dir.join(residuum_config::secrets::ENCRYPTED_FILE)).await)
}

/// `None` when the file can't be read: the cache is then bypassed, so the
/// store load reports the real error instead of serving stale contents.
fn fingerprint_from(read: std::io::Result<Vec<u8>>) -> Option<StoreFingerprint> {
    match read {
        Ok(bytes) => Some(StoreFingerprint::Contents(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Some(StoreFingerprint::Absent)
        }
        Err(_) => None,
    }
}

fn decrypted_secrets(store: &residuum_config::secrets::SecretStore) -> HashMap<String, String> {
    store
        .names()
        .into_iter()
        .filter_map(|name| {
            store
                .get(name)
                .map(|value| (name.to_string(), value.to_string()))
        })
        .collect()
}

fn stored_record(json: Option<&String>) -> Result<Option<StoredOAuthRecord>, AuthError> {
    json.map(|json| serde_json::from_str::<StoredOAuthRecord>(json.as_str()))
        .transpose()
        .map_err(|error| {
            AuthError::CredentialStoreError(format!(
                "stored MCP OAuth credentials are invalid: {error}"
            ))
        })
}

fn credential_key(agent: &str, server: &str) -> String {
    format!("{agent}:{server}")
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn validate_redirect_uri(redirect_uri: &str) -> anyhow::Result<()> {
    let url = url::Url::parse(redirect_uri)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        anyhow::bail!(
            "OAuth callback must be an HTTP(S) URL without credentials, query, or fragment"
        );
    }
    Ok(())
}

fn query_value(url: &str, key: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()?
        .query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

fn form_query_value(query: &str, key: &str) -> Option<String> {
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(name, value)| name == key && !value.is_empty())
        .map(|(_, value)| value.into_owned())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::types::McpTransport;
    use wiremock::matchers::{body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    fn test_service(hub_dir: &Path) -> McpOAuthService {
        McpOAuthService::new(
            hub_dir.to_path_buf(),
            residuum_config::agent_keys::AgentKeys::new_shared(hub_dir.join("agent-keys")),
        )
    }

    fn entry(name: &str, resource: &str, client_id: Option<&str>) -> McpServerEntry {
        McpServerEntry {
            name: name.to_string(),
            command: resource.to_string(),
            args: vec![],
            env: std::collections::BTreeMap::new(),
            transport: McpTransport::Http,
            headers: std::collections::BTreeMap::new(),
            timeout_secs: None,
            oauth: Some(McpOAuthConfig {
                client_id: client_id.map(str::to_string),
                ..McpOAuthConfig::default()
            }),
        }
    }

    fn credentials(client_id: &str) -> StoredCredentials {
        StoredCredentials::new(
            client_id.to_string(),
            None,
            vec!["mcp:read".to_string()],
            Some(1_700_000_000),
        )
        .with_issuer(Some("https://auth.example.com/".to_string()))
    }

    fn query_params(url: &str) -> HashMap<String, String> {
        url::Url::parse(url)
            .unwrap()
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }

    fn form_params(body: &[u8]) -> HashMap<String, String> {
        url::form_urlencoded::parse(body)
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }

    fn callback_query(code: &str, state: &str) -> String {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("code", code)
            .append_pair("state", state)
            .finish()
    }

    #[test]
    fn redirect_validation_rejects_credentials_query_and_fragment() {
        for url in [
            "https://user@example.com/callback",
            "https://example.com/callback?code=secret",
            "https://example.com/callback#fragment",
            "file:///tmp/callback",
        ] {
            assert!(validate_redirect_uri(url).is_err(), "should reject {url}");
        }
        assert!(validate_redirect_uri("http://127.0.0.1:8080/callback").is_ok());
        assert!(validate_redirect_uri("https://example.com/callback").is_ok());
    }

    #[test]
    fn oauth_debug_redacts_client_secret() {
        let oauth = McpOAuthConfig {
            client_secret: Some("super-secret".to_string()),
            ..McpOAuthConfig::default()
        };
        let debug = format!("{oauth:?}");
        assert!(!debug.contains("super-secret"));
        assert!(debug.contains("REDACTED"));
    }

    #[tokio::test]
    async fn credentials_persist_with_redirect_uri_and_clear() {
        let dir = tempfile::tempdir().unwrap();
        let hub_dir = dir.path().join("hub");
        let entry = entry("remote", "https://mcp.example.com/mcp", Some("client-a"));
        let redirect_uri = "http://127.0.0.1:8765/callback";
        let service = test_service(&hub_dir);
        service
            .credential_store("agent", &entry, Some(redirect_uri.to_string()))
            .save(credentials("client-a"))
            .await
            .unwrap();

        let reloaded_service = test_service(&hub_dir);
        let reloaded = reloaded_service.credential_store("agent", &entry, None);
        let stored = reloaded.load().await.unwrap().unwrap();
        assert_eq!(stored.client_id, "client-a");
        assert!(stored.token_response.is_none());
        assert_eq!(stored.granted_scopes, vec!["mcp:read"]);
        assert_eq!(stored.token_received_at, Some(1_700_000_000));
        assert_eq!(stored.issuer.as_deref(), Some("https://auth.example.com/"));
        assert_eq!(
            reloaded.redirect_uri().await.unwrap().as_deref(),
            Some(redirect_uri),
            "a reload without a callback override should retain the original redirect URI"
        );
        assert_eq!(
            reloaded_service.status("agent", &entry).await.unwrap(),
            McpOAuthStatus {
                authorized: false,
                pending: false,
            },
            "a stored record without a token response is not authorized"
        );

        reloaded_service
            .clear_credentials("agent", &entry)
            .await
            .unwrap();
        let after_clear = test_service(&hub_dir).credential_store("agent", &entry, None);
        assert!(after_clear.load().await.unwrap().is_none());
        assert!(after_clear.redirect_uri().await.unwrap().is_none());
        assert_eq!(
            test_service(&hub_dir)
                .status("agent", &entry)
                .await
                .unwrap(),
            McpOAuthStatus {
                authorized: false,
                pending: false,
            }
        );
    }

    #[tokio::test]
    async fn credentials_are_isolated_by_resource_and_configured_client() {
        let dir = tempfile::tempdir().unwrap();
        let hub_dir = dir.path().join("hub");
        let service = test_service(&hub_dir);
        let original = entry("remote", "https://mcp.example.com/mcp", Some("client-a"));
        service
            .credential_store("agent", &original, None)
            .save(credentials("client-a"))
            .await
            .unwrap();

        let other_resource = entry(
            "remote",
            "https://other-mcp.example.com/mcp",
            Some("client-a"),
        );
        let other_client = entry("remote", "https://mcp.example.com/mcp", Some("client-b"));
        for mismatched in [&other_resource, &other_client] {
            let store = service.credential_store("agent", mismatched, None);
            assert!(
                store.load().await.unwrap().is_none(),
                "credentials must not cross resource or configured-client boundaries"
            );
            assert!(store.redirect_uri().await.unwrap().is_none());
        }

        let unconfigured = entry("remote", "https://mcp.example.com/mcp", None);
        assert!(
            service
                .credential_store("agent", &unconfigured, None)
                .load()
                .await
                .unwrap()
                .is_some(),
            "an entry without a configured client ID should load the server's stored client"
        );
        assert!(
            service
                .credential_store("other-agent", &original, None)
                .load()
                .await
                .unwrap()
                .is_none(),
            "credential keys should remain agent-scoped"
        );
        assert!(
            service
                .credential_store("agent", &original, None)
                .load()
                .await
                .unwrap()
                .is_some(),
            "isolated reads must not disturb the matching record"
        );
    }

    #[tokio::test]
    async fn preregistered_pkce_flow_persists_rejects_replay_and_cancels() {
        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let hub_dir = dir.path().join("hub");
        let service = test_service(&hub_dir);
        let resource = format!("{}/mcp", server.uri());
        let issuer = format!("{}/", server.uri());
        let redirect_uri = "http://127.0.0.1:8765/callback";
        let client_id = "preregistered-client";
        let resource_metadata_path = "/.well-known/oauth-protected-resource/mcp";
        let authorization_metadata_path = "/.well-known/oauth-authorization-server";

        Mock::given(method("GET"))
            .and(path(resource_metadata_path))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "resource": resource,
                "authorization_servers": [issuer],
                "scopes_supported": ["mcp:read"]
            })))
            .expect(3)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(authorization_metadata_path))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{}/authorize", server.uri()),
                "token_endpoint": format!("{}/token", server.uri()),
                "registration_endpoint": format!("{}/register", server.uri()),
                "response_types_supported": ["code"],
                "code_challenge_methods_supported": ["S256"],
                "scopes_supported": ["mcp:read", "offline_access"]
            })))
            .expect(3)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/register"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;

        let expected_resource = resource.clone();
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(move |request: &Request| {
                let form = form_params(&request.body);
                form.get("grant_type").map(String::as_str) == Some("authorization_code")
                    && form.get("code").map(String::as_str) == Some("test-authorization-code")
                    && form.get("redirect_uri").map(String::as_str) == Some(redirect_uri)
                    && form.get("client_id").map(String::as_str) == Some(client_id)
                    && form.get("resource").map(String::as_str) == Some(expected_resource.as_str())
                    && form
                        .get("code_verifier")
                        .is_some_and(|verifier| verifier.len() >= 43)
            })
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "test-access-token",
                "refresh_token": "test-refresh-token",
                "token_type": "Bearer",
                "expires_in": 3600,
                "scope": "mcp:read offline_access"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let mut server_entry = entry("remote", &resource, Some(client_id));
        server_entry.oauth = Some(McpOAuthConfig {
            client_id: Some(client_id.to_string()),
            scopes: vec!["mcp:read".to_string()],
            ..McpOAuthConfig::default()
        });
        let challenge = format!(
            r#"Bearer resource_metadata="{}{resource_metadata_path}""#,
            server.uri()
        );
        let authorization_url = service
            .begin_authorization("agent", &server_entry, redirect_uri, Some(challenge))
            .await
            .unwrap();
        let authorization = url::Url::parse(&authorization_url).unwrap();
        assert_eq!(authorization.path(), "/authorize");
        let query = query_params(&authorization_url);
        assert_eq!(query.get("response_type").map(String::as_str), Some("code"));
        assert_eq!(query.get("client_id").map(String::as_str), Some(client_id));
        assert_eq!(
            query.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert!(
            query
                .get("code_challenge")
                .is_some_and(|value| !value.is_empty()),
            "the authorization URL should carry an S256 challenge"
        );
        assert_eq!(
            query.get("redirect_uri").map(String::as_str),
            Some(redirect_uri)
        );
        assert_eq!(
            query.get("resource").map(String::as_str),
            Some(resource.as_str())
        );
        let state = query.get("state").cloned().unwrap();
        assert!(
            !state.is_empty(),
            "the authorization URL should carry state"
        );
        assert_eq!(
            service.status("agent", &server_entry).await.unwrap(),
            McpOAuthStatus {
                authorized: false,
                pending: true,
            }
        );

        let callback = callback_query("test-authorization-code", &state);
        assert_eq!(
            service
                .finish_authorization("agent", &callback)
                .await
                .unwrap(),
            "remote"
        );
        assert_eq!(
            service.status("agent", &server_entry).await.unwrap(),
            McpOAuthStatus {
                authorized: true,
                pending: false,
            }
        );

        let reloaded_service = test_service(&hub_dir);
        let reloaded = reloaded_service.credential_store("agent", &server_entry, None);
        let stored = reloaded.load().await.unwrap().unwrap();
        assert_eq!(stored.client_id, client_id);
        assert_eq!(stored.issuer.as_deref(), Some(issuer.as_str()));
        assert!(stored.token_received_at.is_some());
        assert_eq!(
            reloaded.redirect_uri().await.unwrap().as_deref(),
            Some(redirect_uri)
        );
        let stored_json = serde_json::to_value(&stored).unwrap();
        assert_eq!(
            stored_json
                .pointer("/token_response/access_token")
                .and_then(serde_json::Value::as_str),
            Some("test-access-token")
        );
        assert_eq!(
            stored_json
                .pointer("/token_response/refresh_token")
                .and_then(serde_json::Value::as_str),
            Some("test-refresh-token")
        );

        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(header("authorization", "Bearer test-access-token"))
            .and(body_string_contains("\"method\":\"initialize\""))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "jsonrpc": "2.0",
                "id": 0,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "oauth-http", "version": "1.0" }
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(header("authorization", "Bearer test-access-token"))
            .and(body_string_contains(
                "\"method\":\"notifications/initialized\"",
            ))
            .respond_with(ResponseTemplate::new(202))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(header("authorization", "Bearer test-access-token"))
            .and(body_string_contains("\"method\":\"tools/list\""))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": { "tools": [] }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let client =
            crate::client::McpClient::connect(&server_entry, None, None, Some((&service, "agent")))
                .await
                .unwrap();
        assert!(client.list_tools().await.unwrap().is_empty());
        client.shutdown().await;

        let replay_error = service
            .finish_authorization("agent", &callback)
            .await
            .unwrap_err();
        assert!(
            replay_error.to_string().contains("already used"),
            "a consumed callback should be rejected: {replay_error}"
        );

        let second_url = service
            .begin_authorization(
                "agent",
                &server_entry,
                redirect_uri,
                Some(format!(
                    r#"Bearer resource_metadata="{}{resource_metadata_path}""#,
                    server.uri()
                )),
            )
            .await
            .unwrap();
        let second_state = query_params(&second_url).get("state").cloned().unwrap();
        assert_ne!(second_state, state, "each flow should have fresh state");
        assert!(service.cancel_authorization("agent", "remote"));
        assert!(!service.cancel_authorization("agent", "remote"));
        assert_eq!(
            service.status("agent", &server_entry).await.unwrap(),
            McpOAuthStatus {
                authorized: true,
                pending: false,
            }
        );
        let cancelled_callback = callback_query("unused-code", &second_state);
        assert!(
            service
                .finish_authorization("agent", &cancelled_callback)
                .await
                .is_err(),
            "a cancelled flow should not accept its callback"
        );

        let requests = server.received_requests().await.unwrap();
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.url.path() == resource_metadata_path)
                .count(),
            3
        );
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.url.path() == authorization_metadata_path)
                .count(),
            3
        );
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.url.path() == "/token")
                .count(),
            1,
            "replay and cancellation must not exchange another code"
        );
        assert!(
            requests
                .iter()
                .all(|request| request.url.path() != "/register"),
            "a pre-registered client must skip dynamic registration"
        );
    }

    #[tokio::test]
    async fn loads_of_an_unchanged_store_reuse_the_shared_decryption() {
        let dir = tempfile::tempdir().unwrap();
        let hub_dir = dir.path().join("hub");
        let service = test_service(&hub_dir);
        let server_entry = entry("remote", "https://mcp.example.com/mcp", Some("client-a"));
        service
            .credential_store("agent", &server_entry, None)
            .save(credentials("client-a"))
            .await
            .unwrap();

        let store = service.credential_store("agent", &server_entry, None);
        let stored = store.load().await.unwrap().unwrap();
        assert_eq!(stored.client_id, "client-a");
        let decrypts = service.inner.decrypt_count.load(Ordering::Relaxed);
        assert_eq!(
            decrypts, 0,
            "a save publishes the decrypted map, so the next load must not decrypt again"
        );
        for _ in 0..3 {
            assert_eq!(store.load().await.unwrap().unwrap().client_id, "client-a");
        }
        assert_eq!(
            service.inner.decrypt_count.load(Ordering::Relaxed),
            decrypts,
            "repeated loads of an unchanged store must not decrypt it again"
        );
    }

    #[tokio::test]
    async fn clearing_the_store_is_visible_to_later_loads() {
        let dir = tempfile::tempdir().unwrap();
        let hub_dir = dir.path().join("hub");
        let service = test_service(&hub_dir);
        let server_entry = entry("remote", "https://mcp.example.com/mcp", Some("client-a"));
        service
            .credential_store("agent", &server_entry, None)
            .save(credentials("client-a"))
            .await
            .unwrap();

        service
            .clear_credentials("agent", &server_entry)
            .await
            .unwrap();
        let store = service.credential_store("agent", &server_entry, None);
        assert!(
            store.load().await.unwrap().is_none(),
            "clearing must reach later loads through the shared cache"
        );
        assert!(store.redirect_uri().await.unwrap().is_none());
        assert_eq!(
            service.status("agent", &server_entry).await.unwrap(),
            McpOAuthStatus {
                authorized: false,
                pending: false,
            }
        );
    }

    #[tokio::test]
    async fn an_external_store_change_is_picked_up() {
        let dir = tempfile::tempdir().unwrap();
        let hub_dir = dir.path().join("hub");
        let service = test_service(&hub_dir);
        let server_entry = entry("remote", "https://mcp.example.com/mcp", None);
        service
            .credential_store("agent", &server_entry, None)
            .save(credentials("client-a"))
            .await
            .unwrap();
        assert!(
            service
                .credential_store("agent", &server_entry, None)
                .load()
                .await
                .unwrap()
                .is_some(),
            "the saved record should load and warm the cache"
        );

        // Something outside this process — a CLI, a restored backup —
        // rewrites the encrypted store behind the hub's back.
        let store_dir = residuum_config::HubPaths::new(&hub_dir).mcp_oauth_dir();
        let replacement = StoredOAuthRecord {
            resource: server_entry.command.clone(),
            redirect_uri: None,
            credentials: credentials("client-b"),
        };
        let json = serde_json::to_string(&replacement).unwrap();
        let mut external = residuum_config::secrets::SecretStore::load(&store_dir).unwrap();
        external
            .set(
                credential_key("agent", "remote").as_str(),
                json.as_str(),
                &store_dir,
            )
            .unwrap();

        let reloaded = service
            .credential_store("agent", &server_entry, None)
            .load()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            reloaded.client_id, "client-b",
            "a store changed behind the cache must be re-read from disk"
        );
    }
}
