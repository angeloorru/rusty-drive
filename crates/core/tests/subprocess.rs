use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rusty_drive_core::subprocess::*;

#[test]
fn tail_takes_last_characters() {
    let s = tail_text(b"1234567890", 4);
    assert_eq!(s, "7890");
    let s2 = tail_text(b"ab", 4);
    assert_eq!(s2, "ab");
    assert_eq!(tail_chars("héllo", 3), "llo");
    assert_eq!(tail_chars("abc", 0), "");
}

#[test]
fn uid_results_failure_is_an_error() {
    let ok: serde_json::Value = serde_json::from_str(r#"[{"uid":"u1","ok":true}]"#).unwrap();
    assert!(check_uid_results(&ok, 1).is_ok());
    let partial: serde_json::Value =
        serde_json::from_str(r#"[{"uid":"u1","ok":true},{"uid":"u2","ok":false}]"#).unwrap();
    let err = check_uid_results(&partial, 2).unwrap_err();
    assert!(err.to_string().contains("u2"), "{err}");
}

#[test]
fn uid_results_count_must_match_expected() {
    let empty: serde_json::Value = serde_json::from_str("[]").unwrap();
    assert!(check_uid_results(&empty, 1).is_err(), "empty array");
    let one: serde_json::Value = serde_json::from_str(r#"[{"uid":"u1","ok":true}]"#).unwrap();
    assert!(check_uid_results(&one, 1).is_ok());
    let err = check_uid_results(&one, 2).unwrap_err();
    assert!(err.to_string().contains("2"), "{err}");
    let two: serde_json::Value =
        serde_json::from_str(r#"[{"uid":"u1","ok":true},{"uid":"u2","ok":true}]"#).unwrap();
    assert!(check_uid_results(&two, 2).is_ok());
    assert!(check_uid_results(&two, 1).is_err());
}

#[test]
fn command_line_direct_keeps_program_and_argv() {
    let argv: Vec<OsString> = vec!["filesystem".into(), "list".into(), "--json".into()];
    let (program, args) = command_line(
        SpawnMode::Direct,
        Path::new("/usr/bin/proton-drive"),
        &argv,
        &CliEnv::default(),
    );
    assert_eq!(program, OsString::from("/usr/bin/proton-drive"));
    assert_eq!(args, argv);
}

#[test]
fn command_line_flatpak_host_forwards_env() {
    let env = CliEnv {
        credentials_store: Some("pass".into()),
        cache_dir: Some(PathBuf::from("/cache/x")),
        log_level: Some("debug".into()),
        extra_env: vec![("RD_MOCK_SCENARIO".into(), "drive".into())],
    };
    let argv: Vec<OsString> = vec!["filesystem".into(), "info".into()];
    let (program, args) = command_line(
        SpawnMode::FlatpakHost,
        Path::new("/usr/bin/proton-drive"),
        &argv,
        &env,
    );
    assert_eq!(program, OsString::from("flatpak-spawn"));
    let expect: Vec<OsString> = vec![
        "--host".into(),
        "--env=PROTON_DRIVE_CREDENTIALS_STORE=pass".into(),
        "--env=PROTON_DRIVE_CACHE_DIR=/cache/x".into(),
        "--env=PROTON_DRIVE_LOG_LEVEL=debug".into(),
        "--env=RD_MOCK_SCENARIO=drive".into(),
        "/usr/bin/proton-drive".into(),
        "filesystem".into(),
        "info".into(),
    ];
    assert_eq!(args, expect);
}

#[test]
fn spawn_mode_detects_flatpak_env() {
    // Serialize: env is process-global and other tests run in parallel.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap();
    // SAFETY: guarded by LOCK; single mutation at a time.
    let old = std::env::var_os("FLATPAK_ID");
    unsafe { std::env::remove_var("FLATPAK_ID") };
    assert_eq!(SpawnMode::detect(), SpawnMode::Direct);
    unsafe { std::env::set_var("FLATPAK_ID", "io.github.angeloorru.rusty-drive") };
    assert_eq!(SpawnMode::detect(), SpawnMode::FlatpakHost);
    match old {
        Some(v) => unsafe { std::env::set_var("FLATPAK_ID", v) },
        None => unsafe { std::env::remove_var("FLATPAK_ID") },
    }
}

#[test]
fn with_spawn_mode_overrides_detection() {
    let cli = SubprocessCli::new(PathBuf::from("/usr/bin/env"));
    assert_eq!(cli.spawn_mode(), SpawnMode::detect());
    let cli = cli.with_spawn_mode(SpawnMode::FlatpakHost);
    assert_eq!(cli.spawn_mode(), SpawnMode::FlatpakHost);
}
