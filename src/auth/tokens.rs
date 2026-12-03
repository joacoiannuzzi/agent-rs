use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// OAuth tokens issued by auth.openai.com for the ChatGPT (Codex) client.
#[derive(Clone, Serialize, Deserialize)]
pub struct Tokens {
    pub id_token: String,
    pub access_token: String,
    pub refresh_token: String,
}

/// Fields of a refresh response; the server may omit any of them.
#[derive(Deserialize)]
pub struct RefreshedTokens {
    pub id_token: Option<String>,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
}

/// Who is signed in, read from the id token's claims.
#[derive(Clone, Debug)]
pub struct Account {
    pub account_id: String,
    pub email: Option<String>,
    pub plan: Option<String>,
}

impl Account {
    pub fn label(&self) -> &str {
        self.email.as_deref().unwrap_or("ChatGPT account")
    }

    pub fn initial(&self) -> String {
        self.label()
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".into())
    }
}

impl Tokens {
    pub fn account(&self) -> Result<Account, String> {
        let claims =
            jwt_claims(&self.id_token).ok_or("The sign-in returned an unreadable id token.")?;
        let auth = &claims["https://api.openai.com/auth"];
        let account_id = auth["chatgpt_account_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("This account has no ChatGPT workspace that can use Codex.")?;
        Ok(Account {
            account_id: account_id.to_owned(),
            email: claims["email"].as_str().map(str::to_owned),
            plan: auth["chatgpt_plan_type"].as_str().map(str::to_owned),
        })
    }

    /// True when the access token expires within `margin`. Tokens without a readable
    /// expiry are treated as valid; a 401 still triggers a refresh.
    pub fn expires_within(&self, margin: Duration) -> bool {
        let Some(exp) = jwt_claims(&self.access_token).and_then(|c| c["exp"].as_u64()) else {
            return false;
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        now + margin.as_secs() >= exp
    }

    pub fn merge(&self, fresh: RefreshedTokens) -> Result<Tokens, String> {
        Ok(Tokens {
            id_token: fresh.id_token.unwrap_or_else(|| self.id_token.clone()),
            access_token: fresh
                .access_token
                .ok_or("The refresh response had no access token.")?,
            refresh_token: fresh
                .refresh_token
                .unwrap_or_else(|| self.refresh_token.clone()),
        })
    }
}

/// Decodes a JWT's payload without verifying it; the server verifies tokens, we only read claims.
fn jwt_claims(jwt: &str) -> Option<Value> {
    let payload = jwt.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    pub fn fake_jwt(claims: Value) -> String {
        let enc = |v: &Value| URL_SAFE_NO_PAD.encode(serde_json::to_vec(v).unwrap());
        format!(
            "{}.{}.sig",
            enc(&serde_json::json!({"alg": "none"})),
            enc(&claims)
        )
    }

    pub fn fake_tokens(account_id: &str, exp: u64) -> Tokens {
        Tokens {
            id_token: fake_jwt(serde_json::json!({
                "email": "dev@example.com",
                "https://api.openai.com/auth": {
                    "chatgpt_account_id": account_id,
                    "chatgpt_plan_type": "plus",
                },
            })),
            access_token: fake_jwt(serde_json::json!({ "exp": exp })),
            refresh_token: "refresh".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::fake_tokens;
    use super::*;

    #[test]
    fn reads_account_from_id_token() {
        let account = fake_tokens("acct_123", u64::MAX / 2).account().unwrap();
        assert_eq!(account.account_id, "acct_123");
        assert_eq!(account.label(), "dev@example.com");
        assert_eq!(account.initial(), "D");
        assert_eq!(account.plan.as_deref(), Some("plus"));
    }

    #[test]
    fn detects_expiring_access_token() {
        assert!(fake_tokens("a", 10).expires_within(Duration::from_secs(60)));
        assert!(!fake_tokens("a", u64::MAX / 2).expires_within(Duration::from_secs(60)));
    }

    #[test]
    fn merge_keeps_old_refresh_token_when_omitted() {
        let old = fake_tokens("a", 10);
        let merged = old
            .merge(RefreshedTokens {
                id_token: None,
                access_token: Some("new".into()),
                refresh_token: None,
            })
            .unwrap();
        assert_eq!(merged.access_token, "new");
        assert_eq!(merged.refresh_token, "refresh");
    }
}
