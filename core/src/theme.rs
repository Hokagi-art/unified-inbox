//! Theme selection.
//!
//! The colours themselves live in `design/tokens.json` and `design/themes/*.json`, so the
//! Android UI and any future client read one source of truth instead of hard-coding values.
//! This module only holds what the core has to persist and validate: which preset is chosen
//! and whether it follows the system, light or dark mode.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Version of the design token schema the app expects. Bumping this means the token files
/// changed shape and older builds must refuse to load them rather than misread colours.
pub const TOKEN_SCHEMA_VERSION: u32 = 1;

/// How a theme reacts to the system setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// Follow the system light or dark setting.
    #[default]
    System,
    /// Always use the light palette.
    Light,
    /// Always use the dark palette.
    Dark,
}

impl ThemeMode {
    /// Resolve the mode to an actual palette choice.
    pub fn is_dark(self, system_prefers_dark: bool) -> bool {
        match self {
            ThemeMode::System => system_prefers_dark,
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
        }
    }
}

/// The user's theme choice.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ThemeSelection {
    /// Preset id, matching a file name in `design/themes/`.
    pub theme_id: String,
    /// Light, dark or follow the system.
    pub mode: ThemeMode,
}

impl Default for ThemeSelection {
    fn default() -> Self {
        Self {
            theme_id: "default".to_owned(),
            mode: ThemeMode::System,
        }
    }
}

impl ThemeSelection {
    /// Build a selection, rejecting ids that cannot be a file name.
    pub fn new(theme_id: impl Into<String>, mode: ThemeMode) -> Result<Self> {
        let theme_id = theme_id.into();
        validate_theme_id(&theme_id)?;
        Ok(Self { theme_id, mode })
    }

    /// The preset that ships with the app.
    pub fn default_light() -> Self {
        Self {
            theme_id: "default".to_owned(),
            mode: ThemeMode::Light,
        }
    }

    /// Which palette to paint with right now.
    pub fn is_dark(&self, system_prefers_dark: bool) -> bool {
        self.mode.is_dark(system_prefers_dark)
    }
}

/// Theme ids are lowercase letters, digits, `-` and `_`, up to 48 characters, because they
/// are file names and are also stored in the settings table.
pub fn validate_theme_id(theme_id: &str) -> Result<()> {
    let valid_length = !theme_id.is_empty() && theme_id.len() <= 48;
    let valid_chars = theme_id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if valid_length && valid_chars {
        Ok(())
    } else {
        Err(Error::InvalidPayload(format!(
            "theme id {theme_id:?} must be 1 to 48 characters of a-z, 0-9, '-' or '_'"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_follows_the_system() {
        let selection = ThemeSelection::default();
        assert_eq!(selection.theme_id, "default");
        assert!(selection.is_dark(true));
        assert!(!selection.is_dark(false));
    }

    #[test]
    fn explicit_modes_ignore_the_system() {
        let dark = ThemeSelection::new("midnight", ThemeMode::Dark).unwrap();
        assert!(dark.is_dark(false));
        let light = ThemeSelection::new("sand", ThemeMode::Light).unwrap();
        assert!(!light.is_dark(true));
    }

    #[test]
    fn ids_are_validated() {
        assert!(validate_theme_id("default").is_ok());
        assert!(validate_theme_id("high-contrast_dark").is_ok());
        assert!(validate_theme_id("").is_err());
        assert!(validate_theme_id("Midnight").is_err());
        assert!(validate_theme_id("../etc/passwd").is_err());
        assert!(validate_theme_id(&"a".repeat(49)).is_err());
    }
}
