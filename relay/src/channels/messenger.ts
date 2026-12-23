/**
 * Facebook Messenger webhook parsing.
 *
 * Echoes of the Page's own messages arrive here too; they become outbound messages so a second
 * device sees what the first one sent.
 */

import { asArray, asRecord, asString, isoFromMillis, pickString } from '../json.js';
import { attachment, type AttachmentKind, type ParsedEvent } from '../events.js';

/** Parse a `page` payload. */
export function parseMessenger(payload: unknown): ParsedEvent[] {
  const root = asRecord(payload);
  if (!root || asString(root.object) !== 'page') return [];

  const events: ParsedEvent[] = [];
  for (const entry of asArray(root.entry)) {
    const entryRecord = asRecord(entry);
    const pageId = pickString(entryRecord, 'id');
    for (const messaging of asArray(entryRecord?.messaging)) {
      events.push(...parseMessaging(asRecord(messaging), pageId));
    }
  }
  return events;
}

function parseMessaging(
  messaging: Record<string, unknown> | null,
  pageId: string | null,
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
        externalId: pageId,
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
                provider_id: pickString(payloadRecord, 'sticker_id'),
              }),
            ]
          : [],
        at,
        raw: message,
      });
    }
  }

  const delivery = asRecord(messaging.delivery);
  if (delivery) {
    for (const mid of asArray(delivery.mids)) {
      const providerMessageId = asString(mid);
      if (!providerMessageId) continue;
      events.push({
        kind: 'status',
        externalId: pageId,
        providerMessageId,
        conversationId: senderId ?? '',
        peerId: senderId ?? '',
        direction: 'outbound',
        messageKind: 'system',
        at,
        status: 'delivered',
        raw: delivery,
      });
    }
  }

  const reaction = asRecord(messaging.reaction);
  if (reaction) {
    const target = pickString(reaction, 'react') ?? pickString(reaction, 'mid');
    if (target) {
      events.push({
        kind: 'reaction',
        externalId: pageId,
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
    case 'file':
      return 'document';
    case 'sticker':
      return 'sticker';
    default:
      return 'unknown';
  }
}
