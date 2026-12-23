# Design tokens

The UI is re-skinnable because every colour, size and spacing value comes from here. No screen
hard-codes a hex value, and a user can switch theme from settings without a rebuild.

## Files

```
design/
  tokens.json              shared scales, colour roles, contrast rules, component roles
  theme.schema.json        JSON Schema for one theme file
  themes/<id>.json         one file per preset: colours only, light and dark
  validate-themes.mjs      checks every theme, including WCAG contrast
```

## The two layers

**Scales** (`tokens.json`) are the same for every theme: type ramp in `sp`, spacing, corner
radius, elevation, motion durations, icon sizes. A theme cannot change them, which is what stops
a preset from quietly breaking a layout.

**Colour roles** are semantic, not literal. A screen asks for `on_surface_variant`, never for
"grey 700". Every theme must fill all 18 roles for both light and dark, and the validator refuses
a theme that leaves one out.

**Component roles** map a widget to colour and shape tokens: `message_bubble_outbound` is
`primary` on `on_primary` with the `lg` radius. The Android UI reads component roles, so changing
a bubble's look is a token change.

## Adding a theme

1. Copy `themes/default.json` to `themes/<new-id>.json` and change `id`, `name`, `description`.
2. Fill every colour role for both modes.
3. Run `node design/validate-themes.mjs`. It fails on a missing role, a malformed hex value, a
   component role that points at a colour that does not exist, and any text pair below its
   contrast minimum (4.5:1 for text, 3:1 for outlines).
4. Add the id to the app's theme list. The Rust side only validates the id format
   (`unified_core::theme::validate_theme_id`), so the list lives in the UI.

Themes are data, so a future release can ship new ones, or let a user import one, without touching
code. Theme selection is stored as `{ theme_id, mode }` where mode is `system`, `light` or `dark`.

## Contrast rules

| Pair | Minimum |
| --- | --- |
| `on_primary` on `primary` | 4.5:1 |
| `on_primary_container` on `primary_container` | 4.5:1 |
| `on_secondary` on `secondary` | 4.5:1 |
| `on_surface` on `surface` | 4.5:1 |
| `on_surface_variant` on `surface_variant` | 4.5:1 |
| `on_background` on `background` | 4.5:1 |
| `on_error` on `error` | 4.5:1 |
| `on_warning` on `warning` | 4.5:1 |
| `outline` on `surface` | 3:1 |

All five shipped themes pass all 18 checks in both modes: 90 pairs, zero failures.

## How the Android app consumes it

Milestone 2 wraps the JSON in a generated Kotlin object, or reads it at build time with a Gradle
task that emits a `ThemeTokens.kt` with the values inlined, then maps it to a Compose
`MaterialTheme`:

```kotlin
MaterialTheme(
  colorScheme = ColorScheme(
    primary = tokens.colors.primary,
    onPrimary = tokens.colors.onPrimary,
    surface = tokens.colors.surface,
    onSurface = tokens.colors.onSurface,
    // ...
  ),
  typography = Typography(bodyLarge = TextStyle(fontSize = tokens.body.size.sp)),
) { App() }
```

Nothing in the UI may reference a colour literal; a lint rule in milestone 2 should reject
`Color(0xFF...)` outside the token mapping.
