//! Smoke test for the account dashboard fetch against the real Proton API
//! (not a test target: run with
//! `cargo run -p rusty-drive-core --example account_smoke`).
//!
//! Requires an authenticated session (`proton-drive auth login`). Prints
//! account fields only; tokens are never logged.

use rusty_drive_core::account::{DEFAULT_ACCOUNT_API, fetch_account_info};
use rusty_drive_core::secret::load_session;

#[tokio::main]
async fn main() -> rusty_drive_core::Result<()> {
    let Some(session) = load_session().await? else {
        println!("no session in the keyring");
        return Ok(());
    };
    // The fetch succeeded. Nothing from the account payload is printed:
    // the fetched info (including the email) is treated as sensitive.
    fetch_account_info(DEFAULT_ACCOUNT_API, &session)
        .await?
        .expect("session present implies an account");
    println!("account info fetched: ok");
    Ok(())
}
