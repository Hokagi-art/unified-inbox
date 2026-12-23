#!/usr/bin/env node
/**
 * Validate every theme against the token schema and the contrast requirements.
 *
 * Run it with `node design/validate-themes.mjs`. It exits non-zero on any problem, so CI fails
 * instead of shipping a palette where nobody can read the text.
 */

import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const ROOT = new URL('.', import.meta.url).pathname;
const tokens = JSON.parse(readFileSync(join(ROOT, 'tokens.json'), 'utf8'));
const themeDir = join(ROOT, 'themes');

const problems = [];
const rows = [];

const HEX = /^#[0-9a-fA-F]{6}$/;

for (const fileName of readdirSync(themeDir).filter((name) => name.endsWith('.json')).sort()) {
  const path = join(themeDir, fileName);
  const theme = JSON.parse(readFileSync(path, 'utf8'));
  const expectedId = fileName.replace(/\.json$/, '');
  const where = `themes/${fileName}`;

  if (theme.schema_version !== tokens.schema_version) {
    problems.push(`${where}: schema_version ${theme.schema_version} != ${tokens.schema_version}`);
  }
  if (theme.id !== expectedId) {
    problems.push(`${where}: id "${theme.id}" does not match the file name`);
  }
  if (!/^[a-z0-9_-]{1,48}$/.test(String(theme.id))) {
    problems.push(`${where}: id must be 1-48 characters of a-z, 0-9, - or _`);
  }
  if (typeof theme.name !== 'string' || theme.name.length === 0) {
    problems.push(`${where}: name is required`);
  }

  for (const mode of ['light', 'dark']) {
    const palette = theme.colors?.[mode];
    if (!palette) {
      problems.push(`${where}: colors.${mode} is missing`);
      continue;
    }
    for (const role of tokens.required_color_roles) {
      const value = palette[role];
      if (typeof value !== 'string' || !HEX.test(value)) {
        problems.push(`${where}: colors.${mode}.${role} must be a #RRGGBB value`);
      }
    }
    for (const role of Object.keys(palette)) {
      if (!tokens.required_color_roles.includes(role)) {
        problems.push(`${where}: colors.${mode}.${role} is not a known colour role`);
      }
    }
    for (const rule of tokens.contrast_requirements) {
      const foreground = palette[rule.foreground];
      const background = palette[rule.background];
      if (!HEX.test(foreground ?? '') || !HEX.test(background ?? '')) continue;
      const ratio = contrast(foreground, background);
      rows.push({
        theme: theme.id,
        mode,
        pair: `${rule.foreground} on ${rule.background}`,
        ratio: ratio.toFixed(2),
        min: rule.min_ratio,
        ok: ratio >= rule.min_ratio,
      });
      if (ratio < rule.min_ratio) {
        problems.push(
          `${where}: ${mode} ${rule.foreground} on ${rule.background} is ${ratio.toFixed(2)}:1, needs ${rule.min_ratio}:1`,
        );
      }
    }
  }
}

for (const [name, component] of Object.entries(tokens.component_roles)) {
  for (const key of ['background', 'text', 'danger', 'background_alt']) {
    const role = component[key];
    if (role && !tokens.required_color_roles.includes(role)) {
      problems.push(`tokens.json: component ${name}.${key} references unknown role ${role}`);
    }
  }
  for (const key of ['radius']) {
    const scale = component[key];
    if (scale && !(scale in tokens.scales.radius)) {
      problems.push(`tokens.json: component ${name}.${key} references unknown radius ${scale}`);
    }
  }
  for (const key of ['elevation']) {
    const scale = component[key];
    if (scale && !(scale in tokens.scales.elevation)) {
      problems.push(`tokens.json: component ${name}.${key} references unknown elevation ${scale}`);
    }
  }
}

if (process.argv.includes('--verbose')) {
  const header = ['theme', 'mode', 'pair', 'ratio', 'min', 'ok'];
  console.log(header.join('\t'));
  for (const row of rows) {
    console.log([row.theme, row.mode, row.pair, row.ratio, row.min, row.ok ? 'ok' : 'FAIL'].join('\t'));
  }
}

if (problems.length > 0) {
  console.error(`theme validation failed with ${problems.length} problem(s):`);
  for (const problem of problems) console.error(`  - ${problem}`);
  process.exit(1);
}

const themeCount = readdirSync(themeDir).filter((name) => name.endsWith('.json')).length;
const failures = rows.filter((row) => !row.ok).length;
console.log(
  `validated ${themeCount} themes, ${rows.length} contrast pairs, ${failures} failures`,
);
console.log(`themes: ${readdirSync(themeDir).filter((n) => n.endsWith('.json')).map((n) => n.replace('.json', '')).sort().join(', ')}`);

/** WCAG 2.1 relative luminance. */
function luminance(hex) {
  const [r, g, b] = [1, 3, 5].map((offset) => {
    const channel = Number.parseInt(hex.slice(offset, offset + 2), 16) / 255;
    return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** WCAG 2.1 contrast ratio. */
function contrast(foreground, background) {
  const a = luminance(foreground);
  const b = luminance(background);
  const lighter = Math.max(a, b);
  const darker = Math.min(a, b);
  return (lighter + 0.05) / (darker + 0.05);
}
