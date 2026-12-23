/** HTTP helpers: JSON responses, error bodies and body reading. */

/** A JSON response. */
export function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      'content-type': 'application/json; charset=utf-8',
      'cache-control': 'no-store',
    },
  });
}

/** A plain text response, which is what Meta's handshake expects. */
export function textResponse(body: string, status = 200): Response {
  return new Response(body, {
    status,
    headers: { 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'no-store' },
  });
}

/** An error body. `code` is stable; `message` is for the log, not the UI. */
export function errorResponse(status: number, code: string, message?: string): Response {
  return jsonResponse({ error: code, message: message ?? null }, status);
}

/** A request body read once, so a signature can be checked over the exact bytes. */
export interface RawBody {
  bytes: Uint8Array;
  json: unknown;
}

/** Read the body as bytes and, when it is JSON, as a value. */
export async function readBody(request: Request): Promise<RawBody | null> {
  const buffer = await request.arrayBuffer();
  const bytes = new Uint8Array(buffer);
  if (bytes.length === 0) return null;
  try {
    const text = new TextDecoder().decode(bytes);
    return { bytes, json: JSON.parse(text) as unknown };
  } catch {
    return { bytes, json: null };
  }
}
