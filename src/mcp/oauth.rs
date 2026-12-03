//! OAuth for remote MCP servers, as the MCP authorization spec (2025-06-18)
//! describes it: a 401's `WWW-Authenticate` points at the server's Protected
//! Resource Metadata (RFC 9728), which names its authorization server, whose
//! metadata (RFC 8414, or OpenID discovery) gives the endpoints. The app
//! registers itself (RFC 7591) when the server allows it, then runs the
//! authorization code flow with PKCE (S256) and the `resource` parameter
//! (RFC 8707). The pieces here are plain HTTP calls; `signin.rs` runs them
//! in order and `auth.rs` keeps the tokens.

use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::Url;
use reqwest::header::{HeaderMap, WWW_AUTHENTICATE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::client::PROTOCOL_VERSION;
use super::config::is_loopback;

/// What the server said when it turned a request down for want of a token:
/// the parameters of its `WWW-Authenticate: Bearer` challenge.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Challenge {
    /// Where its Protected Resource Metadata is.
    pub resource_metadata: Option<String>,
    /// The scopes it wants, space-separated.
    pub scope: Option<String>,
    /// `invalid_token`, `insufficient_scope`…
    pub error: Option<String>,
}

impl Challenge {
    /// Reads the `Bearer` challenge from a response's `WWW-Authenticate` headers.
    pub fn from_headers(headers: &HeaderMap) -> Self {
        let mut challenge = Self::default();
        for value in headers.get_all(WWW_AUTHENTICATE) {
            let Ok(value) = value.to_str() else {
                continue;
            };
            for (scheme, params) in parse_www_authenticate(value) {
                if !scheme.eq_ignore_ascii_case("bearer") {
                    continue;
                }
                for (key, value) in params {
                    match key.to_ascii_lowercase().as_str() {
                        "resource_metadata" => challenge.resource_metadata = Some(value),
                        "scope" => challenge.scope = Some(value),
                        "error" => challenge.error = Some(value),
                        _ => {}
                    }
                }
            }
        }
        challenge
    }
}

/// Splits a `WWW-Authenticate` value into challenges: a scheme and its
/// `key=value` parameters (quoted values unquoted).
fn parse_www_authenticate(value: &str) -> Vec<(String, Vec<(String, String)>)> {
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0;
    let mut challenges: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let token_end = |c: char| c.is_whitespace() || c == '=' || c == ',';
    loop {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == ',') {
            i += 1;
        }
        if i >= chars.len() {
            return challenges;
        }
        let start = i;
        while i < chars.len() && !token_end(chars[i]) {
            i += 1;
        }
        let token: String = chars[start..i].iter().collect();
        let mut j = i;
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        if j < chars.len() && chars[j] == '=' && !token.is_empty() {
            // A parameter of the current challenge.
            i = j + 1;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            let mut value = String::new();
            if i < chars.len() && chars[i] == '"' {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        i += 1;
                    }
                    value.push(chars[i]);
                    i += 1;
                }
                i += 1; // The closing quote.
            } else {
                while i < chars.len() && chars[i] != ',' && !chars[i].is_whitespace() {
                    value.push(chars[i]);
                    i += 1;
                }
            }
            if let Some((_, params)) = challenges.last_mut() {
                params.push((token, value));
            }
        } else if token.is_empty() {
            i += 1; // A stray `=`.
        } else {
            challenges.push((token, Vec::new()));
        }
    }
}

/// An authorization server's endpoints and what it supports.
#[derive(Clone, Debug, PartialEq)]
pub struct AuthServer {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub scopes_supported: Vec<String>,
    /// How clients with a secret authenticate; empty means the default (`client_secret_basic`).
    pub token_auth_methods: Vec<String>,
}

/// Everything sign-in needs to know about a server.
#[derive(Clone, Debug, PartialEq)]
pub struct Discovery {
    /// The `resource` parameter: the server's canonical URL (RFC 8707).
    pub resource: String,
    /// Scopes the Protected Resource Metadata lists.
    pub resource_scopes: Vec<String>,
    pub server: AuthServer,
}

/// The server's canonical URI for the `resource` parameter: lowercase scheme
/// and host, no query or fragment, no trailing slash on a bare host.
pub fn canonical_resource(url: &Url) -> String {
    let mut url = url.clone();
    url.set_query(None);
    url.set_fragment(None);
    let text = url.to_string();
    if url.path() == "/" {
        text.trim_end_matches('/').to_owned()
    } else {
        text
    }
}

/// `https://host/.well-known/<name><path>`, and for a URL with a path also
/// `https://host/.well-known/<name>` (RFC 9728 and RFC 8414 put the path last).
fn well_known(base: &Url, name: &str) -> Vec<Url> {
    let path = base.path().trim_end_matches('/');
    let mut urls = Vec::new();
    let mut add = |path: &str| {
        let mut url = base.clone();
        url.set_query(None);
        url.set_fragment(None);
        url.set_path(path);
        urls.push(url);
    };
    if !path.is_empty() {
        add(&format!("/.well-known/{name}{path}"));
    }
    add(&format!("/.well-known/{name}"));
    urls
}

/// GETs a metadata document. `None` when it isn't there (any 4xx, or not JSON).
async fn fetch_json(http: &reqwest::Client, url: &Url) -> Result<Option<Value>, String> {
    let response = http
        .get(url.clone())
        .header("Accept", "application/json")
        .header("MCP-Protocol-Version", PROTOCOL_VERSION)
        .send()
        .await
        .map_err(|e| format!("Could not reach {}: {e}", host_of(url)))?;
    let status = response.status();
    if status.is_client_error() {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(format!(
            "{} answered HTTP {} for {}.",
            host_of(url),
            status.as_u16(),
            url.path()
        ));
    }
    Ok(response.json::<Value>().await.ok().filter(Value::is_object))
}

fn host_of(url: &Url) -> String {
    url.host_str().unwrap_or("the server").to_owned()
}

/// Finds the authorization server for the MCP server at `server_url`.
pub async fn discover(
    http: &reqwest::Client,
    server_url: &Url,
    challenge: &Challenge,
) -> Result<Discovery, String> {
    let canonical = canonical_resource(server_url);
    // Protected Resource Metadata: where the 401 said, else the well-known spots.
    let mut candidates = Vec::new();
    if let Some(url) = challenge
        .resource_metadata
        .as_deref()
        .and_then(|u| server_url.join(u).ok())
    {
        candidates.push(url);
    }
    candidates.extend(well_known(server_url, "oauth-protected-resource"));
    let mut resource_metadata = None;
    for url in &candidates {
        if let Some(doc) = fetch_json(http, url).await? {
            resource_metadata = Some(doc);
            break;
        }
    }

    let (resource, resource_scopes, issuer) = match &resource_metadata {
        Some(doc) => {
            let issuer = doc["authorization_servers"]
                .as_array()
                .and_then(|list| list.iter().find_map(Value::as_str))
                .ok_or("The server's resource metadata names no authorization server.")?;
            let issuer = Url::parse(issuer)
                .map_err(|e| format!("The server's authorization server URL is invalid: {e}"))?;
            // Its own name for itself, when it's on the same site.
            let resource = doc["resource"]
                .as_str()
                .and_then(|r| Url::parse(r).ok())
                .filter(|r| r.origin() == server_url.origin())
                .map_or_else(|| canonical.clone(), |r| canonical_resource(&r));
            (resource, strings(&doc["scopes_supported"]), issuer)
        }
        // Servers from before the 2025-06-18 spec: the MCP server's own
        // origin is the authorization server.
        None => {
            let mut origin = server_url.clone();
            origin.set_path("/");
            origin.set_query(None);
            origin.set_fragment(None);
            (canonical, Vec::new(), origin)
        }
    };
    let server = auth_server(http, &issuer, resource_metadata.is_none()).await?;
    Ok(Discovery {
        resource,
        resource_scopes,
        server,
    })
}

/// Reads an authorization server's metadata. `guess` falls back to the
/// default `/authorize`, `/token` and `/register` paths when there is none.
async fn auth_server(
    http: &reqwest::Client,
    issuer: &Url,
    guess: bool,
) -> Result<AuthServer, String> {
    let path = issuer.path().trim_end_matches('/');
    let mut candidates = Vec::new();
    let at = |p: &str| {
        let mut url = issuer.clone();
        url.set_path(p);
        url.set_query(None);
        url.set_fragment(None);
        url
    };
    if path.is_empty() {
        candidates.push(at("/.well-known/oauth-authorization-server"));
        candidates.push(at("/.well-known/openid-configuration"));
    } else {
        candidates.push(at(&format!(
            "/.well-known/oauth-authorization-server{path}"
        )));
        candidates.push(at(&format!("/.well-known/openid-configuration{path}")));
        candidates.push(at(&format!("{path}/.well-known/openid-configuration")));
    }
    let mut doc = None;
    for url in &candidates {
        if let Some(found) = fetch_json(http, url).await? {
            doc = Some(found);
            break;
        }
    }
    let server = match doc {
        Some(doc) => {
            let endpoint = |key: &str| doc[key].as_str().map(str::to_owned);
            let methods = strings(&doc["code_challenge_methods_supported"]);
            if !methods.is_empty() && !methods.iter().any(|m| m == "S256") {
                return Err(
                    "The server's sign-in doesn't support PKCE (S256), which agent-rs requires."
                        .into(),
                );
            }
            AuthServer {
                issuer: endpoint("issuer").unwrap_or_else(|| issuer.to_string()),
                authorization_endpoint: endpoint("authorization_endpoint")
                    .ok_or("The authorization server's metadata has no authorization endpoint.")?,
                token_endpoint: endpoint("token_endpoint")
                    .ok_or("The authorization server's metadata has no token endpoint.")?,
                registration_endpoint: endpoint("registration_endpoint"),
                scopes_supported: strings(&doc["scopes_supported"]),
                token_auth_methods: strings(&doc["token_endpoint_auth_methods_supported"]),
            }
        }
        None if guess => AuthServer {
            issuer: issuer.to_string(),
            authorization_endpoint: at("/authorize").to_string(),
            token_endpoint: at("/token").to_string(),
            registration_endpoint: Some(at("/register").to_string()),
            scopes_supported: Vec::new(),
            token_auth_methods: Vec::new(),
        },
        None => {
            return Err(format!(
                "Couldn't find the sign-in details of {} (its OAuth metadata is missing).",
                host_of(issuer)
            ));
        }
    };
    for endpoint in [
        Some(&server.authorization_endpoint),
        Some(&server.token_endpoint),
        server.registration_endpoint.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        check_endpoint(endpoint)?;
    }
    Ok(server)
}

/// Sign-in endpoints must use HTTPS, except on this computer.
fn check_endpoint(endpoint: &str) -> Result<(), String> {
    let url = Url::parse(endpoint).map_err(|e| format!("Invalid sign-in URL {endpoint}: {e}"))?;
    if url.scheme() == "https" || (url.scheme() == "http" && is_loopback(&url)) {
        Ok(())
    } else {
        Err(format!(
            "The server's sign-in URL {endpoint} doesn't use HTTPS, so agent-rs won't use it."
        ))
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// A client the app registered or was given: who it is to the authorization server.
#[derive(Clone, PartialEq)]
pub struct OAuthClient {
    pub client_id: String,
    pub client_secret: Option<String>,
    /// Send the secret with HTTP Basic auth rather than in the form.
    pub basic_auth: bool,
}

/// Registers the app as a public client (RFC 7591) that redirects to `redirect_uri`.
pub async fn register(
    http: &reqwest::Client,
    endpoint: &str,
    redirect_uri: &str,
    scope: Option<&str>,
) -> Result<OAuthClient, String> {
    let mut body = json!({
        "client_name": "agent-rs",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    if let Some(scope) = scope {
        body["scope"] = json!(scope);
    }
    let response = http
        .post(endpoint)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Could not register agent-rs with the server: {e}"))?;
    let status = response.status();
    let doc: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(format!(
            "The server wouldn't register agent-rs (HTTP {}){}",
            status.as_u16(),
            oauth_error(&doc)
        ));
    }
    let client_id = doc["client_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("The server's registration answer has no client id.")?;
    let client_secret = doc["client_secret"].as_str().map(str::to_owned);
    let basic_auth = doc["token_endpoint_auth_method"].as_str() != Some("client_secret_post");
    Ok(OAuthClient {
        client_id: client_id.to_owned(),
        client_secret,
        basic_auth,
    })
}

/// `: description` from an OAuth error answer, or nothing.
fn oauth_error(doc: &Value) -> String {
    let code = doc["error"].as_str();
    let description = doc["error_description"].as_str();
    match (code, description) {
        (_, Some(description)) => format!(": {description}"),
        (Some(code), None) => format!(": {}", code.replace('_', " ")),
        (None, None) => ".".into(),
    }
}

/// What the browser opens to sign in.
pub struct AuthorizeRequest<'a> {
    pub endpoint: &'a str,
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub code_challenge: &'a str,
    pub state: &'a str,
    pub scope: Option<&'a str>,
    pub resource: &'a str,
}

impl AuthorizeRequest<'_> {
    pub fn url(&self) -> Result<String, String> {
        let mut url = Url::parse(self.endpoint)
            .map_err(|e| format!("Invalid authorization URL {}: {e}", self.endpoint))?;
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("response_type", "code")
                .append_pair("client_id", self.client_id)
                .append_pair("redirect_uri", self.redirect_uri)
                .append_pair("code_challenge", self.code_challenge)
                .append_pair("code_challenge_method", "S256")
                .append_pair("state", self.state)
                .append_pair("resource", self.resource);
            if let Some(scope) = self.scope {
                query.append_pair("scope", scope);
            }
        }
        Ok(url.into())
    }
}

/// Tokens for one server. Never logged.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenSet {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Unix seconds; `None` when the server didn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl TokenSet {
    /// Expired, or will be within `margin` seconds.
    pub fn expires_within(&self, margin: u64) -> bool {
        self.expires_at
            .is_some_and(|at| now().saturating_add(margin) >= at)
    }

    fn from_response(doc: &Value) -> Result<Self, String> {
        let access_token = doc["access_token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or("The server's token answer has no access token.")?;
        if let Some(kind) = doc["token_type"].as_str()
            && !kind.eq_ignore_ascii_case("bearer")
        {
            return Err(format!(
                "The server issued a `{kind}` token; agent-rs needs a bearer token."
            ));
        }
        Ok(Self {
            access_token: access_token.to_owned(),
            refresh_token: doc["refresh_token"].as_str().map(str::to_owned),
            expires_at: doc["expires_in"]
                .as_u64()
                .map(|secs| now().saturating_add(secs)),
            scope: doc["scope"].as_str().map(str::to_owned),
        })
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Why a token request failed.
#[derive(Debug, PartialEq)]
pub enum TokenError {
    /// The grant is no good any more; the user has to sign in again.
    Rejected(String),
    /// Network or server trouble; trying again later may work.
    Failed(String),
}

impl TokenError {
    pub fn message(&self) -> &str {
        match self {
            Self::Rejected(m) | Self::Failed(m) => m,
        }
    }
}

/// POSTs a token request: `form` plus the client's credentials.
async fn token_request(
    http: &reqwest::Client,
    endpoint: &str,
    client: &OAuthClient,
    mut form: Vec<(&str, String)>,
) -> Result<TokenSet, TokenError> {
    let mut request = http.post(endpoint).header("Accept", "application/json");
    match &client.client_secret {
        Some(secret) if client.basic_auth => {
            request = request.basic_auth(&client.client_id, Some(secret));
        }
        Some(secret) => {
            form.push(("client_id", client.client_id.clone()));
            form.push(("client_secret", secret.clone()));
        }
        None => form.push(("client_id", client.client_id.clone())),
    }
    let response = request
        .form(&form)
        .send()
        .await
        .map_err(|e| TokenError::Failed(format!("Could not reach the sign-in server: {e}")))?;
    let status = response.status();
    let doc: Value = response.json().await.unwrap_or(Value::Null);
    if status.is_success() {
        return TokenSet::from_response(&doc).map_err(TokenError::Failed);
    }
    // Only the OAuth error is surfaced: other text could echo credentials.
    let detail = oauth_error(&doc);
    let rejected = matches!(
        doc["error"].as_str(),
        Some("invalid_grant" | "invalid_client" | "unauthorized_client")
    ) || status == reqwest::StatusCode::UNAUTHORIZED;
    let message = format!("Sign-in failed (HTTP {}){detail}", status.as_u16());
    Err(if rejected {
        TokenError::Rejected(message)
    } else {
        TokenError::Failed(message)
    })
}

/// Trades the authorization code for tokens.
pub async fn exchange_code(
    http: &reqwest::Client,
    token_endpoint: &str,
    client: &OAuthClient,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    resource: &str,
) -> Result<TokenSet, String> {
    let form = vec![
        ("grant_type", "authorization_code".to_owned()),
        ("code", code.to_owned()),
        ("redirect_uri", redirect_uri.to_owned()),
        ("code_verifier", verifier.to_owned()),
        ("resource", resource.to_owned()),
    ];
    token_request(http, token_endpoint, client, form)
        .await
        .map_err(|e| e.message().to_owned())
}

/// Gets a new access token with the refresh token. The old refresh token is
/// kept when the server doesn't send a new one.
pub async fn refresh(
    http: &reqwest::Client,
    token_endpoint: &str,
    client: &OAuthClient,
    refresh_token: &str,
    resource: &str,
) -> Result<TokenSet, TokenError> {
    let form = vec![
        ("grant_type", "refresh_token".to_owned()),
        ("refresh_token", refresh_token.to_owned()),
        ("resource", resource.to_owned()),
    ];
    let mut tokens = token_request(http, token_endpoint, client, form).await?;
    if tokens.refresh_token.is_none() {
        tokens.refresh_token = Some(refresh_token.to_owned());
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    fn challenge(values: &[&str]) -> Challenge {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(WWW_AUTHENTICATE, HeaderValue::from_str(value).unwrap());
        }
        Challenge::from_headers(&headers)
    }

    #[test]
    fn reads_bearer_challenges() {
        let c = challenge(&[
            r#"Bearer realm="mcp", resource_metadata="https://x.example/.well-known/oauth-protected-resource/mcp", scope="files:read files:write""#,
        ]);
        assert_eq!(
            c.resource_metadata.as_deref(),
            Some("https://x.example/.well-known/oauth-protected-resource/mcp")
        );
        assert_eq!(c.scope.as_deref(), Some("files:read files:write"));

        // Several challenges in one header, unquoted values, escapes.
        let c =
            challenge(&[r#"Basic realm="x", Bearer error=insufficient_scope, scope="a \"b\"""#]);
        assert_eq!(c.error.as_deref(), Some("insufficient_scope"));
        assert_eq!(c.scope.as_deref(), Some(r#"a "b""#));
        assert_eq!(c.resource_metadata, None);
        // Only the Bearer challenge counts.
        let c = challenge(&[r#"Basic resource_metadata="https://nope""#, "Bearer"]);
        assert_eq!(c, Challenge::default());
    }

    #[test]
    fn builds_canonical_resources_and_well_known_urls() {
        let url = |s: &str| Url::parse(s).unwrap();
        assert_eq!(
            canonical_resource(&url("HTTPS://MCP.Example.com/")),
            "https://mcp.example.com"
        );
        assert_eq!(
            canonical_resource(&url("https://mcp.example.com/mcp?x=1#frag")),
            "https://mcp.example.com/mcp"
        );
        let found: Vec<String> = well_known(&url("https://a.example/tenant/mcp"), "x")
            .iter()
            .map(Url::to_string)
            .collect();
        assert_eq!(
            found,
            [
                "https://a.example/.well-known/x/tenant/mcp",
                "https://a.example/.well-known/x"
            ]
        );
        assert_eq!(well_known(&url("https://a.example"), "x").len(), 1);
    }

    #[test]
    fn builds_the_authorize_url() {
        let url = AuthorizeRequest {
            endpoint: "https://as.example/authorize?tenant=1",
            client_id: "cid",
            redirect_uri: "http://127.0.0.1:1234/callback",
            code_challenge: "chal",
            state: "st",
            scope: Some("a b"),
            resource: "https://mcp.example/mcp",
        }
        .url()
        .unwrap();
        let url = Url::parse(&url).unwrap();
        let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(q["tenant"], "1");
        assert_eq!(q["response_type"], "code");
        assert_eq!(q["client_id"], "cid");
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:1234/callback");
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["resource"], "https://mcp.example/mcp");
        assert_eq!(q["scope"], "a b");
        assert_eq!(q["state"], "st");
    }

    #[test]
    fn reads_token_answers() {
        let tokens = TokenSet::from_response(
            &json!({"access_token": "a", "token_type": "Bearer", "expires_in": 3600, "refresh_token": "r"}),
        )
        .unwrap();
        assert_eq!(tokens.refresh_token.as_deref(), Some("r"));
        assert!(!tokens.expires_within(60));
        assert!(tokens.expires_within(4000));
        assert!(
            TokenSet::from_response(&json!({"access_token": "a", "token_type": "mac"})).is_err()
        );
        assert!(TokenSet::from_response(&json!({"token_type": "bearer"})).is_err());
    }

    #[test]
    fn requires_https_endpoints_off_this_computer() {
        assert!(check_endpoint("https://as.example/token").is_ok());
        assert!(check_endpoint("http://127.0.0.1:9/token").is_ok());
        assert!(check_endpoint("http://as.example/token").is_err());
    }
}
