//! Sign-in with a ChatGPT account through Codex's OAuth client.
//!
//! The session is our own (stored under agent-rs's config dir), separate from the
//! Codex CLI's `~/.codex/auth.json`: refresh tokens rotate, so sharing one would
//! sign the other app out.

mod oauth;
mod storage;
mod tokens;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use tokio::sync::Mutex;

pub use oauth::ORIGINATOR;
/// Shared with MCP server sign-in, which runs its own OAuth flow.
pub use oauth::{CallbackServer, generate_pkce, random_token};
pub use tokens::{Account, Tokens};

#[cfg(test)]
pub fn tokens_for_tests(account_id: &str) -> Tokens {
    tokens::test_support::fake_tokens(account_id, u64::MAX / 2)
}

/// Refresh the access token when it has less than this left.
const REFRESH_MARGIN: Duration = Duration::from_secs(300);

/// What an API request needs to authenticate.
pub struct Credentials {
    pub access_token: String,
    pub account_id: String,
}

#[derive(Debug)]
pub enum AuthError {
    /// No usable session; the user has to sign in.
    SignedOut(String),
    Other(String),
}

#[derive(Clone)]
pub struct AuthStore {
    http: reqwest::Client,
    tokens: Arc<Mutex<Option<Tokens>>>,
    persist: bool,
}

impl AuthStore {
    /// Loads the saved session, if any.
    pub fn load(http: reqwest::Client) -> Self {
        Self {
            http,
            tokens: Arc::new(Mutex::new(storage::load())),
            persist: true,
        }
    }

    #[cfg(test)]
    pub fn in_memory(http: reqwest::Client, tokens: Tokens) -> Self {
        Self {
            http,
            tokens: Arc::new(Mutex::new(Some(tokens))),
            persist: false,
        }
    }

    /// The signed-in account, without waiting on a refresh in progress.
    pub fn account(&self) -> Option<Account> {
        self.tokens.try_lock().ok()?.as_ref()?.account().ok()
    }

    /// Returns valid credentials, refreshing the access token when it is about to
    /// expire or when `force_refresh` is set (after a 401).
    pub async fn credentials(&self, force_refresh: bool) -> Result<Credentials, AuthError> {
        // Holding the lock across the refresh keeps concurrent requests from
        // spending the same rotating refresh token twice.
        let mut guard = self.tokens.lock().await;
        let Some(current) = guard.as_ref() else {
            return Err(AuthError::SignedOut("Sign in to continue.".into()));
        };

        if force_refresh || current.expires_within(REFRESH_MARGIN) {
            match oauth::refresh(&self.http, &current.refresh_token).await {
                Ok(fresh) => {
                    let merged = current.merge(fresh).map_err(AuthError::Other)?;
                    self.save(&merged).map_err(AuthError::Other)?;
                    *guard = Some(merged);
                }
                Err(oauth::RefreshError::Rejected(reason)) => {
                    self.forget();
                    *guard = None;
                    return Err(AuthError::SignedOut(format!(
                        "Your session ended ({reason}). Sign in again."
                    )));
                }
                Err(oauth::RefreshError::Failed(msg)) => return Err(AuthError::Other(msg)),
            }
        }

        let tokens = guard.as_ref().expect("tokens present after refresh");
        let account = tokens.account().map_err(AuthError::Other)?;
        Ok(Credentials {
            access_token: tokens.access_token.clone(),
            account_id: account.account_id,
        })
    }

    /// Runs the browser sign-in. `on_url` receives the authorization URL to open.
    pub async fn login(
        &self,
        cancel: Arc<AtomicBool>,
        on_url: impl FnOnce(&str),
    ) -> Result<Account, String> {
        let pkce = oauth::generate_pkce();
        let state = oauth::random_token(32);
        let server = oauth::CallbackServer::bind()?;
        on_url(&oauth::authorize_url(&pkce, &state));

        let code = tokio::task::spawn_blocking(move || server.wait_for_code(&state, &cancel))
            .await
            .map_err(|e| format!("Sign-in was interrupted: {e}"))??;

        let tokens = oauth::exchange_code(&self.http, &code, &pkce).await?;
        let account = tokens.account()?;
        self.save(&tokens)?;
        *self.tokens.lock().await = Some(tokens);
        Ok(account)
    }

    pub async fn sign_out(&self) {
        self.forget();
        *self.tokens.lock().await = None;
    }

    fn save(&self, tokens: &Tokens) -> Result<(), String> {
        if self.persist {
            storage::save(tokens)
        } else {
            Ok(())
        }
    }

    fn forget(&self) {
        if self.persist {
            storage::delete();
        }
    }
}
