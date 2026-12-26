//! Selective sync (exclusions): the picker listing and the exclusion
//! save flow. The engine applies exclusions; this module only browses
//! the remote tree for the picker and persists the user's choices into
//! the pair state db.

use std::collections::HashSet;
use std::sync::Arc;

use rusty_drive_core::{DriveCli, NodeType, RemotePath, SubprocessCli};
use rusty_drive_sync::model::RelPath;
use rusty_drive_sync::state::StateDb;

use super::{Service, user_facing_core_error};
use super::sync::Hint;

impl Service {
    /// The picker's remote base: the configured remote root, or the whole
    /// My Files tree while no pair is configured yet (setup screen).
    fn exclusion_picker_root(&self) -> String {
        self.settings
            .remote_root
            .clone()
            .unwrap_or_else(|| "/my-files".to_owned())
    }

    /// Open the picker and load the remote root listing.
    pub(crate) async fn open_exclusion_picker(&mut self) {
        let Some(cli) = self.cli.clone() else {
            self.state.exclusion_picker.error = Some("CLI client not ready".into());
            self.publish_current();
            return;
        };
        let root = self.exclusion_picker_root();
        let mut picker = crate::uistate::ExclusionPickerUi {
            open: true,
            ..Default::default()
        };
        picker.generation = picker.generation.wrapping_add(1);
        picker.busy = true;
        self.state.exclusion_picker = picker;
        self.publish_current();
        self.fill_exclusion_picker(&cli, &root, "").await;
    }

    /// Load the listing of one remote folder into the picker.
    pub(crate) async fn exclusion_picker_list(&mut self, path: &str) {
        let Some(cli) = self.cli.clone() else {
            self.state.exclusion_picker.error = Some("CLI client not ready".into());
            self.publish_current();
            return;
        };
        let root = self.exclusion_picker_root();
        self.fill_exclusion_picker(&cli, &root, path).await;
    }

    pub(crate) fn close_exclusion_picker(&mut self) {
        if self.state.exclusion_picker != Default::default() {
            self.state.exclusion_picker = Default::default();
            self.publish_current();
        }
    }

    /// List one folder (`path` = "/"-joined rel path, "" = the root) and
    /// put its file/folder rows into the picker state. Rows carry rel
    /// paths so the UI can toggle exclusions without round trips.
    async fn fill_exclusion_picker(&mut self, cli: &Arc<SubprocessCli>, root: &str, path: &str) {
        self.state.exclusion_picker.generation = self.state.exclusion_picker.generation.wrapping_add(1);
        self.state.exclusion_picker.busy = true;
        self.state.exclusion_picker.error = None;
        self.state.exclusion_picker.path = path.to_owned();
        self.state.exclusion_picker.items.clear();
        self.publish_current();

        let nodes = match listing_path(root, path) {
            Ok(rp) => match cli.list(&rp).await {
                Ok(nodes) => nodes,
                Err(e) => {
                    self.state.exclusion_picker.error = Some(user_facing_core_error(&e));
                    self.state.exclusion_picker.busy = false;
                    self.publish_current();
                    return;
                }
            },
            Err(message) => {
                self.state.exclusion_picker.error = Some(message);
                self.state.exclusion_picker.busy = false;
                self.publish_current();
                return;
            }
        };
        let mut items: Vec<crate::uistate::ExclusionItemUi> = Vec::new();
        for node in nodes {
            if !matches!(node.node_type, NodeType::File | NodeType::Folder) {
                continue;
            }
            if node.is_proton_doc() {
                continue; // cloud-native docs never sync at all
            }
            let Some(name) = node.name else {
                continue; // undecryptable: not selectable
            };
            // Same unsyncable-name rules as scan_remote: a name that
            // cannot map to one rel path component is not selectable.
            if name.is_empty()
                || name == "."
                || name == ".."
                || name.contains('/')
                || name.contains('\\')
            {
                continue;
            }
            if path.is_empty() && name == rusty_drive_sync::scan::INTERNAL_DIR {
                continue; // never offer the internal state dir
            }
            let rel = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}/{name}")
            };
            items.push(crate::uistate::ExclusionItemUi {
                is_dir: node.node_type == NodeType::Folder,
                name,
                rel,
            });
        }
        items.sort_by(|a, b| (b.is_dir, &a.name).cmp(&(a.is_dir, &b.name)));
        self.state.exclusion_picker.items = items;
        self.state.exclusion_picker.busy = false;
        self.publish_current();
    }

    /// Replace the exclusion set. Validates every path, writes the pair
    /// state db, and hints the sync loop so the next pass applies it.
    pub(crate) fn set_exclusions(&mut self, paths: &[String]) {
        let mut set: HashSet<RelPath> = HashSet::new();
        for path in paths {
            let segments: Vec<String> = path.split('/').map(|s| s.to_owned()).collect();
            if segments.is_empty()
                || segments
                    .iter()
                    .any(|s| s.is_empty() || s == "." || s == "..")
            {
                self.state.exclusion_picker.error =
                    Some(format!("Invalid folder path: {path}"));
                self.publish_current();
                return;
            }
            set.insert(segments);
        }
        // Top-most entries only: a path under an excluded folder is
        // already covered by the folder's entry (the picker shows such
        // descendants as checked and disabled, so saving them would be
        // redundant).
        let full = set.clone();
        set.retain(|rel| !(1..rel.len()).any(|i| full.contains(&rel[..i].to_vec())));
        let (Some(local), Some(remote)) = (
            self.settings.local_root.clone(),
            self.settings.remote_root.clone(),
        ) else {
            self.state.exclusion_picker.error =
                Some("Start syncing first: exclusions apply to a configured pair".into());
            self.publish_current();
            return;
        };
        let pdir = crate::xdg::pair_dir(&local, &remote);
        let mut db = match StateDb::open(&pdir.join("state.db")) {
            Ok(db) => db,
            Err(e) => {
                self.state.exclusion_picker.error =
                    Some(format!("Cannot open sync state: {e}"));
                self.publish_current();
                return;
            }
        };
        if let Err(e) = db.set_exclusions(&set) {
            self.state.exclusion_picker.error =
                Some(format!("Cannot save exclusions: {e}"));
            self.publish_current();
            return;
        }
        self.sync.excluded = {
            let mut v: Vec<String> = set.iter().map(|r| r.join("/")).collect();
            v.sort();
            v
        };
        // Acknowledge the save: the popup closes on this even when the
        // canonical set did not change.
        self.state.exclusion_picker.save_gen =
            self.state.exclusion_picker.save_gen.wrapping_add(1);
        self.forward_hint(Hint::Sync);
        self.publish_current();
    }
}

/// The exclusion set of one pair, "/"-joined and sorted, for the UI.
/// Missing or unreadable state reads as empty here (display only; the
/// engine fails closed on its own read).
#[doc(hidden)]
pub fn pair_excluded_from_db(local: &str, remote: &str) -> Vec<String> {
    let Ok(db) = StateDb::open(&crate::xdg::pair_dir(local, remote).join("state.db")) else {
        return Vec::new();
    };
    let Ok(exclusions) = db.exclusions() else {
        return Vec::new();
    };
    let mut v: Vec<String> = exclusions.iter().map(|r| r.join("/")).collect();
    v.sort();
    v
}

/// The RemotePath the picker lists: the pair's remote root plus the
/// "/"-joined rel path.
fn listing_path(root: &str, path: &str) -> Result<RemotePath, String> {
    let mut rp = RemotePath::parse(root).map_err(|e| format!("Invalid remote folder: {e}"))?;
    if path.is_empty() {
        return Ok(rp);
    }
    for segment in path.split('/') {
        if segment.is_empty() {
            return Err(format!("Invalid folder path: {path}"));
        }
        rp = rp
            .join(segment)
            .map_err(|e| format!("Invalid folder path: {e}"))?;
    }
    Ok(rp)
}
