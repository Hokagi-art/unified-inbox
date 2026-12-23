/**
 * Instagram professional account webhook parsing.
 */

import { asArray, asRecord, asString, isoFromMillis, pickString } from '../json.js';
import { attachment, type AttachmentKind, type ParsedEvent } from '../events.js';

/** Parse an `instagram` payload. */
export function parseInstagram(payload: unknown): ParsedEvent[] {
  const root = asRecord(payload);
  if (!root || asString(root.object) !== 'instagram') return [];

  const events: ParsedEvent[] = [];
  for (const entry of asArray(root.entry)) {
    const entryRecord = asRecord(entry);
    const igUserId = pickString(entryRecord, 'id');
    for (const messaging of asArray(entryRecord?.messaging)) {
      events.push(...parseMessaging(asRecord(messaging), igUserId));
    }
  }
  return events;
}

function parseMessaging(
  messaging: Record<string, unknown> | null,
  igUserId: string | null,
): ParsedEvent[] {
  if (!messaging) return [];
  const senderId = pickString(asRecord(messaging.sender), 'id');
  const recipientId = pickString(asRecord(messaging.recipient), 'id');
  const at = isoFromMillis(messaging.timestamp);
  const events: ParsedEvent[] = [];

  const message = asRecord(messaging.message);
  if (message) {
    const isEcho = message.is_echo === true;
    const peerId = isEcho ? recipientId : senderId;
    const providerMessageId = pickString(message, 'mid');
    if (peerId && providerMessageId) {
      const first = asRecord(asArray(message.attachments)[0]);
      const payloadRecord = asRecord(first?.payload);
      const text = pickString(message, 'text');
      events.push({
        kind: 'message',
        externalId: igUserId,
        providerMessageId,
        conversationId: peerId,
        peerId,
        peerName: null,
        direction: isEcho ? 'outbound' : 'inbound',
        messageKind: first ? 'media' : text !== null ? 'text' : 'unsupported',
        text,
        attachments: first
          ? [
              attachment(attachmentKind(pickString(first, 'type')), {
                url: pickString(payloadRecord, 'url'),
              }),
            ]
          : [],
        at,
        raw: message,
      });
    }
  }

  const read = asRecord(messaging.read);
  if (read) {
    const providerMessageId = pickString(read, 'mid');
    if (providerMessageId) {
      events.push({
        kind: 'status',
        externalId: igUserId,
        providerMessageId,
        conversationId: senderId ?? '',
        peerId: senderId ?? '',
        direction: 'outbound',
        messageKind: 'system',
        at,
        status: 'read',
        raw: read,
      });
    }
  }

  const reaction = asRecord(messaging.reaction);
  if (reaction) {
    const target = pickString(reaction, 'mid');
    if (target) {
      events.push({
        kind: 'reaction',
        externalId: igUserId,
        providerMessageId: target,
        conversationId: senderId ?? '',
        peerId: senderId ?? '',
        direction: 'inbound',
        messageKind: 'reaction',
        at,
        emoji: pickString(reaction, 'emoji'),
        removed: pickString(reaction, 'action') === 'unreact',
        raw: reaction,
      });
    }
  }

  return events;
}

function attachmentKind(kind: string | null): AttachmentKind {
  switch (kind) {
    case 'image':
      return 'image';
    case 'video':
      return 'video';
    case 'audio':
      return 'audio';
    default:
      return 'unknown';
  }
}
