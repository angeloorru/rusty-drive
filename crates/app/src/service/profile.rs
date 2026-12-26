//! Profile image (avatar) install, removal, and the published URL. The
//! staging/commit mechanics live in [`crate::profile`]; this module owns
//! the service state and settings around them.

use super::Service;

impl Service {
    /// Install a picked profile image and persist its path in the settings.
    /// The image is staged first, settings are saved, and only then the
    /// previous avatar is replaced, so a save failure never leaves the
    /// settings pointing at a deleted file.
    #[doc(hidden)]
    pub fn set_profile_image(&mut self, path: &str) {
        let src = crate::url::to_path_or_raw(path);
        let staged = match crate::profile::stage(&src) {
            Ok(staged) => staged,
            Err(message) => {
                self.set_profile_error(message);
                return;
            }
        };
        let mut new_settings = self.settings.clone();
        new_settings.profile_image_ext = Some(staged.extension().to_string());
        if let Err(e) = crate::settings::save(&new_settings) {
            staged.cleanup();
            self.set_profile_error(format!("Cannot save settings: {e}"));
            return;
        }
        self.settings = new_settings;
        if let Err(message) = crate::profile::commit(&staged) {
            self.set_profile_error(message);
            return;
        }
        // The path is usually the same on every pick, so bump the
        // version to make the published state change and the UI reload
        // the image.
        self.state.profile_error = None;
        self.profile_image_version = self.profile_image_version.wrapping_add(1);
        self.publish_current();
    }

    /// Remove the installed profile image and clear it from the settings.
    /// Settings are saved before the files go, so a save failure leaves
    /// the avatar and the settings consistent.
    #[doc(hidden)]
    pub fn remove_profile_image(&mut self) {
        let mut new_settings = self.settings.clone();
        new_settings.profile_image_ext = None;
        if let Err(e) = crate::settings::save(&new_settings) {
            self.set_profile_error(format!("Cannot save settings: {e}"));
            return;
        }
        self.settings = new_settings;
        crate::profile::remove();
        // Bump so the published state changes and the UI drops the image.
        self.state.profile_error = None;
        self.profile_image_version = self.profile_image_version.wrapping_add(1);
        self.publish_current();
    }

    /// Record a profile image operation failure and republish.
    #[doc(hidden)]
    pub fn set_profile_error(&mut self, message: impl Into<String>) {
        self.state.profile_error = Some(message.into());
        self.publish_current();
    }

    /// The avatar as a ready `file://` URL with the install generation
    /// in the query, so the UI reloads the same path on every pick.
    /// Percent-encoding happens here, in one place, instead of QML
    /// string building.
    pub(crate) fn profile_image_url(&self) -> Option<String> {
        let ext = self.settings.profile_image_ext.as_deref()?;
        let path = crate::profile::avatar_path(ext);
        let encoded = crate::url::percent_encode_path(&path.display().to_string());
        Some(format!("file://{encoded}?v={}", self.profile_image_version))
    }
}
