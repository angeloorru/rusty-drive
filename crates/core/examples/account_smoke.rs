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
    let info = fetch_account_info(DEFAULT_ACCOUNT_API, &session)
        .await?
        .expect("session present implies an account");
    // This example is a manual diagnostic: it shows the signed-in user
    // their own account fields on their own terminal and nothing else.
    // Tokens and the session are never printed.
    // codeql[rust/cleartext-logging]
    println!("email:        {}", info.email);
    // codeql[rust/cleartext-logging]
    println!(
        "name:         {}",
        info.display_name.as_deref().unwrap_or("-")
    );
    // codeql[rust/cleartext-logging]
    println!(
        "storage:      {} / {} bytes",
        info.used_space, info.max_space
    );
    // codeql[rust/cleartext-logging]
    println!("plan:         {}", info.plan);
    Ok(())
}
