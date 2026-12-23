# Design tokens

The token layer is documented next to the files it describes: see [`design/README.md`](../design/README.md).

Short version:

- `design/tokens.json` holds the shared scales (type, spacing, radius, elevation, motion, icon sizes),
  the 18 semantic colour roles every theme must fill, the contrast rules, and the component roles the
  UI reads.
- `design/themes/<id>.json` holds colours only, for light and dark: `default`, `midnight`, `sand`,
  `forest`, `high-contrast`.
- `design/validate-themes.mjs` fails the build on a missing role, a malformed colour, a component
  role that points at a colour that does not exist, or a text pair below its WCAG minimum.

The core stores the user's choice, not the colours: `unified_core::theme::ThemeSelection`
(`{ theme_id, mode }`) with `ThemeMode::System | Light | Dark`, and `validate_theme_id` refuses an id
that could not be a file name. `TOKEN_SCHEMA_VERSION` is `1`; a build that expects a different schema
version must refuse to load the files rather than misread colours.

Adding a theme is a data change: copy a file, change the colours, run the validator, add the id to the
UI's list. No code, no release of the core.
