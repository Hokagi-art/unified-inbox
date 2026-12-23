/**
 * The normalized event shape.
 *
 * This is the one wire contract between the Worker and the Rust core. It mirrors the serde
 * representation of `unified_core::channel::WebhookEvent`, which is an adjacently tagged enum:
 *
 * ```json
 * { "kind": "message", "event": { ... } }
 * ```
 *
 * Field names are the Rust field names (`snake_case`), `Option` fields are present with `null`,
 * and timestamps are RFC 3339. `docs/relay-api.md` records the mapping. If this file and the
 * Rust types drift apart, devices fail to decode, so both sides test the same fixture shape.
 */

/** Channel names, matching `ChannelId::as_str()` in Rust. */
export type ChannelName = 'whatsapp' | 'messenger' | 'instagram' | 'tiktok' | 'telegram';

/** Which way a message went. */
export type Direction = 'inbound' | 'outbound';

/** Coarse message kind. */
export type MessageKind = 'text' | 'media' | 'reaction' | 'system' | 'unsupported';

/** Delivery state. */
export type DeliveryStatus = 'queued' | 'sent' | 'delivered' | 'read' | 'failed';

/** Attachment family. */
export type AttachmentKind =
  | 'image'
  | 'video'
  | 'audio'
  | 'voice'
  | 'document'
  | 'sticker'
  | 'location'
  | 'contact'
  | 'unknown';

/** One configured account. */
export interface AccountRefJson {
  channel: ChannelName;
  account_id: string;
  external_id: string;
}

/** One attachment. */
export interface AttachmentJson {
  kind: AttachmentKind;
  mime_type: string | null;
  file_name: string | null;
  size_bytes: number | null;
  provider_id: string | null;
  url: string | null;
}

/** One message. */
export interface MessageJson {
  id: string;
  provider_id: string;
  account: AccountRefJson;
  conversation_id: string;
  peer_id: string;
  peer_name: string | null;
  direction: Direction;
  kind: MessageKind;
  text: string | null;
  attachments: AttachmentJson[];
  sent_at: string;
  status: DeliveryStatus | null;
  raw: unknown;
}

/** A delivery status update. */
export interface StatusUpdateJson {
  account: AccountRefJson;
  provider_message_id: string;
  status: DeliveryStatus;
  at: string;
  error: string | null;
}

/** A reaction. */
export interface ReactionJson {
  account: AccountRefJson;
  conversation_id: string;
  provider_message_id: string;
  emoji: string | null;
  removed: boolean;
  at: string;
}

/** A normalized event, as it is sealed and stored. */
export type NormalizedEvent =
  | { kind: 'message'; event: MessageJson }
  | { kind: 'status'; event: StatusUpdateJson }
  | { kind: 'reaction'; event: ReactionJson };

/**
 * What a channel parser produces, before an account row is known.
 *
 * Parsers stay free of the database: they say which provider account the event belongs to and
 * the route resolves it. That keeps every parser testable with a fixture and nothing else.
 */
export interface ParsedEvent {
  kind: 'message' | 'status' | 'reaction';
  /** Provider side account id: phone number id, Page id, IG user id, open id, bot id. */
  externalId: string | null;
  providerMessageId: string;
  conversationId: string;
  peerId: string;
  peerName?: string | null;
  direction: Direction;
  messageKind: MessageKind;
  text?: string | null;
  attachments?: AttachmentJson[];
  at: string;
  status?: DeliveryStatus;
  error?: string | null;
  emoji?: string | null;
  removed?: boolean;
  raw?: unknown;
}

/** An empty attachment with every optional field set to null. */
export function attachment(
  kind: AttachmentKind,
  fields: Partial<AttachmentJson> = {},
): AttachmentJson {
  return {
    kind,
    mime_type: fields.mime_type ?? null,
    file_name: fields.file_name ?? null,
    size_bytes: fields.size_bytes ?? null,
    provider_id: fields.provider_id ?? null,
    url: fields.url ?? null,
  };
}

/** A dedupe key that is stable across provider retries. */
export function dedupeKey(parsed: ParsedEvent): string {
  // Trimmed, because the outbound push path trims before it builds its key: an id with stray
  // whitespace would otherwise produce two rows for one message.
  const providerId = parsed.providerMessageId.trim();
  switch (parsed.kind) {
    case 'message':
      return `msg:${providerId}`;
    case 'status':
      return `status:${providerId}:${parsed.status ?? 'unknown'}`;
    case 'reaction':
      return `react:${providerId}:${parsed.removed ? 'removed' : 'added'}:${
        parsed.emoji ?? ''
      }`;
  }
}

/** A value that can stand in a NOT NULL identifier column. */
function isIdentifier(value: unknown): value is string {
  return typeof value === 'string' && value.trim().length > 0;
}

/**
 * Turn a parsed event into the sealed, stored shape once the account is known.
 *
 * Returns null when the event has no usable provider message id or conversation id. Both columns
 * are NOT NULL in D1 and both are load bearing: the dedupe key is built from the provider id, and
 * the conversation id is what a device uses to file the message in a thread. A row that cannot
 * fill them is not worth storing, and binding an absent value would throw after the signature has
 * already checked out, which loses the delivery with a 500 instead of skipping one event.
 */
export function buildEvent(
  parsed: ParsedEvent,
  account: AccountRefJson,
  id: string,
): NormalizedEvent | null {
  if (!isIdentifier(parsed.providerMessageId) || !isIdentifier(parsed.conversationId)) {
    return null;
  }
  switch (parsed.kind) {
    case 'message':
      return {
        kind: 'message',
        event: {
          id,
          provider_id: parsed.providerMessageId.trim(),
          account,
          conversation_id: parsed.conversationId,
          peer_id: parsed.peerId,
          peer_name: parsed.peerName ?? null,
          direction: parsed.direction,
          kind: parsed.messageKind,
          text: parsed.text ?? null,
          attachments: parsed.attachments ?? [],
          sent_at: parsed.at,
          status: parsed.status ?? (parsed.direction === 'outbound' ? 'queued' : null),
          raw: parsed.raw ?? null,
        },
      };
    case 'status':
      return {
        kind: 'status',
        event: {
          account,
          provider_message_id: parsed.providerMessageId,
          status: parsed.status ?? 'sent',
          at: parsed.at,
          error: parsed.error ?? null,
        },
      };
    case 'reaction':
      return {
        kind: 'reaction',
        event: {
          account,
          conversation_id: parsed.conversationId,
          provider_message_id: parsed.providerMessageId,
          emoji: parsed.emoji ?? null,
          removed: parsed.removed ?? false,
          at: parsed.at,
        },
      };
  }
}
