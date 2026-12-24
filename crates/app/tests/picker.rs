//! Pure helpers of the OS folder picker: portal response parsing and the
//! file:// -> local path conversion. The portal call itself needs a live
//! desktop session and is exercised manually.

use std::collections::HashMap;

use rusty_drive::picker::{PickKind, first_uri, portal_open_options, strip_rejected_options};
use rusty_drive::url::file_url_to_path;
use zbus::zvariant::{OwnedValue, Value};

#[test]
fn folder_picks_use_directory_mode() {
    let (directory, title) = PickKind::Folder.portal_options();
    assert!(directory);
    assert_eq!(title, "Choose sync folder");
}

#[test]
fn file_picks_are_single_file_mode() {
    let (directory, title) = PickKind::File.portal_options();
    assert!(!directory);
    assert_eq!(title, "Choose the CLI binary");
}

#[test]
fn folder_picks_send_a_typed_empty_choices_list() {
    let options = portal_open_options(PickKind::Folder);
    let choices = options.get("choices").expect("folder picks send choices");
    assert_eq!(choices.value_signature().to_string(), "a(ssa(ss)s)");
    match choices {
        Value::Array(items) => assert!(items.is_empty()),
        _ => panic!("choices must be an array"),
    }
}

#[test]
fn file_picks_do_not_send_choices() {
    let options = portal_open_options(PickKind::File);
    assert!(!options.contains_key("choices"));
}

#[test]
fn image_picks_are_single_file_mode() {
    let (directory, title) = PickKind::Image.portal_options();
    assert!(!directory);
    assert_eq!(title, "Choose profile image");
}

#[test]
fn image_picks_send_typed_filters() {
    let options = portal_open_options(PickKind::Image);
    assert!(!options.contains_key("choices"));
    let filters = options.get("filters").expect("image picks send filters");
    assert_eq!(filters.value_signature().to_string(), "a(sa(us))");
    let parsed: Vec<(String, Vec<(u32, String)>)> = filters
        .try_clone()
        .expect("static value clones")
        .try_into()
        .expect("filters decode");
    assert_eq!(
        parsed,
        vec![(
            "Images".to_string(),
            vec![
                (0u32, "*.png".to_string()),
                (0u32, "*.jpg".to_string()),
                (0u32, "*.jpeg".to_string()),
                (0u32, "*.PNG".to_string()),
                (0u32, "*.JPG".to_string()),
                (0u32, "*.JPEG".to_string()),
            ],
        )]
    );
}

#[test]
fn folder_and_file_picks_do_not_send_filters() {
    for kind in [PickKind::Folder, PickKind::File] {
        let options = portal_open_options(kind);
        assert!(!options.contains_key("filters"));
    }
}

#[test]
fn optional_options_table_lists_each_kinds_keys() {
    assert_eq!(PickKind::Folder.optional_options(), ["choices"]);
    assert_eq!(PickKind::Image.optional_options(), ["filters"]);
    assert!(PickKind::File.optional_options().is_empty());
}

#[test]
fn invalid_argument_retry_strips_optional_options() {
    let mut folder = portal_open_options(PickKind::Folder);
    assert!(strip_rejected_options(PickKind::Folder, &mut folder));
    assert!(!folder.contains_key("choices"));
    assert_eq!(folder["directory"], Value::from(true));
    assert!(!strip_rejected_options(PickKind::Folder, &mut folder));

    let mut image = portal_open_options(PickKind::Image);
    assert!(strip_rejected_options(PickKind::Image, &mut image));
    assert!(!image.contains_key("filters"));
    assert!(!strip_rejected_options(PickKind::Image, &mut image));

    let mut file = portal_open_options(PickKind::File);
    assert!(!strip_rejected_options(PickKind::File, &mut file));
}

/// Build a portal results map with an optional `uris` string array.
fn uris_map(uris: Option<Vec<&str>>) -> HashMap<String, OwnedValue> {
    let mut map = HashMap::new();
    if let Some(uris) = uris {
        let values: Vec<Value> = uris.iter().map(|u| Value::from(String::from(*u))).collect();
        let arr = Value::Array(zbus::zvariant::Array::from(values));
        map.insert(
            "uris".into(),
            OwnedValue::try_from(arr).expect("static value converts"),
        );
    }
    map
}

#[test]
fn first_uri_returns_the_first_folder_uri() {
    let results = uris_map(Some(vec![
        "file:///home/you/Drive",
        "file:///home/you/Other",
    ]));
    assert_eq!(
        first_uri(&results).as_deref(),
        Some("file:///home/you/Drive")
    );
}

#[test]
fn first_uri_is_none_without_uris() {
    assert_eq!(first_uri(&uris_map(None)), None);
}

#[test]
fn first_uri_is_none_for_a_wrong_type() {
    let mut map = HashMap::new();
    map.insert(
        "uris".into(),
        OwnedValue::try_from(Value::from(42u32)).expect("static value converts"),
    );
    assert_eq!(first_uri(&map), None);
}

#[test]
fn picked_uri_decodes_to_the_local_path() {
    let results = uris_map(Some(vec!["file:///home/you/My%20Drive"]));
    let uri = first_uri(&results).expect("uri");
    assert_eq!(
        file_url_to_path(&uri).map(|p| p.display().to_string()),
        Some("/home/you/My Drive".into())
    );
}
