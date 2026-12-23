//! Loads `design/tokens.json` and the theme presets, and pushes them into the Slint `Theme` global.
//!
//! The token files are compiled into the binary with `include_str!`, so there is exactly one source
//! of truth for colours and scales and no runtime file lookup on a device.

use std::collections::HashMap;

use serde::Deserialize;
use slint::{Color, ComponentHandle};

use unified_core::theme::{ThemeMode, ThemeSelection};

use crate::{AppWindow, Theme, ThemeRow};

/// The token schema version this build understands.
pub const TOKEN_SCHEMA_VERSION: u32 = 1;

const TOKENS_JSON: &str = include_str!("../../design/tokens.json");

/// Every preset, compiled in. Adding a theme means adding one line here and one file in design/.
const THEME_FILES: &[&str] = &[
    include_str!("../../design/themes/default.json"),
    include_str!("../../design/themes/midnight.json"),
    include_str!("../../design/themes/sand.json"),
    include_str!("../../design/themes/forest.json"),
    include_str!("../../design/themes/high-contrast.json"),
];

#[derive(Debug, Deserialize)]
struct TokensFile {
    schema_version: u32,
    scales: Scales,
}

#[derive(Debug, Deserialize)]
struct Scales {
    typography: HashMap<String, TypeScale>,
    spacing: HashMap<String, u32>,
    radius: HashMap<String, u32>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct TypeScale {
    size_sp: u32,
    line_height_sp: u32,
    weight: u32,
}

#[derive(Debug, Deserialize)]
struct ThemeFile {
    schema_version: u32,
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    colors: Palettes,
}

#[derive(Debug, Deserialize)]
struct Palettes {
    light: HashMap<String, String>,
    dark: HashMap<String, String>,
}

fn tokens() -> Result<TokensFile, String> {
    let parsed: TokensFile =
        serde_json::from_str(TOKENS_JSON).map_err(|error| format!("tokens.json: {error}"))?;
    if parsed.schema_version != TOKEN_SCHEMA_VERSION {
        return Err(format!(
            "tokens.json is version {} but this build expects {TOKEN_SCHEMA_VERSION}",
            parsed.schema_version
        ));
    }
    Ok(parsed)
}

fn themes() -> Result<Vec<ThemeFile>, String> {
    THEME_FILES
        .iter()
        .map(|text| serde_json::from_str::<ThemeFile>(text).map_err(|error| error.to_string()))
        .collect()
}

/// The presets for the settings screen.
pub fn catalog() -> Vec<ThemeRow> {
    match themes() {
        Ok(themes) => themes
            .into_iter()
            .map(|theme| ThemeRow {
                id: theme.id.into(),
                name: theme.name.into(),
                description: theme.description.into(),
            })
            .collect(),
        Err(_) => vec![ThemeRow {
            id: "default".into(),
            name: "Default".into(),
            description: "The built-in palette".into(),
        }],
    }
}

/// Apply a selection to the window.
///
/// Returns an error string instead of failing hard: a broken theme file should leave the previous
/// colours on screen, not stop the app from starting.
pub fn apply(ui: &AppWindow, selection: &ThemeSelection, system_dark: bool) -> Result<(), String> {
    let tokens = tokens()?;
    let themes = themes()?;
    let theme = themes
        .iter()
        .find(|theme| theme.id == selection.theme_id)
        .or_else(|| themes.first())
        .ok_or_else(|| "no themes are compiled in".to_owned())?;

    if theme.schema_version != TOKEN_SCHEMA_VERSION {
        return Err(format!(
            "theme {} is version {} but this build expects {TOKEN_SCHEMA_VERSION}",
            theme.id, theme.schema_version
        ));
    }

    let dark = selection.is_dark(system_dark);
    let palette = if dark { &theme.colors.dark } else { &theme.colors.light };
    apply_palette(ui, palette, dark)?;
    apply_scales(ui, &tokens.scales);
    Ok(())
}

fn apply_palette(
    ui: &AppWindow,
    palette: &HashMap<String, String>,
    dark: bool,
) -> Result<(), String> {
    let theme = ui.global::<Theme>();
    theme.set_dark(dark);
    theme.set_primary(color(palette, "primary")?);
    theme.set_on_primary(color(palette, "on_primary")?);
    theme.set_primary_container(color(palette, "primary_container")?);
    theme.set_on_primary_container(color(palette, "on_primary_container")?);
    theme.set_secondary(color(palette, "secondary")?);
    theme.set_on_secondary(color(palette, "on_secondary")?);
    theme.set_surface(color(palette, "surface")?);
    theme.set_on_surface(color(palette, "on_surface")?);
    theme.set_surface_variant(color(palette, "surface_variant")?);
    theme.set_on_surface_variant(color(palette, "on_surface_variant")?);
    theme.set_background(color(palette, "background")?);
    theme.set_on_background(color(palette, "on_background")?);
    theme.set_outline(color(palette, "outline")?);
    theme.set_error(color(palette, "error")?);
    theme.set_on_error(color(palette, "on_error")?);
    theme.set_success(color(palette, "success")?);
    theme.set_warning(color(palette, "warning")?);
    theme.set_on_warning(color(palette, "on_warning")?);
    Ok(())
}

fn apply_scales(ui: &AppWindow, scales: &Scales) {
    let theme = ui.global::<Theme>();

    let spacing = |name: &str, fallback: f32| -> f32 {
        scales.spacing.get(name).map(|value| *value as f32).unwrap_or(fallback)
    };
    theme.set_space_xs(spacing("xs", 4.0));
    theme.set_space_sm(spacing("sm", 8.0));
    theme.set_space_md(spacing("md", 12.0));
    theme.set_space_lg(spacing("lg", 16.0));
    theme.set_space_xl(spacing("xl", 24.0));

    let radius = |name: &str, fallback: f32| -> f32 {
        scales.radius.get(name).map(|value| *value as f32).unwrap_or(fallback)
    };
    theme.set_radius_sm(radius("sm", 8.0));
    theme.set_radius_md(radius("md", 12.0));
    theme.set_radius_lg(radius("lg", 20.0));
    theme.set_radius_pill(radius("pill", 999.0));

    let size = |name: &str, fallback: f32| -> f32 {
        scales
            .typography
            .get(name)
            .map(|scale| scale.size_sp as f32)
            .unwrap_or(fallback)
    };
    theme.set_font_display(size("display", 32.0));
    theme.set_font_headline(size("headline", 24.0));
    theme.set_font_title(size("title", 18.0));
    theme.set_font_body(size("body", 15.0));
    theme.set_font_label(size("label", 13.0));
}

/// Parse `#rrggbb`.
fn color(palette: &HashMap<String, String>, role: &str) -> Result<Color, String> {
    let raw = palette
        .get(role)
        .ok_or_else(|| format!("the palette has no {role}"))?;
    let hex = raw.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return Err(format!("{role} is not a #rrggbb colour: {raw}"));
    }
    let channel = |offset: usize| -> Result<u8, String> {
        u8::from_str_radix(&hex[offset..offset + 2], 16)
            .map_err(|error| format!("{role} is not a #rrggbb colour: {error}"))
    };
    Ok(Color::from_rgb_u8(channel(0)?, channel(2)?, channel(4)?))
}

/// The mode stored in the vault as a number the settings screen can bind to.
pub fn mode_index(mode: ThemeMode) -> i32 {
    match mode {
        ThemeMode::System => 0,
        ThemeMode::Light => 1,
        ThemeMode::Dark => 2,
    }
}

/// Read the settings screen's number back into a mode.
pub fn mode_from_index(index: i32) -> ThemeMode {
    match index {
        1 => ThemeMode::Light,
        2 => ThemeMode::Dark,
        _ => ThemeMode::System,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_compiled_theme_parses_and_has_both_palettes() {
        let themes = themes().expect("themes parse");
        assert_eq!(themes.len(), THEME_FILES.len());
        for theme in &themes {
            assert_eq!(theme.schema_version, TOKEN_SCHEMA_VERSION);
            for role in ["primary", "on_primary", "surface", "on_surface", "background"] {
                assert!(
                    theme.colors.light.contains_key(role),
                    "{} is missing light {role}",
                    theme.id
                );
                assert!(
                    theme.colors.dark.contains_key(role),
                    "{} is missing dark {role}",
                    theme.id
                );
            }
        }
    }

    #[test]
    fn the_token_scales_parse() {
        let tokens = tokens().expect("tokens parse");
        assert_eq!(tokens.scales.spacing.get("md"), Some(&12));
        assert_eq!(tokens.scales.radius.get("pill"), Some(&999));
        assert_eq!(tokens.scales.typography.get("body").map(|t| t.size_sp), Some(15));
    }

    #[test]
    fn colours_parse_and_reject_junk() {
        let mut palette = HashMap::new();
        palette.insert("primary".to_owned(), "#0B6B53".to_owned());
        assert!(color(&palette, "primary").is_ok());
        assert!(color(&palette, "missing").is_err());
        palette.insert("primary".to_owned(), "teal".to_owned());
        assert!(color(&palette, "primary").is_err());
    }

    #[test]
    fn mode_index_round_trips() {
        for mode in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
            assert_eq!(mode_from_index(mode_index(mode)), mode);
        }
        assert_eq!(mode_from_index(99), ThemeMode::System);
    }
}
