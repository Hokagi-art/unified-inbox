/**
 * TikTok Business Messaging webhook parsing.
 *
 * The envelope carries `content` as a JSON *string*, so it is parsed twice. Field names inside
 * have varied between API versions, so each one accepts the spellings TikTok has used. Confirm
 * the envelope against current documentation; `docs/channels/tiktok.md` says which parts to
 * check.
 */

import { asRecord, isoFromSeconds, pickString } from '../json.js';
import { type ParsedEvent } from '../events.js';

/** Parse a TikTok event envelope. */
export function parseTikTok(payload: unknown): ParsedEvent[] {
  const root = asRecord(payload);
  if (!root) return [];

  const externalId = pickString(root, 'user_openid', 'client_key');
  const content = parseContent(root.content);
  if (!content) return [];

  const providerMessageId = pickString(content, 'message_id', 'msg_id');
  const from = pickString(content, 'from', 'from_user_id', 'sender_id');
  const to = pickString(content, 'to', 'to_user_id');
  if (!providerMessageId || (!from && !to)) return [];

  const outbound = externalId !== null && from === externalId;
  const peerId = outbound ? to : from;
  if (!peerId) return [];

  const text = pickString(content, 'text', 'content');
  return [
    {
      kind: 'message',
      externalId,
      providerMessageId,
      conversationId: pickString(content, 'conversation_id', 'chat_id') ?? peerId,
      peerId,
      peerName: null,
      direction: outbound ? 'outbound' : 'inbound',
      messageKind: text !== null ? 'text' : 'unsupported',
      text,
      attachments: [],
      at: isoFromSeconds(content.create_time ?? root.create_time),
      raw: content,
    },
  ];
}

function parseContent(value: unknown): Record<string, unknown> | null {
  if (typeof value === 'string') {
    try {
      return asRecord(JSON.parse(value) as unknown);
    } catch {
      return null;
    }
  }
  return asRecord(value);
}
