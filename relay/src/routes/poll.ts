/**
 * The polling route.
 *
 * `POST /v1/poll/telegram` runs one getUpdates pass. It exists so an ordinary machine can drive the
 * relay from a timer without any inbound reachability, and it is authenticated with the bootstrap
 * token for the same reason account creation is: it is a thing only the owner's machine should be
 * able to start.
 */

import { errorResponse, jsonResponse } from '../http.js';
import { pollTelegram } from '../polling.js';
import type { Env } from '../env.js';
import { constantTimeEqual } from '../bytes.js';
import { listAccountsByChannel } from '../store.js';

export async function pollTelegramRoute(request: Request, env: Env): Promise<Response> {
  if (request.method !== 'POST') {
    return errorResponse(405, 'method_not_allowed', 'polling is POST only');
  }
  const presented = request.headers.get('x-bootstrap-token') ?? '';
  if (!constantTimeEqual(presented, env.BOOTSTRAP_TOKEN)) {
    return errorResponse(401, 'bad_bootstrap_token');
  }
  if (!env.TELEGRAM_BOT_TOKEN) {
    return errorResponse(409, 'not_configured', 'TELEGRAM_BOT_TOKEN is not set');
  }

  const accounts = await listAccountsByChannel(env.DB, 'telegram');
  if (accounts.length === 0) {
    return jsonResponse({ polled: 0, note: 'no telegram account to poll' });
  }

  const results = [];
  for (const account of accounts) {
    results.push(await pollTelegram(env, account.id));
  }
  return jsonResponse({ polled: results.length, results });
}
