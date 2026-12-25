/**
 * The pairing payload, and the QR that carries it.
 *
 * The relay renders the code so a person never has to paste an account key into a website to get
 * one. The renderer is a wasm module built from the same crate the app draws its pairing screen
 * with, and it is registered by the Worker entry: the router stays testable in Node, where a wasm
 * import would fail, the same way the sealer is registered.
 *
 * The payload is never put in a URL, a query string or a log line: the only thing a caller asks for
 * is `?format=svg`, and the secret travels inside the image.
 */

/** Renders a payload as an SVG, or null when the payload cannot be encoded. */
export type QrRenderer = (payload: string) => string | null;

let renderer: QrRenderer | null = null;

/** Register the renderer. The Worker entry calls this once, with the wasm module's exports. */
export function setQrRenderer(next: QrRenderer): void {
  renderer = next;
}

/** Whether a renderer is registered. */
export function qrRendererReady(): boolean {
  return renderer !== null;
}

/**
 * The payload a scanning device parses, in the same shape the app writes it.
 *
 * Percent-encoded component by component, so a relay URL with a path or a secret with a `-` survives
 * the round trip.
 */
export function pairingPayload(
  relayUrl: string,
  accountId: string,
  pairingId: string,
  secret: string
): string {
  const encode = (value: string) => encodeURIComponent(value);
  return `unified-inbox://pair?v=1&relay=${encode(relayUrl)}&account=${encode(
    accountId
  )}&pid=${encode(pairingId)}&secret=${encode(secret)}`;
}

/** The SVG for a payload, or null when no renderer is registered or the payload is too long. */
export function renderQrSvg(payload: string): string | null {
  if (renderer === null) return null;
  return renderer(payload);
}
