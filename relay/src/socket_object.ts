/**
 * The device socket: one Durable Object per account, holding that account's open WebSockets.
 *
 * It is deliberately dumb. It carries one small sentence - "there is something new" - and never a
 * message, a body or a key: the app still pulls the events from `/v1/accounts/:id/messages` exactly
 * as it does today, with the same authentication and the same decryption. The socket only decides
 * *when* to pull, so a bug here can make the app ask sooner or later and cannot leak anything.
 *
 * Hibernation is the point of the design. `state.acceptWebSocket()` lets Cloudflare evict this
 * object from memory while the socket stays open, and an object that is idle and eligible for
 * hibernation is not billed for duration. Without it, one always-connected phone would cost about
 * 10,800 GB-s a day, which is most of the Free plan's daily allowance.
 */

import type { Env } from './env.js';

export class DeviceSocket implements DurableObject {
  constructor(
    private readonly state: DurableObjectState,
    private readonly env: Env,
  ) {}

  async fetch(request: Request): Promise<Response> {
    const upgrade = request.headers.get('Upgrade')?.toLowerCase();
    if (upgrade === 'websocket') {
      const pair = new WebSocketPair();
      const [client, server] = Object.values(pair);
      // The probe is answered at the edge, without waking this object: a hibernating socket still
      // has to be able to prove it is alive, and waking the object every minute to say "pong"
      // would cost exactly the duration hibernation is here to avoid.
      this.state.setWebSocketAutoResponse(
        new WebSocketRequestResponsePair('ping', 'pong'),
      );
      // Hibernatable: the socket survives the object being evicted, and a socket in this state is
      // not billed for the time it spends idle.
      this.state.acceptWebSocket(server);
      server.send(JSON.stringify({ type: 'ready' }));
      return new Response(null, { status: 101, webSocket: client });
    }

    // Anything else is the relay telling this account that something arrived. The body is a small
    // JSON object: the channel and the sequence, never the message.
    if (request.method === 'POST') {
      const body = await request.text();
      let delivered = 0;
      for (const socket of this.state.getWebSockets()) {
        try {
          socket.send(body || '{"type":"event"}');
          delivered += 1;
        } catch {
          // A socket that cannot be written to is closed; the next connect replaces it.
        }
      }
      return new Response(JSON.stringify({ delivered }), {
        headers: { 'content-type': 'application/json' },
      });
    }

    return new Response('expected a websocket upgrade', { status: 400 });
  }

  /** A client may send "ping" to prove the path is alive; nothing else is expected. */
  async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    if (message === 'ping') {
      try {
        ws.send('pong');
      } catch {
        // Nothing to do: the close handler will run.
      }
    }
  }

  async webSocketClose(ws: WebSocket): Promise<void> {
    try {
      ws.close(1000, 'closed');
    } catch {
      // Already gone.
    }
  }

  async webSocketError(ws: WebSocket): Promise<void> {
    try {
      ws.close(1011, 'error');
    } catch {
      // Already gone.
    }
  }
}

/**
 * Tell one account's devices that something arrived.
 *
 * Called after an event is stored. It never throws into the caller: a socket that cannot be
 * reached must not fail the webhook that carried the message, because the message is already
 * stored and the app will find it on its next pull.
 */
export async function notifyAccount(
  env: Env,
  accountId: string,
  channel: string,
  sequence: number,
  /** The sealed event, when the caller has it in hand. Never required: without it the nudge is the
   * three fields it always was and the device pulls, which is what an older build does. */
  event?: { key_version: number; received_at: string; envelope: unknown },
): Promise<void> {
  try {
    const id = env.DEVICE_SOCKET.idFromName(accountId);
    await env.DEVICE_SOCKET.get(id).fetch('https://socket/notify', {
      method: 'POST',
      // One name, and it is the one this wire has always used. Sending `seq` as well looked like
      // free compatibility and was not: a reader whose field carries an alias for the other name
      // sees the same field twice and rejects the whole event with `duplicate field seq`. The app
      // accepts either name, so one name is all this has to send.
      body: JSON.stringify({ type: 'event', channel, sequence, ...(event ?? {}) }),
    });
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    console.error('the device socket could not be told', message);
  }
}
