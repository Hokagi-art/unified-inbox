/**
 * Small typed accessors for provider payloads.
 *
 * Provider webhooks are `unknown` by nature: the relay must not trust their shape. These
 * helpers keep the parsers readable without `any` casts everywhere.
 */

/** A JSON object, when the value is one. */
export function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

/** A JSON array, when the value is one. */
export function asArray(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

/** A string, when the value is one. */
export function asString(value: unknown): string | null {
  return typeof value === 'string' ? value : null;
}

/** A number, when the value is one. Numeric strings are accepted. */
export function asNumber(value: unknown): number | null {
  if (typeof value === 'number' && Number.isFinite(value)) return value;
  if (typeof value === 'string' && value.trim() !== '') {
    const parsed = Number(value);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

/** A boolean, when the value is one. */
export function asBoolean(value: unknown): boolean | null {
  return typeof value === 'boolean' ? value : null;
}

/** The first field present under any of these names. */
export function pick(record: Record<string, unknown> | null, ...keys: string[]): unknown {
  if (!record) return undefined;
  for (const key of keys) {
    if (record[key] !== undefined && record[key] !== null) return record[key];
  }
  return undefined;
}

/** The first string field present under any of these names. */
export function pickString(
  record: Record<string, unknown> | null,
  ...keys: string[]
): string | null {
  for (const key of keys) {
    const value = asString(pick(record, key));
    if (value !== null) return value;
  }
  return null;
}

/** ISO timestamp from unix seconds, falling back to now. */
export function isoFromSeconds(value: unknown): string {
  const seconds = asNumber(value);
  if (seconds === null) return new Date().toISOString();
  return new Date(seconds * 1000).toISOString();
}

/** ISO timestamp from unix milliseconds, falling back to now. */
export function isoFromMillis(value: unknown): string {
  const millis = asNumber(value);
  if (millis === null) return new Date().toISOString();
  return new Date(millis).toISOString();
}

/** ISO timestamp for now. */
export function nowIso(): string {
  return new Date().toISOString();
}
