//! Service-side session orchestration: startup probing, the login flow,
//! logout, and the missing-CLI recovery path. The background login task
//! state machine itself lives in [`super::login`].

use std::path::Path;
use std::sync::Arc;

use rusty_drive_core::{DriveCli, SubprocessCli, keyring, locate, surface};
use tracing::{debug, error, info, warn};

use crate::uistate::{Screen, SyncState, UiState};

use super::{Service, user_facing_core_error};
use super::login::{LoginEvent, login_task};

impl Service {
    /// The CLI binary vanished mid-session: switch to a newly located
    /// binary when one exists, otherwise show the missing-CLI screen and
    /// stop the loop.
    pub(crate) async fn handle_cli_missing(&mut self, detail: Option<String>) {
        let explicit = self
            .settings
            .cli_path
            .as_ref()
            .map(|p| crate::url::to_path_or_raw(p));
        match locate::locate(explicit.as_deref()) {
            None => {
                warn!("CLI unavailable; showing the missing-CLI screen");
                self.stop_sync_loop().await;
                self.cli = None;
                self.publish(UiState {
                    screen: Screen::CliMissing,
                    error: detail,
                    ..Default::default()
                });
            }
            Some(located) => {
                let current = self.cli.as_ref().map(|c| c.path().to_path_buf());
                if current.as_deref() != Some(located.path.as_path()) {
                    info!(path = %located.path.display(), "CLI moved; switching to the new path");
                    let new_cli = Arc::new(SubprocessCli::new(located.path));
                    self.cli = Some(new_cli.clone());
                    if let (Some(local), Some(remote)) = (
                        self.settings.local_root.clone(),
                        self.settings.remote_root.clone(),
                    ) {
                        self.start_sync_loop(new_cli, &local, &remote).await;
                    }
                }
            }
        }
    }

    #[doc(hidden)]
    pub async fn apply_login_event(&mut self, event: LoginEvent) {
        if event.id() != self.login_gen {
            debug!(
                id = event.id(),
                current = self.login_gen,
                "ignoring stale login event"
            );
            return;
        }
        match event {
            LoginEvent::Url { url, .. } => {
                debug!("sign-in URL available");
                self.state.login_url = Some(url);
                self.publish(self.state.clone());
            }
            LoginEvent::Failed { message, .. } => {
                self.login_cancel = None;
                self.state.busy = false;
                self.state.login_url = None;
                self.state.error = Some(message);
                self.publish(self.state.clone());
            }
            LoginEvent::TimedOut { .. } => {
                self.login_cancel = None;
                self.state.busy = false;
                self.state.login_url = None;
                self.state.error = Some("Login timed out.".into());
                self.publish(self.state.clone());
            }
            LoginEvent::Succeeded { .. } => {
                self.login_cancel = None;
                debug!("login succeeded");
                self.on_authenticated().await;
            }
        }
    }

    /// Cancel an in-flight login (if any) and invalidate its events.
    pub(crate) fn abort_login(&mut self) {
        if let Some(tx) = self.login_cancel.take() {
            let _ = tx.send(true);
        }
        self.login_gen = self.login_gen.wrapping_add(1);
    }

    // ---- startup / login ----

    #[doc(hidden)]
    pub async fn initialize(&mut self) {
        self.abort_login();
        self.stop_sync_loop().await;
        self.sync_gen = self.sync_gen.wrapping_add(1);
        self.cli = None;
        self.sync = SyncState::default();

        let explicit = self
            .settings
            .cli_path
            .as_ref()
            .map(|p| crate::url::to_path_or_raw(p));
        let Some(located) = locate::locate(explicit.as_deref()) else {
            warn!("CLI binary not found");
            self.publish(UiState {
                screen: Screen::CliMissing,
                ..Default::default()
            });
            return;
        };
        debug!(path = %located.path.display(), source = ?located.source, "CLI located");
        let cli = Arc::new(SubprocessCli::new(located.path));

        match cli.version().await {
            Ok(version) => {
                self.cli = Some(cli.clone());
                let surf = surface::Surface::from_cli_version(&version);
                debug!(cli = %version.cli, sdk = %version.sdk, "CLI version");
                let fresh =
                    crate::version::freshness(&surf.version, crate::version::CLI_TESTED_VERSION);
                let mut state = UiState {
                    cli_version: Some(version.cli),
                    cli_untested: !surf.known,
                    cli_tested: Some(crate::version::CLI_TESTED_VERSION.to_owned()),
                    cli_freshness: fresh,
                    ..Default::default()
                };
                if state.cli_untested {
                    warn!("untested CLI version, proceeding with probed surface assumptions");
                }
                match fresh {
                    Some(crate::version::CliFreshness::Outdated) => warn!(
                        installed = %surf.version,
                        tested = crate::version::CLI_TESTED_VERSION,
                        "installed CLI is older than the tested version"
                    ),
                    Some(crate::version::CliFreshness::Newer) => info!(
                        installed = %surf.version,
                        tested = crate::version::CLI_TESTED_VERSION,
                        "installed CLI is newer than the tested version"
                    ),
                    _ => {}
                }

                // Keyring probe only matters when the CLI uses the OS secret
                // store (no credential-store override), and never inside
                // Flatpak (the host CLI owns the keyring).
                let cred_store = cli.env().credentials_store.clone();
                let cred_store_set = cred_store.is_some()
                    || std::env::var_os("PROTON_DRIVE_CREDENTIALS_STORE").is_some();
                if keyring_probe_needed(rusty_drive_core::locate::in_flatpak(), cred_store_set) {
                    match keyring::probe_secret_service(cred_store.as_deref()).await {
                        keyring::KeyringStatus::Available => {}
                        keyring::KeyringStatus::Unavailable => {
                            warn!("no Secret Service provider on the session bus");
                            state.screen = Screen::KeyringHelp;
                            self.publish(state);
                            return;
                        }
                        keyring::KeyringStatus::Unknown(e) => {
                            warn!("keyring probe inconclusive: {e}");
                        }
                    }
                }

                info!("keyring probe done");
                match cli.is_authenticated().await {
                    Ok(true) => {
                        self.state = state;
                        self.on_authenticated().await;
                    }
                    Ok(false) => {
                        info!("not authenticated; showing login");
                        state.screen = Screen::Login;
                        self.publish(state);
                    }
                    Err(e) => {
                        // Offline at startup: stay on login, surface a
                        // friendly error (Retry re-runs initialize).
                        warn!(error = %e, "liveness probe failed");
                        state.screen = Screen::Login;
                        state.error = Some(user_facing_core_error(&e));
                        self.publish(state);
                    }
                }
            }
            Err(e) => {
                error!(error = %e, "cannot run CLI version probe");
                self.publish(UiState {
                    screen: Screen::CliMissing,
                    error: Some(user_facing_core_error(&e)),
                    ..Default::default()
                });
            }
        }
    }

    /// Post-authentication setup shared by startup and a completed login:
    /// show the drive screen, probe autostart, and start the configured
    /// sync pair if there is one.
    async fn on_authenticated(&mut self) {
        info!("authenticated; starting drive session");
        self.state.screen = Screen::Drive;
        self.state.busy = false;
        self.state.error = None;
        self.state.login_url = None;
        self.state.account = None;
        self.refresh_account();
        self.sync = SyncState::default();
        self.sync.autostart = crate::xdg::autostart_entry_exists();
        match (
            self.settings.local_root.clone(),
            self.settings.remote_root.clone(),
            self.cli.clone(),
        ) {
            (Some(local), Some(remote), Some(cli)) => {
                self.start_sync_loop(cli, &local, &remote).await;
            }
            (Some(_), Some(_), None) => {
                self.set_error("CLI not ready");
            }
            _ => {}
        }
        self.publish_current();
    }

    #[doc(hidden)]
    pub async fn begin_login(&mut self) {
        // Cancel and invalidate any previous attempt before starting a new
        // one.
        self.abort_login();
        let id = self.login_gen;

        if self.cli.is_none() {
            self.initialize().await;
            return;
        }

        let mut state = self.state.clone();
        state.busy = true;
        state.error = None;
        state.login_url = None;
        self.publish(state);

        let (attempt, start_err) = match self.cli.as_ref().expect("checked").login().await {
            Ok(attempt) => (Some(attempt), None),
            Err(e) => {
                error!(error = %e, "cannot start login");
                (None, Some(user_facing_core_error(&e)))
            }
        };

        if let Some(err) = start_err {
            let mut state = self.state.clone();
            state.busy = false;
            state.error = Some(err);
            self.publish(state);
            return;
        }

        let attempt = attempt.expect("no error implies an attempt");
        let liveness_cli = Arc::new(SubprocessCli::new(
            self.cli.as_ref().expect("cli").path().to_owned(),
        ));
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        self.login_cancel = Some(cancel_tx);
        tokio::spawn(login_task(
            id,
            attempt,
            liveness_cli,
            self.internal_tx.clone(),
            cancel_rx,
        ));
    }

    #[doc(hidden)]
    pub fn cancel_login(&mut self) {
        self.abort_login();
        let mut state = self.state.clone();
        state.busy = false;
        state.login_url = None;
        self.publish(state);
    }

    #[doc(hidden)]
    pub async fn logout(&mut self) {
        // Stop the sync loop and any in-flight login before signing out.
        self.abort_login();
        self.stop_sync_loop().await;
        self.sync_gen = self.sync_gen.wrapping_add(1);
        self.sync = SyncState::default();
        if let Some(cli) = self.cli.clone() {
            if let Err(e) = cli.logout().await {
                warn!(error = %e, "logout");
            }
        }
        // Drop the cached account data: it belongs to the signed-out
        // account and must not leak into a different account's session.
        self.account_inflight = false;
        if self.settings.account_cache.is_some() {
            let mut new_settings = self.settings.clone();
            new_settings.account_cache = None;
            if let Err(e) = crate::settings::save(&new_settings) {
                warn!(error = %e, "cannot clear account cache on logout");
            } else {
                self.settings = new_settings;
            }
        }
        self.publish(login_reset_state(&self.state));
        // The login footer re-checks the CLI when the page is shown again:
        // the user may have replaced the binary while signed in.
        self.check_cli().await;
    }
}

/// Check that `path` is a regular executable file (SetCliPath validation).
#[doc(hidden)]
pub fn validate_cli_path(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let invalid = || format!("Not an executable file: {}", path.display());
    let meta = std::fs::metadata(path).map_err(|_| invalid())?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Err(invalid());
    }
    Ok(())
}

/// The state published after logout: back to the login screen, keeping
/// the CLI probe fields (version, untested flag, freshness), which are
/// about the binary, not the session.
#[doc(hidden)]
pub fn login_reset_state(current: &UiState) -> UiState {
    UiState {
        screen: Screen::Login,
        cli_version: current.cli_version.clone(),
        cli_untested: current.cli_untested,
        cli_tested: current.cli_tested.clone(),
        cli_freshness: current.cli_freshness,
        ..Default::default()
    }
}

/// Whether the Secret Service keyring probe should run. Inside Flatpak
/// the host CLI owns the keyring, so probing the sandbox bus would
/// wrongly report it missing.
#[doc(hidden)]
pub fn keyring_probe_needed(in_flatpak: bool, cred_store_set: bool) -> bool {
    !in_flatpak && !cred_store_set
}
