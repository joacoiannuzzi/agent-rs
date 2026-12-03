//! The OAuth flow Codex uses to sign in with ChatGPT: authorization code + PKCE,
//! with a short-lived callback server on 127.0.0.1:1455.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::Url;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::tokens::{RefreshedTokens, Tokens};

const ISSUER: &str = "https://auth.openai.com";
const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const SCOPE: &str = "openid profile email offline_access";
/// The Codex client id only accepts this callback port.
const CALLBACK_PORT: u16 = 1455;
const CALLBACK_PATH: &str = "/auth/callback";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

/// Sent as `originator` on sign-in and on every API request.
pub const ORIGINATOR: &str = "codex_cli_rs";

pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

pub fn generate_pkce() -> Pkce {
    let verifier = random_token(64);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    Pkce {
        verifier,
        challenge,
    }
}

pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("the OS random number generator failed");
    URL_SAFE_NO_PAD.encode(buf)
}

fn redirect_uri() -> String {
    format!("http://127.0.0.1:{CALLBACK_PORT}{CALLBACK_PATH}")
}

fn token_url() -> String {
    format!("{ISSUER}/oauth/token")
}

pub fn authorize_url(pkce: &Pkce, state: &str) -> String {
    let mut url = Url::parse(&format!("{ISSUER}/oauth/authorize")).expect("static URL");
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_ID)
        .append_pair("redirect_uri", &redirect_uri())
        .append_pair("scope", SCOPE)
        .append_pair("code_challenge", &pkce.challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("id_token_add_organizations", "true")
        .append_pair("codex_cli_simplified_flow", "true")
        .append_pair("state", state)
        .append_pair("originator", ORIGINATOR);
    url.into()
}

/// Local HTTP listener that receives the browser redirect after sign-in.
pub struct CallbackServer {
    listener: TcpListener,
    /// The redirect's path, like `/auth/callback`.
    path: String,
    /// Shown in the browser once the code arrived.
    success: String,
}

impl CallbackServer {
    /// The ChatGPT sign-in's listener, on the port Codex's client id requires.
    pub fn bind() -> Result<Self, String> {
        Self::bind_loopback(
            CALLBACK_PORT,
            CALLBACK_PATH,
            "You're signed in. You can close this tab and go back to agent-rs.",
        )
        .map_err(|e| {
            format!(
                "Could not listen on port {CALLBACK_PORT} ({e}). \
                 Close any other Codex sign-in in progress and try again."
            )
        })
    }

    /// Listens on 127.0.0.1:`port` (0 picks a free port) for a redirect to `path`.
    pub fn bind_loopback(port: u16, path: &str, success: &str) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            path: path.to_owned(),
            success: success.to_owned(),
        })
    }

    /// The port it listens on.
    pub fn port(&self) -> u16 {
        self.listener.local_addr().map_or(0, |addr| addr.port())
    }

    /// Blocks until the browser delivers an authorization code, the user cancels, or it times out.
    pub fn wait_for_code(
        &self,
        expected_state: &str,
        cancel: &AtomicBool,
    ) -> Result<String, String> {
        let started = Instant::now();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Sign-in cancelled.".into());
            }
            if started.elapsed() > LOGIN_TIMEOUT {
                return Err("Sign-in timed out. Try again.".into());
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = self.handle_callback(stream, expected_state) {
                        return result;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(format!("Sign-in callback failed: {e}")),
            }
        }
    }

    /// Handles one browser request. `None` means it wasn't the callback (e.g. a favicon request).
    fn handle_callback(
        &self,
        stream: TcpStream,
        expected_state: &str,
    ) -> Option<Result<String, String>> {
        handle_callback(stream, expected_state, &self.path, &self.success)
    }
}

fn handle_callback(
    mut stream: TcpStream,
    expected_state: &str,
    path: &str,
    success: &str,
) -> Option<Result<String, String>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = [0u8; 8192];
    let n = stream.read(&mut buf).unwrap_or(0);
    let request = String::from_utf8_lossy(&buf[..n]);
    let target = request
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .to_owned();
    let url = Url::parse(&format!("http://localhost{target}")).ok()?;

    if url.path() != path {
        respond(&mut stream, "404 Not Found", "Not found");
        return None;
    }

    let param = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };

    let result = if let Some(error) = param("error") {
        let detail = param("error_description").unwrap_or(error);
        Err(format!("Sign-in failed: {detail}"))
    } else if param("state").as_deref() != Some(expected_state) {
        Err("Sign-in failed: the response did not match this request. Try again.".into())
    } else if let Some(code) = param("code") {
        Ok(code)
    } else {
        Err("Sign-in failed: no authorization code was returned.".into())
    };

    match &result {
        Ok(_) => respond(&mut stream, "200 OK", success),
        Err(msg) => respond(&mut stream, "400 Bad Request", msg),
    }
    Some(result)
}

fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>agent-rs</title>\
         <style>body{{font-family:-apple-system,system-ui,sans-serif;display:flex;height:100vh;\
         margin:0;align-items:center;justify-content:center;background:#1e1d1b;color:#ece9e2}}\
         p{{font-size:18px;max-width:28em;text-align:center}}</style></head>\
         <body><p>{}</p></body></html>",
        html_escape(message)
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub async fn exchange_code(
    http: &reqwest::Client,
    code: &str,
    pkce: &Pkce,
) -> Result<Tokens, String> {
    let redirect = redirect_uri();
    let resp = http
        .post(token_url())
        .form(&[
            ("grant_type", "authorization_code"),
            ("client_id", CLIENT_ID),
            ("code", code),
            ("redirect_uri", redirect.as_str()),
            ("code_verifier", pkce.verifier.as_str()),
        ])
        .send()
        .await
        .map_err(|e| format!("Could not reach auth.openai.com: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(200).collect();
        return Err(format!(
            "Sign-in failed (HTTP {}): {snippet}",
            status.as_u16()
        ));
    }
    resp.json()
        .await
        .map_err(|e| format!("Sign-in returned an unexpected response: {e}"))
}

pub enum RefreshError {
    /// The refresh token is no longer valid; the user has to sign in again.
    Rejected(String),
    /// Network or server trouble; the session may still be valid.
    Failed(String),
}

pub async fn refresh(
    http: &reqwest::Client,
    refresh_token: &str,
) -> Result<RefreshedTokens, RefreshError> {
    let resp = http
        .post(token_url())
        .json(&json!({
            "client_id": CLIENT_ID,
            "grant_type": "refresh_token",
            "refresh_token": refresh_token,
        }))
        .send()
        .await
        .map_err(|e| RefreshError::Failed(format!("Could not refresh the session: {e}")))?;
    let status = resp.status();
    if status.is_success() {
        return resp
            .json()
            .await
            .map_err(|e| RefreshError::Failed(format!("Unexpected refresh response: {e}")));
    }
    // Only the error code is surfaced: the body can echo credential material.
    let body = resp.text().await.unwrap_or_default();
    const REJECTED: [&str; 4] = [
        "refresh_token_expired",
        "refresh_token_reused",
        "refresh_token_invalidated",
        "invalid_grant",
    ];
    if let Some(code) = REJECTED.iter().find(|code| body.contains(*code)) {
        return Err(RefreshError::Rejected(code.replace('_', " ")));
    }
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(RefreshError::Rejected("unauthorized".into()));
    }
    Err(RefreshError::Failed(format!(
        "Could not refresh the session (HTTP {}).",
        status.as_u16()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_is_sha256_of_verifier() {
        let pkce = generate_pkce();
        assert!(pkce.verifier.len() >= 43);
        let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(pkce.verifier.as_bytes()));
        assert_eq!(pkce.challenge, expected);
    }

    #[test]
    fn authorize_url_has_codex_parameters() {
        let pkce = generate_pkce();
        let url = Url::parse(&authorize_url(&pkce, "st4te")).unwrap();
        let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(url.host_str(), Some("auth.openai.com"));
        assert_eq!(url.path(), "/oauth/authorize");
        assert_eq!(q["client_id"], CLIENT_ID);
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:1455/auth/callback");
        assert_eq!(q["code_challenge"], pkce.challenge);
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["state"], "st4te");
        assert_eq!(q["codex_cli_simplified_flow"], "true");
    }
}
