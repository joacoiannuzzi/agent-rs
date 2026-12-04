//! Sign-in state for remote MCP servers, kept in
//! `<config dir>/agent-rs/mcp-auth.json` (readable only by the user, written
//! atomically): per server, the client the app registered or was given, the
//! token endpoint, and the tokens. It is separate from `mcp.json`, which the
//! user edits and may share, and from the ChatGPT session. Nothing here is
//! logged.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use super::oauth::{self, OAuthClient, TokenError, TokenSet};
use crate::fs_util::write_private;
use crate::logging;

/// Refresh an access token when it has less than this many seconds left.
const REFRESH_MARGIN: u64 = 60;

/// Where the sign-ins are saved, if the OS has a config directory.
pub fn path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("agent-rs").join("mcp-auth.json"))
}

/// One server's sign-in.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerAuth {
    /// The MCP server URL these were issued for. They are only ever sent there.
    pub server_url: String,
    /// The `resource` the tokens were asked for.
    pub resource: String,
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub basic_auth: bool,
    /// The redirect URI the client was registered with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
    /// The app registered this client itself (rather than reading it from mcp.json).
    #[serde(default)]
    pub registered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<TokenSet>,
}

impl ServerAuth {
    pub fn client(&self) -> OAuthClient {
        OAuthClient {
            client_id: self.client_id.clone(),
            client_secret: self.client_secret.clone(),
            basic_auth: self.basic_auth,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct AuthFile {
    #[serde(default)]
    servers: BTreeMap<String, ServerAuth>,
}

/// Every server's sign-in, shared by the manager and the connections.
pub struct AuthStore {
    /// `None` keeps everything in memory (tests).
    path: Option<PathBuf>,
    data: Mutex<AuthFile>,
    /// Held while refreshing, so two requests don't spend one refresh token twice.
    refreshing: tokio::sync::Mutex<()>,
}

impl AuthStore {
    /// Reads the saved sign-ins. A missing or unreadable file means none.
    pub fn load() -> Self {
        Self::at(path())
    }

    pub fn at(path: Option<PathBuf>) -> Self {
        let data = path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            path,
            data: Mutex::new(data),
            refreshing: tokio::sync::Mutex::new(()),
        }
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::at(None)
    }

    pub fn get(&self, server: &str) -> Option<ServerAuth> {
        self.lock().servers.get(server).cloned()
    }

    /// The server has tokens for `url`.
    pub fn signed_in(&self, server: &str, url: &str) -> bool {
        self.get(server)
            .is_some_and(|auth| auth.server_url == url && auth.tokens.is_some())
    }

    pub fn put(&self, server: &str, auth: ServerAuth) -> Result<(), String> {
        self.change(|file| {
            file.servers.insert(server.to_owned(), auth);
        })
    }

    /// Forgets a server's tokens; its client registration stays for next time.
    pub fn sign_out(&self, server: &str) -> Result<(), String> {
        self.change(|file| {
            if let Some(auth) = file.servers.get_mut(server) {
                auth.tokens = None;
            }
        })
    }

    /// Forgets everything about a server (it was removed).
    pub fn forget(&self, server: &str) -> Result<(), String> {
        self.change(|file| {
            file.servers.remove(server);
        })
    }

    /// Moves a server's sign-in to its new name.
    pub fn rename(&self, old: &str, new: &str) -> Result<(), String> {
        self.change(|file| {
            if let Some(auth) = file.servers.remove(old) {
                file.servers.insert(new.to_owned(), auth);
            }
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, AuthFile> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut AuthFile)) -> Result<(), String> {
        let mut file = self.lock();
        change(&mut file);
        let Some(path) = &self.path else {
            return Ok(());
        };
        let json = serde_json::to_vec_pretty(&*file).map_err(|e| e.to_string())?;
        write_private(path, &json)
    }
}

/// Why no token could be had.
#[derive(Debug, PartialEq)]
pub enum TokenUnavailable {
    /// Not signed in, or the sign-in ended; the user has to sign in again.
    SignInNeeded,
    /// Refreshing failed for now (network trouble).
    Failed(String),
}

/// One server's access tokens, for its HTTP transport.
#[derive(Clone)]
pub struct RemoteAuth {
    pub store: Arc<AuthStore>,
    pub server: String,
    /// The server's URL; tokens issued for another URL aren't used.
    pub url: String,
    pub http: reqwest::Client,
}

impl RemoteAuth {
    /// An access token to send: the saved one, refreshed first when it is
    /// about to expire or when `force` is set (the server turned it down).
    /// `Ok(None)` when the user hasn't signed in.
    pub async fn token(&self, force: bool) -> Result<Option<String>, TokenUnavailable> {
        let _refreshing = self.store.refreshing.lock().await;
        let Some(auth) = self
            .store
            .get(&self.server)
            .filter(|a| a.server_url == self.url)
        else {
            return Ok(None);
        };
        let Some(tokens) = auth.tokens.clone() else {
            return Ok(None);
        };
        if !force && !tokens.expires_within(REFRESH_MARGIN) {
            return Ok(Some(tokens.access_token));
        }
        let Some(refresh_token) = tokens.refresh_token.as_deref() else {
            self.drop_tokens();
            return Err(TokenUnavailable::SignInNeeded);
        };
        match oauth::refresh(
            &self.http,
            &auth.token_endpoint,
            &auth.client(),
            refresh_token,
            &auth.resource,
        )
        .await
        {
            Ok(fresh) => {
                let access = fresh.access_token.clone();
                let mut updated = auth;
                updated.tokens = Some(fresh);
                self.store
                    .put(&self.server, updated)
                    .map_err(TokenUnavailable::Failed)?;
                Ok(Some(access))
            }
            Err(TokenError::Rejected(_)) => {
                self.drop_tokens();
                Err(TokenUnavailable::SignInNeeded)
            }
            Err(TokenError::Failed(message)) => Err(TokenUnavailable::Failed(message)),
        }
    }

    fn drop_tokens(&self) {
        if let Err(e) = self.store.sign_out(&self.server) {
            logging::error!("Could not save MCP sign-ins: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn sample(url: &str, tokens: Option<TokenSet>) -> ServerAuth {
        ServerAuth {
            server_url: url.into(),
            resource: url.into(),
            issuer: "https://as.example".into(),
            authorization_endpoint: "https://as.example/authorize".into(),
            token_endpoint: "https://as.example/token".into(),
            client_id: "cid".into(),
            client_secret: None,
            basic_auth: false,
            redirect_uri: Some("http://127.0.0.1:5000/callback".into()),
            registered: true,
            tokens,
        }
    }

    #[test]
    fn saves_privately_and_forgets() {
        let dir = std::env::temp_dir().join(format!(
            "agent-rs-mcp-auth-{}",
            crate::fs_util::random_hex(6)
        ));
        let path = dir.join("mcp-auth.json");
        let store = AuthStore::at(Some(path.clone()));
        let tokens = TokenSet {
            access_token: "secret-access".into(),
            refresh_token: Some("secret-refresh".into()),
            expires_at: None,
            scope: None,
        };
        store
            .put("web", sample("https://w.example/mcp", Some(tokens)))
            .unwrap();
        assert!(store.signed_in("web", "https://w.example/mcp"));
        assert!(!store.signed_in("web", "https://other.example/mcp"));

        let again = AuthStore::at(Some(path.clone()));
        assert!(again.signed_in("web", "https://w.example/mcp"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        again.rename("web", "web2").unwrap();
        again.sign_out("web2").unwrap();
        let auth = again.get("web2").unwrap();
        assert!(auth.tokens.is_none());
        assert_eq!(auth.client_id, "cid", "the registration stays");
        again.forget("web2").unwrap();
        assert!(AuthStore::at(Some(path)).get("web2").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn tokens_for_another_url_are_not_used() {
        let store = Arc::new(AuthStore::in_memory());
        let tokens = TokenSet {
            access_token: "a".into(),
            refresh_token: None,
            expires_at: None,
            scope: None,
        };
        store
            .put("s", sample("https://a.example/mcp", Some(tokens)))
            .unwrap();
        let auth = |url: &str| RemoteAuth {
            store: store.clone(),
            server: "s".into(),
            url: url.into(),
            http: reqwest::Client::new(),
        };
        assert_eq!(
            auth("https://a.example/mcp").token(false).await,
            Ok(Some("a".into()))
        );
        assert_eq!(
            auth("https://evil.example/mcp").token(false).await,
            Ok(None)
        );
        // Without a refresh token, a turned-down token means signing in again.
        assert_eq!(
            auth("https://a.example/mcp").token(true).await,
            Err(TokenUnavailable::SignInNeeded)
        );
        assert!(!store.signed_in("s", "https://a.example/mcp"));
    }
}
