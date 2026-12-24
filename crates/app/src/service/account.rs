//! Account dashboard fetch: reads the CLI's session from the OS keyring,
//! queries Proton's user endpoint with its access token, and reports the
//! result to the service actor.
//!
//! Never refreshes tokens. A stale access token is freshened by running a
//! harmless CLI liveness probe: the CLI itself refreshes its session on a
//! 401 and persists the new tokens to the keyring, so the retry reads a
//! fresh token. Consuming the refresh token here would invalidate the
//! CLI's session and force the user to sign in again.

use std::sync::Arc;

use rusty_drive_core::account::{DEFAULT_ACCOUNT_API, fetch_account_info};
use rusty_drive_core::secret::SessionData;
use rusty_drive_core::{AccountInfo, DriveCli, Error as CoreError, SubprocessCli};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{debug, warn};

use crate::settings::AccountCache;
use crate::uistate::AccountUi;

use super::Internal;

/// Unix seconds of "now" (actor-side stamp for the cached values).
#[doc(hidden)]
pub fn now_unix() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Result of a fetch pass, routed back to the service actor.
#[derive(Debug)]
#[doc(hidden)]
pub enum AccountUpdate {
    /// Live values; the actor caches them in the settings.
    Fresh(AccountUi),
    /// Cached fallback values (the live fetch failed).
    Stale(AccountUi),
    /// Nothing available: no keyring session and no cache.
    None,
}

/// Where the CLI session comes from. The real implementation reads the
/// Secret Service; tests inject scripted sessions.
#[doc(hidden)]
pub trait SessionSource {
    // Consumed generically, never as a dyn object, so the
    // auto-trait-bounds limitation of `async_fn_in_trait` does not apply
    // (same pattern as core's `DriveCli`).
    #[allow(async_fn_in_trait)]
    async fn load(&self) -> Option<SessionData>;
}

/// The production source: the CLI's keyring entry.
#[doc(hidden)]
pub struct KeyringSource;

impl SessionSource for KeyringSource {
    async fn load(&self) -> Option<SessionData> {
        rusty_drive_core::secret::load_session()
            .await
            .ok()
            .flatten()
    }
}

/// One fetch pass: live values when possible, the last known cached
/// values otherwise, nothing when neither exists.
pub(super) async fn account_task(
    cli: Arc<SubprocessCli>,
    cache: Option<AccountCache>,
    internal: UnboundedSender<Internal>,
) {
    let update = fetch_update(&cli, DEFAULT_ACCOUNT_API, &KeyringSource, cache).await;
    let _ = internal.send(Internal::Account(update));
}

/// The fetch orchestration, with the session source and API base injected
/// so tests can drive every path without a keyring or network.
#[doc(hidden)]
pub async fn fetch_update(
    cli: &Arc<SubprocessCli>,
    base_url: &str,
    source: &impl SessionSource,
    cache: Option<AccountCache>,
) -> AccountUpdate {
    let Some(session) = source.load().await else {
        debug!("no session in the keyring; account panel hidden");
        return fallback(cache);
    };
    match fetch_account_info(base_url, &session).await {
        Ok(Some(info)) => fresh(info),
        Ok(None) => fallback(cache),
        Err(CoreError::SessionStale) => {
            // The stored access token was rejected. Run the CLI's own
            // liveness probe: its SDK refreshes the session on a 401 and
            // persists the new tokens before the process exits.
            debug!("stored access token stale; probing the CLI to refresh it");
            let _ = cli.is_authenticated().await;
            let Some(session) = source.load().await else {
                return fallback(cache);
            };
            match fetch_account_info(base_url, &session).await {
                Ok(Some(info)) => fresh(info),
                Ok(None) => fallback(cache),
                Err(e) => {
                    warn!(error = %e, "account fetch retry failed");
                    fallback(cache)
                }
            }
        }
        Err(e) => {
            warn!(error = %e, "account fetch failed");
            fallback(cache)
        }
    }
}

fn fresh(info: AccountInfo) -> AccountUpdate {
    let mut account = AccountUi::from(info);
    account.updated_at = Some(now_unix());
    AccountUpdate::Fresh(account)
}

/// Last known values when a fetch failed; nothing when they never
/// succeeded.
fn fallback(cache: Option<AccountCache>) -> AccountUpdate {
    match cache {
        Some(cache) => {
            let mut account = cache.info;
            account.stale = true;
            AccountUpdate::Stale(account)
        }
        None => AccountUpdate::None,
    }
}
