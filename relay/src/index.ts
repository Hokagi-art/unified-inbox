/**
 * Worker entry point.
 *
 * Routes:
 *
 * - `GET  /v1/health`
 * - `GET  /v1/webhooks/<channel>`   Meta handshake
 * - `POST /v1/webhooks/<channel>`   provider delivery
 * - `POST /v1/accounts`             bootstrap, needs `x-bootstrap-token`
 * - `POST /v1/accounts/:id/pairing` create a pairing ticket (device token)
 * - `POST /v1/pairing/claim`        claim a ticket (the secret is the credential)
 * - `GET  /v1/accounts/:id/messages?cursor=&limit=`  pull (device token)
 * - `POST /v1/accounts/:id/cursor`  acknowledge (device token)
 * - `GET  /v1/accounts/:id/devices` list devices (device token)
 * - `POST /v1/accounts/:id/devices/:deviceId/revoke` revoke and rotate (device token)
 * - `GET  /v1/accounts/:id/keys`    fetch the current key (device token)
 */

import { isChannel } from './channels/index.js';
import type { Env } from './env.js';
import { errorResponse } from './http.js';
import { createAccountRoute } from './routes/accounts.js';
import { keysRoute, listDevicesRoute, revokeDeviceRoute } from './routes/devices.js';
import { healthRoute } from './routes/health.js';
import { acknowledgeRoute, pullMessagesRoute } from './routes/messages.js';
import { claimPairingRoute, createPairingRoute } from './routes/pairing.js';
import { webhookRoute } from './routes/webhooks.js';
import { cleanup } from './ttl.js';

/** Route one request. */
export async function handleRequest(request: Request, env: Env): Promise<Response> {
  const url = new URL(request.url);
  const parts = url.pathname.split('/').filter((part) => part.length > 0);

  if (parts[0] !== 'v1') {
    return errorResponse(404, 'not_found', 'the relay only serves /v1');
  }

  if (parts[1] === 'health') {
    return healthRoute();
  }

  if (parts[1] === 'webhooks') {
    const channel = parts[2];
    if (!channel || !isChannel(channel)) {
      return errorResponse(404, 'unknown_channel', 'no such channel');
    }
    return webhookRoute(request, env, channel);
  }

  if (parts[1] === 'pairing' && parts[2] === 'claim') {
    if (request.method !== 'POST') return errorResponse(405, 'method_not_allowed');
    return claimPairingRoute(request, env);
  }

  if (parts[1] !== 'accounts') {
    return errorResponse(404, 'not_found');
  }

  if (parts.length === 2) {
    if (request.method !== 'POST') return errorResponse(405, 'method_not_allowed');
    return createAccountRoute(request, env);
  }

  const accountId = parts[2]!;
  const resource = parts[3];
  if (!resource) return errorResponse(404, 'not_found');

  if (resource === 'pairing') {
    if (request.method !== 'POST') return errorResponse(405, 'method_not_allowed');
    return createPairingRoute(request, env, accountId);
  }

  if (resource === 'messages') {
    if (request.method !== 'GET') return errorResponse(405, 'method_not_allowed');
    return pullMessagesRoute(request, env, accountId);
  }

  if (resource === 'cursor') {
    if (request.method !== 'POST') return errorResponse(405, 'method_not_allowed');
    return acknowledgeRoute(request, env, accountId);
  }

  if (resource === 'keys') {
    if (request.method !== 'GET') return errorResponse(405, 'method_not_allowed');
    return keysRoute(request, env, accountId);
  }

  if (resource === 'devices') {
    const deviceId = parts[4];
    if (!deviceId) {
      if (request.method !== 'GET') return errorResponse(405, 'method_not_allowed');
      return listDevicesRoute(request, env, accountId);
    }
    if (parts[5] === 'revoke') {
      if (request.method !== 'POST') return errorResponse(405, 'method_not_allowed');
      return revokeDeviceRoute(request, env, accountId, deviceId);
    }
    return errorResponse(404, 'not_found');
  }

  return errorResponse(404, 'not_found');
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    try {
      return await handleRequest(request, env);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      // The message goes to the log, not to the provider, which would retry on a 5xx anyway.
      console.error('relay request failed', message);
      return errorResponse(500, 'internal_error', message);
    }
  },

  async scheduled(_controller: ScheduledController, env: Env, _ctx: ExecutionContext): Promise<void> {
    const result = await cleanup(env);
    console.log('relay cleanup', JSON.stringify(result));
  },
} satisfies ExportedHandler<Env>;
