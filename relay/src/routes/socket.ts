/**
 * `GET /v1/accounts/:id/socket` - the device's persistent connection to the relay.
 *
 * A device token is required, and it must belong to the account in the path: the socket tells a
 * phone when to pull, so it is exactly as sensitive as the pull itself. The connection is handed to
 * that account's Durable Object, which holds it (hibernating) and writes one small line to it when
 * something arrives.
 */

import { authenticate, isAuthorized } from '../auth.js';
import type { Env } from '../env.js';
import { errorResponse } from '../http.js';

export async function socketRoute(request: Request, env: Env, accountId: string): Promise<Response> {
  if (request.headers.get('Upgrade')?.toLowerCase() !== 'websocket') {
    return errorResponse(400, 'upgrade_required', 'this route speaks WebSocket only');
  }
  const auth = await authenticate(request, env);
  if (!isAuthorized(auth)) {
    return auth;
  }
  if (auth.account.id !== accountId) {
    return errorResponse(403, 'wrong_account', 'this device does not belong to that account');
  }
  const id = env.DEVICE_SOCKET.idFromName(accountId);
  return env.DEVICE_SOCKET.get(id).fetch(request);
}
