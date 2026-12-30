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
 * - `POST /v1/accounts/:id/public-key` publish this device's public key (device token)
 *
 * Every route a stranger can reach is rate limited per address, and the account scoped ones are
 * limited per account too; see `ratelimit.ts` for the numbers. Over the limit is always
 * `429 rate_limited` with `Retry-After`.
 */

import { isChannel } from './channels/index.js';
import type { Env } from './env.js';
import { errorResponse } from './http.js';
import { LIMITS, clientIp, enforce } from './ratelimit.js';
import { createAccountRoute } from './routes/accounts.js';
import {
  keysRoute,
  listDevicesRoute,
  publishPublicKeyRoute,
  revokeDeviceRoute,
} from './routes/devices.js';
import { healthRoute } from './routes/health.js';
import { claimLeaseRoute, releaseLeaseRoute, renewLeaseRoute } from './routes/leases.js';
import { createDraftRoute, listDraftsRoute } from './routes/drafts.js';
import { acknowledgeRoute, pullMessagesRoute, pushOutboundRoute } from './routes/messages.js';
import { claimPairingRoute, createPairingRoute } from './routes/pairing.js';
import { pollTelegramRoute } from './routes/poll.js';
import { socketRoute } from './routes/socket.js';
import { webhookRoute } from './routes/webhooks.js';
import { registerWebhookRoute } from './routes/webhook_register.js';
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

  if (parts[1] === 'poll') {
    if (parts[2] !== 'telegram') {
      return errorResponse(404, 'unknown_channel', 'only telegram polls today');
    }
    return pollTelegramRoute(request, env);
  }

  if (parts[1] === 'webhooks') {
    const channel = parts[2];
    if (!channel || !isChannel(channel)) {
      return errorResponse(404, 'unknown_channel', 'no such channel');
    }
    // Before the signature check: an unauthenticated flood must not reach the HMAC work.
    const limited = await enforce(env, 'webhooks', clientIp(request), LIMITS.webhooks);
    if (limited) return limited;
    // `/v1/webhooks/<channel>/<account id>`: the form a bot's webhook is registered with, because
    // a bot's updates do not say which bot they arrived at.
    return webhookRoute(request, env, channel, parts[3]);
  }

  if (parts[1] === 'pairing' && parts[2] === 'claim') {
    if (request.method !== 'POST') return errorResponse(405, 'method_not_allowed');
    // Per address, before the ticket is even looked up. The per account limit is inside the route,
    // because only the ticket knows which account is being claimed.
    const limited = await enforce(env, 'pairing-claim-ip', clientIp(request), LIMITS.pairingClaimIp);
    if (limited) return limited;
    return claimPairingRoute(request, env);
  }

  if (parts[1] !== 'accounts') {
    return errorResponse(404, 'not_found');
  }

  if (parts.length === 2) {
    if (request.method !== 'POST') return errorResponse(405, 'method_not_allowed');
    const limited = await enforce(env, 'accounts', clientIp(request), LIMITS.accounts);
    if (limited) return limited;
    return createAccountRoute(request, env);
  }

  const accountId = parts[2]!;
  const resource = parts[3];
  if (!resource) return errorResponse(404, 'not_found');

  if (resource === 'pairing') {
    if (request.method !== 'POST') return errorResponse(405, 'method_not_allowed');
    const limited = await enforce(env, 'device-routes-ip', clientIp(request), LIMITS.deviceRoutesIp);
    if (limited) return limited;
    return createPairingRoute(request, env, accountId);
  }

  // Pull, cursor, devices and pairing creation are all authenticated device work. They get an
  // address bucket before authentication, and the routes that can afford it keep a per account
  // bucket inside, so a flood cannot be aimed at another account's budget.
  const deviceLimited = await enforce(
    env,
    'device-routes-ip',
    clientIp(request),
    LIMITS.deviceRoutesIp,
  );
  if (deviceLimited) return deviceLimited;

  // Leases: who is working on one inbound message. Nested under the message's seq so the path
  // names the work, not the device.
  if (resource === 'messages' && parts[4] && parts[5] === 'lease') {
    const seq = parts[4];
    // POST carries an optional action, because the app's transport speaks POST and GET only:
    // a client that has to use PUT or DELETE for two of the three lease verbs would need a second
    // transport for no gain. PUT and DELETE stay as aliases so either shape works.
    if (request.method === 'POST') return claimLeaseRoute(request, env, accountId, seq);
    if (request.method === 'PUT') return renewLeaseRoute(request, env, accountId, seq);
    if (request.method === 'DELETE') return releaseLeaseRoute(request, env, accountId, seq);
    return errorResponse(405, 'method_not_allowed');
  }

  if (resource === 'messages') {
    if (request.method === 'GET') return pullMessagesRoute(request, env, accountId);
    if (request.method === 'POST') return pushOutboundRoute(request, env, accountId);
    return errorResponse(405, 'method_not_allowed');
  }

  if (resource === 'socket') {
    // The device's persistent connection. A WebSocket upgrade, so nothing but GET makes sense here.
    return socketRoute(request, env, accountId);
  }

  if (resource === 'drafts') {
    if (request.method === 'POST') return createDraftRoute(request, env, accountId);
    if (request.method === 'GET') return listDraftsRoute(request, env, accountId);
    return errorResponse(405, 'method_not_allowed');
  }

  if (resource === 'cursor') {
    if (request.method !== 'POST') return errorResponse(405, 'method_not_allowed');
    return acknowledgeRoute(request, env, accountId);
  }

  if (resource === 'public-key') {
    if (request.method !== 'POST') return errorResponse(405, 'method_not_allowed');
    return publishPublicKeyRoute(request, env, accountId);
  }

  if (resource === 'keys') {
    if (request.method !== 'GET') return errorResponse(405, 'method_not_allowed');
    const limited = await enforce(env, 'keys-ip', clientIp(request), LIMITS.keysIp);
    if (limited) return limited;
    return keysRoute(request, env, accountId);
  }

  if (resource === 'webhook') {
    if (request.method !== 'POST') return errorResponse(405, 'method_not_allowed');
    return registerWebhookRoute(request, env, accountId);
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
      // The message goes to the log only: the caller must never learn what broke inside.
      console.error('relay request failed', message);
      return errorResponse(500, 'internal_error');
    }
  },

  async scheduled(_controller: ScheduledController, env: Env, _ctx: ExecutionContext): Promise<void> {
    const result = await cleanup(env);
    console.log('relay cleanup', JSON.stringify(result));
  },
} satisfies ExportedHandler<Env>;
