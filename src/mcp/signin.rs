//! Signing in to a remote MCP server: find its authorization server, get a
//! client (registered on the spot, kept from last time, or from mcp.json),
//! send the browser to the authorization page, wait for the redirect on a
//! loopback port, and trade the code for tokens.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use reqwest::Url;

use super::auth::{AuthStore, ServerAuth};
use super::config::OAuthConfig;
use super::oauth::{self, AuthorizeRequest, Challenge, Discovery, OAuthClient};
use crate::auth::{CallbackServer, generate_pkce, random_token};

/// Where the browser comes back to: `http://127.0.0.1:<port>/callback`.
const CALLBACK_PATH: &str = "/callback";

/// What to sign in to.
pub struct SignIn {
    pub server: String,
    /// The MCP endpoint.
    pub url: String,
    pub oauth: OAuthConfig,
    /// What the server said when it asked for sign-in, if it did.
    pub challenge: Challenge,
}

/// Runs the whole sign-in and saves the tokens. `on_url` gets the page to
/// open in the browser. Waits up to five minutes for the user; setting
/// `cancel` stops waiting.
pub async fn sign_in(
    http: &reqwest::Client,
    store: &AuthStore,
    request: SignIn,
    cancel: Arc<AtomicBool>,
    on_url: impl FnOnce(&str),
) -> Result<(), String> {
    let server_url = Url::parse(&request.url).map_err(|e| format!("Invalid server URL: {e}"))?;
    let discovery = oauth::discover(http, &server_url, &request.challenge).await?;
    let scope = scope(&request.oauth, &request.challenge, &discovery);
    let (client, callback, redirect_uri, registered) =
        client_and_callback(http, store, &request, &discovery, scope.as_deref()).await?;

    let pkce = generate_pkce();
    let state = random_token(32);
    let url = AuthorizeRequest {
        endpoint: &discovery.server.authorization_endpoint,
        client_id: &client.client_id,
        redirect_uri: &redirect_uri,
        code_challenge: &pkce.challenge,
        state: &state,
        scope: scope.as_deref(),
        resource: &discovery.resource,
    }
    .url()?;
    on_url(&url);

    let code = tokio::task::spawn_blocking(move || callback.wait_for_code(&state, &cancel))
        .await
        .map_err(|e| format!("Sign-in was interrupted: {e}"))??;
    let tokens = oauth::exchange_code(
        http,
        &discovery.server.token_endpoint,
        &client,
        &code,
        &pkce.verifier,
        &redirect_uri,
        &discovery.resource,
    )
    .await?;
    store.put(
        &request.server,
        ServerAuth {
            server_url: request.url.clone(),
            resource: discovery.resource.clone(),
            issuer: discovery.server.issuer.clone(),
            authorization_endpoint: discovery.server.authorization_endpoint.clone(),
            token_endpoint: discovery.server.token_endpoint.clone(),
            client_id: client.client_id.clone(),
            client_secret: client.client_secret.clone(),
            basic_auth: client.basic_auth,
            redirect_uri: Some(redirect_uri),
            registered,
            tokens: Some(tokens),
        },
    )
}

/// The scopes to ask for: from mcp.json, else what the server's challenge
/// named, else what its resource metadata lists; none if nothing says.
fn scope(config: &OAuthConfig, challenge: &Challenge, discovery: &Discovery) -> Option<String> {
    if !config.scopes.is_empty() {
        return Some(config.scopes.join(" "));
    }
    if let Some(scope) = challenge.scope.as_deref().filter(|s| !s.trim().is_empty()) {
        return Some(scope.to_owned());
    }
    (!discovery.resource_scopes.is_empty()).then(|| discovery.resource_scopes.join(" "))
}

fn redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}{CALLBACK_PATH}")
}

fn listen(port: u16, server: &str) -> std::io::Result<CallbackServer> {
    CallbackServer::bind_loopback(
        port,
        CALLBACK_PATH,
        &format!("Signed in to {server}. You can close this tab and go back to agent-rs."),
    )
}

/// The OAuth client to sign in with and a listener for its redirect URI.
/// The bool says whether the app registered the client itself.
async fn client_and_callback(
    http: &reqwest::Client,
    store: &AuthStore,
    request: &SignIn,
    discovery: &Discovery,
    scope: Option<&str>,
) -> Result<(OAuthClient, CallbackServer, String, bool), String> {
    // A client from mcp.json, registered by the user for a fixed or any loopback port.
    if let Some(client_id) = &request.oauth.client_id {
        let methods = &discovery.server.token_auth_methods;
        let client = OAuthClient {
            client_id: client_id.clone(),
            client_secret: request.oauth.client_secret.clone(),
            basic_auth: !(methods.iter().any(|m| m == "client_secret_post")
                && !methods.iter().any(|m| m == "client_secret_basic")),
        };
        let port = request.oauth.callback_port.unwrap_or(0);
        let callback = listen(port, &request.server)
            .map_err(|e| format!("Could not listen for the sign-in on port {port}: {e}"))?;
        let uri = redirect_uri(callback.port());
        return Ok((client, callback, uri, false));
    }

    // The client the app registered last time, on the same port if it's free.
    let previous = store.get(&request.server).filter(|auth| {
        auth.registered
            && auth.issuer == discovery.server.issuer
            && auth.authorization_endpoint == discovery.server.authorization_endpoint
    });
    if let Some(previous) = previous
        && let Some(port) = previous
            .redirect_uri
            .as_deref()
            .and_then(|uri| Url::parse(uri).ok())
            .and_then(|uri| uri.port())
        && let Ok(callback) = listen(port, &request.server)
    {
        let uri = redirect_uri(port);
        return Ok((previous.client(), callback, uri, true));
    }

    let Some(endpoint) = &discovery.server.registration_endpoint else {
        return Err(format!(
            "This server doesn't let apps register themselves, so it needs a client ID. \
             Register an OAuth app with the server, then add \"oauth\": {{\"clientId\": \"…\"}} \
             to “{}” in mcp.json.",
            request.server
        ));
    };
    let callback =
        listen(0, &request.server).map_err(|e| format!("Could not listen for the sign-in: {e}"))?;
    let uri = redirect_uri(callback.port());
    let client = oauth::register(http, endpoint, &uri, scope).await?;
    Ok((client, callback, uri, true))
}
