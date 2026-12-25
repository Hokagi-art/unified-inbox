/** Shared test helpers: a fake environment, request plumbing and signing. */

import { createHmac, randomBytes } from 'node:crypto';
import { createDatabase } from './d1.mjs';
import worker from '../dist/index.js';

const MIGRATIONS = [
  'migrations/0001_init.sql',
  'migrations/0002_rate_limits.sql',
  'migrations/0003_leases.sql',
  'migrations/0004_replies.sql',
  'migrations/0005_drafts.sql',
  'migrations/0006_poll_state.sql',
  'migrations/0007_draft_envelopes.sql',
  'migrations/0008_pairing_codes.sql',
  'migrations/0009_account_public_keys.sql',
  'migrations/0010_pairing_key_blob.sql',
];

/** A Worker environment backed by an in-memory database. */
export function makeEnv(overrides = {}) {
  return {
    DB: createDatabase(MIGRATIONS),
    MASTER_KEY: randomBytes(32).toString('base64url'),
    BOOTSTRAP_TOKEN: 'bootstrap-token-for-tests',
    META_APP_SECRET: 'meta-app-secret-for-tests',
    META_VERIFY_TOKEN: 'meta-verify-token',
    TELEGRAM_WEBHOOK_SECRET: 'telegram-secret-for-tests',
    TIKTOK_APP_SECRET: 'tiktok-secret-for-tests',
    MESSAGE_TTL_HOURS: '72',
    PAIRING_TTL_SECONDS: '300',
    ...overrides,
  };
}

const ctx = { waitUntil() {}, passThroughOnException() {} };

/** Call the Worker. */
export async function call(env, path, init) {
  return worker.fetch(new Request(`https://relay.test${path}`, init), env, ctx);
}

/** Call the Worker and parse JSON. */
export async function callJson(env, path, init) {
  const response = await call(env, path, init);
  const text = await response.text();
  let body = null;
  try {
    body = text.length > 0 ? JSON.parse(text) : text;
  } catch {
    body = text;
  }
  return { status: response.status, body };
}

/** Create an account through the bootstrap route and return its body. */
export async function bootstrapAccount(env, options = {}) {
  const { channel = 'telegram', externalId = 'bot-1', label = 'First device' } = options;
  const result = await callJson(env, '/v1/accounts', {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-bootstrap-token': env.BOOTSTRAP_TOKEN },
    body: JSON.stringify({
      channel,
      external_id: externalId,
      display_name: `${channel} account`,
      device: { label, platform: 'android' },
    }),
  });
  if (result.status !== 200) {
    throw new Error(`bootstrap failed: ${result.status} ${JSON.stringify(result.body)}`);
  }
  return result.body;
}

/** Sign a Meta style webhook body. */
export function metaSignature(secret, body) {
  const hmac = createHmac('sha256', secret).update(body).digest('hex');
  return `sha256=${hmac}`;
}

/** Sign a TikTok style webhook body. */
export function tiktokSignature(secret, body, timestamp) {
  const signed = `${timestamp}.${body}`;
  const digest = createHmac('sha256', secret).update(signed).digest('base64');
  return `t=${timestamp},s=${digest}`;
}

/** Send a signed webhook. */
export async function postWebhook(env, channel, payload, options = {}) {
  const body = typeof payload === 'string' ? payload : JSON.stringify(payload);
  const headers = { 'content-type': 'application/json' };
  if (channel === 'telegram') {
    headers['x-telegram-bot-api-secret-token'] = env.TELEGRAM_WEBHOOK_SECRET;
  } else if (channel === 'tiktok') {
    const timestamp = options.timestamp ?? Math.floor(Date.now() / 1000);
    headers['tiktok-signature'] = tiktokSignature(env.TIKTOK_APP_SECRET, body, timestamp);
  } else {
    headers['x-hub-signature-256'] = metaSignature(env.META_APP_SECRET, body);
  }
  return callJson(env, `/v1/webhooks/${channel}`, { method: 'POST', headers, body });
}

/** Bearer header for a device token. */
export function bearer(token) {
  return { authorization: `Bearer ${token}` };
}

/** The rows of a table, for assertions. */
export function rows(env, sql, ...params) {
  return env.DB.raw.prepare(sql).all(...params);
}

/** A WhatsApp text webhook payload for one account. */
export function whatsappPayload({ phoneNumberId, from = '201000000000', text = 'hello', id }) {
  return {
    object: 'whatsapp_business_account',
    entry: [
      {
        id: 'waba-1',
        changes: [
          {
            field: 'messages',
            value: {
              messaging_product: 'whatsapp',
              metadata: { display_phone_number: '201000000000', phone_number_id: phoneNumberId },
              contacts: [{ profile: { name: 'Ahmed' }, wa_id: from }],
              messages: [
                {
                  from,
                  id: id ?? `wamid.${Math.random().toString(16).slice(2)}`,
                  timestamp: '1766400000',
                  type: 'text',
                  text: { body: text },
                },
              ],
            },
          },
        ],
      },
    ],
  };
}
