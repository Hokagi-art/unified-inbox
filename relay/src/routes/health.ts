/** Liveness probe. */

import { jsonResponse } from '../http.js';

/** Answer a health check without touching the database. */
export function healthRoute(): Response {
  return jsonResponse({
    ok: true,
    service: 'unified-inbox-relay',
    time: new Date().toISOString(),
  });
}
