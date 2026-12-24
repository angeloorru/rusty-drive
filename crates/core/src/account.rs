//! Account dashboard data (email, plan, storage usage).
//!
//! Fetched from Proton's user endpoint with the access token the CLI
//! keeps in the OS keyring. Strictly read-only by design:
//!
//! * The refresh token is never used. Proton refresh tokens are
//!   single-use, and the CLI deletes its stored session when a refresh
//!   fails, so a refresh here would force the user to sign in again.
//! * The access token is refreshed by the CLI itself as it runs; when it
//!   is stale the caller re-runs a harmless CLI command and retries
//!   (see the app's service module), or falls back to cached values.
//!
//! The plan name cannot come from the payments API (the CLI session lacks
//! the `payments` scope), so it is derived from the `Subscribed` service
//! bitmask with conservative labels.

use std::time::Duration;

use serde_json::Value;

use crate::errors::{Error, Result};
use crate::secret::SessionData;

/// Base URL of the account endpoints. Tests point this at a local server.
pub const DEFAULT_ACCOUNT_API: &str = "https://drive.proton.me/api";

/// The API requires an app version header (error 5002 without one); this
/// mirrors what the official web client sends.
const APP_VERSION_HEADER: &str = "web-drive@5.1.0";

/// Upper bound on the whole HTTP fetch.
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

/// Service bits of the `Subscribed` field (same meaning as the
/// `Services` bitmask): 1 mail, 2 drive, 4 vpn, 8 pass, 16 wallet.
const BIT_DRIVE: u32 = 1 << 1;

/// Conservative plan label from the `Subscribed` bitmask. Only the tiers
/// a Drive user commonly has get a name; unusual combinations (business
/// plans, multi-service bundles) fall back to a generic label instead of
/// risking a wrong plan name.
pub fn plan_label(subscribed: u32) -> &'static str {
    match subscribed {
        0 => "Proton Free",
        BIT_DRIVE => "Proton Drive Plus",
        // Mail+drive+vpn, plus pass and/or wallet: the full-service
        // personal plan.
        7 | 15 | 31 => "Proton Unlimited",
        _ => "Proton paid plan",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountInfo {
    pub email: String,
    pub display_name: Option<String>,
    pub used_space: u64,
    pub max_space: u64,
    pub plan: String,
}

/// Fetch account info with the CLI's stored access token.
/// `Err(Error::SessionStale)` means the token was rejected: the caller
/// should let the CLI refresh its session and retry.
pub async fn fetch_account_info(
    base_url: &str,
    session: &SessionData,
) -> Result<Option<AccountInfo>> {
    let client = reqwest::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .build()
        .map_err(|e| Error::Api(format!("cannot build HTTP client: {e}")))?;
    let url = format!("{base_url}/core/v4/users");
    let response = client
        .get(&url)
        .header("x-pm-uid", &session.uid)
        .header("x-pm-appversion", APP_VERSION_HEADER)
        .header("Authorization", format!("Bearer {}", session.access_token))
        .send()
        .await
        .map_err(|e| Error::Api(format!("cannot reach the account API: {e}")))?;
    match response.status() {
        reqwest::StatusCode::UNAUTHORIZED => return Err(Error::SessionStale),
        status if !status.is_success() => {
            return Err(Error::Api(format!("account API returned HTTP {status}")));
        }
        _ => {}
    }
    let body: Value = response
        .json()
        .await
        .map_err(|e| Error::Schema(format!("account API response is not JSON: {e}")))?;
    if body.get("Code").and_then(Value::as_u64) != Some(1000) {
        return Err(Error::Schema(
            "account API response has an unexpected Code".into(),
        ));
    }
    let user = body
        .get("User")
        .ok_or_else(|| Error::Schema("account API response has no User".into()))?;
    let email = user
        .get("Email")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::Schema("account API response has no Email".into()))?
        .to_owned();
    let used_space = user
        .get("UsedSpace")
        .and_then(Value::as_u64)
        .ok_or_else(|| Error::Schema("account API response has no UsedSpace".into()))?;
    let max_space = user
        .get("MaxSpace")
        .and_then(Value::as_u64)
        .ok_or_else(|| Error::Schema("account API response has no MaxSpace".into()))?;
    let display_name = user
        .get("DisplayName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let subscribed = user.get("Subscribed").and_then(Value::as_u64).unwrap_or(0) as u32;
    Ok(Some(AccountInfo {
        email,
        display_name,
        used_space,
        max_space,
        plan: plan_label(subscribed).to_owned(),
    }))
}
