/**
 * WhatsApp Cloud API webhook parsing.
 *
 * Field names follow Meta's payloads. Anything unrecognized becomes an `unsupported` message
 * rather than being dropped, so a new provider type shows up in the log.
 */

import { asArray, asRecord, asString, isoFromSeconds, pickString } from '../json.js';
import { attachment, type AttachmentKind, type ParsedEvent } from '../events.js';

/** Parse a `whatsapp_business_account` payload. */
export function parseWhatsApp(payload: unknown): ParsedEvent[] {
  const root = asRecord(payload);
  if (!root || asString(root.object) !== 'whatsapp_business_account') return [];

  const events: ParsedEvent[] = [];
  for (const entry of asArray(root.entry)) {
    const entryRecord = asRecord(entry);
    for (const change of asArray(entryRecord?.changes)) {
      const changeRecord = asRecord(change);
      if (!changeRecord || asString(changeRecord.field) !== 'messages') continue;
      const value = asRecord(changeRecord.value);
      if (!value) continue;
      const metadata = asRecord(value.metadata);
      const externalId = pickString(metadata, 'phone_number_id');

      const names = new Map<string, string>();
      for (const contact of asArray(value.contacts)) {
        const contactRecord = asRecord(contact);
        const waId = pickString(contactRecord, 'wa_id');
        const name = pickString(asRecord(contactRecord?.profile), 'name');
        if (waId && name) names.set(waId, name);
      }

      for (const message of asArray(value.messages)) {
        const parsed = parseMessage(asRecord(message), externalId, names);
        if (parsed) events.push(parsed);
      }
      for (const status of asArray(value.statuses)) {
        const parsed = parseStatus(asRecord(status), externalId);
        if (parsed) events.push(parsed);
      }
    }
  }
  return events;
}

function parseMessage(
  message: Record<string, unknown> | null,
  externalId: string | null,
  names: Map<string, string>,
): ParsedEvent | null {
  if (!message) return null;
  const from = pickString(message, 'from');
  const providerMessageId = pickString(message, 'id');
  if (!from || !providerMessageId) return null;

  const type = pickString(message, 'type') ?? 'unsupported';
  const at = isoFromSeconds(message.timestamp);

  if (type === 'reaction') {
    const reaction = asRecord(message.reaction);
    const target = pickString(reaction, 'message_id');
    if (!target) return null;
    const emoji = pickString(reaction, 'emoji');
    return {
      kind: 'reaction',
      externalId,
      providerMessageId: target,
      conversationId: from,
      peerId: from,
      direction: 'inbound',
      messageKind: 'reaction',
      at,
      emoji,
      removed: emoji === null,
      raw: message,
    };
  }

  const media = mediaFor(message);
  const base = {
    kind: 'message' as const,
    externalId,
    providerMessageId,
    conversationId: from,
    peerId: from,
    peerName: names.get(from) ?? null,
    direction: 'inbound' as const,
    at,
    raw: message,
  };

  if (media) {
    const mediaRecord = asRecord(media.value);
    return {
      ...base,
      messageKind: 'media',
      text: pickString(mediaRecord, 'caption'),
      attachments: [
        attachment(media.kind, {
          provider_id: pickString(mediaRecord, 'id'),
          mime_type: pickString(mediaRecord, 'mime_type'),
          file_name: pickString(mediaRecord, 'filename'),
        }),
      ],
    };
  }

  const interactive = asRecord(message.interactive);
  const text =
    pickString(asRecord(message.text), 'body') ??
    pickString(asRecord(message.button), 'text') ??
    pickString(asRecord(interactive?.button_reply), 'title') ??
    pickString(asRecord(interactive?.list_reply), 'title');

  if (text !== null) {
    return { ...base, messageKind: 'text', text };
  }

  if (type === 'location') {
    return {
      ...base,
      messageKind: 'media',
      text: pickString(asRecord(message.location), 'name'),
      attachments: [attachment('location')],
    };
  }

  return { ...base, messageKind: 'unsupported' };
}

function mediaFor(
  message: Record<string, unknown>,
): { kind: AttachmentKind; value: unknown } | null {
  const candidates: Array<[AttachmentKind, unknown]> = [
    ['image', message.image],
    ['video', message.video],
    ['audio', message.audio],
    ['document', message.document],
    ['sticker', message.sticker],
  ];
  for (const [kind, value] of candidates) {
    if (value) {
      if (kind === 'audio' && asRecord(value)?.voice === true) {
        return { kind: 'voice', value };
      }
      return { kind, value };
    }
  }
  return null;
}

function parseStatus(
  status: Record<string, unknown> | null,
  externalId: string | null,
): ParsedEvent | null {
  if (!status) return null;
  const providerMessageId = pickString(status, 'id');
  const raw = pickString(status, 'status');
  if (!providerMessageId || !raw) return null;

  const mapped =
    raw === 'sent'
      ? 'sent'
      : raw === 'delivered'
        ? 'delivered'
        : raw === 'read'
          ? 'read'
          : raw === 'failed'
            ? 'failed'
            : null;
  if (!mapped) return null;

  const firstError = asRecord(asArray(status.errors)[0]);
  const error = firstError
    ? [
        pickString(firstError, 'code'),
        pickString(firstError, 'title'),
        pickString(firstError, 'message'),
      ]
        .filter((part): part is string => Boolean(part))
        .join(': ')
    : null;

  const recipient = pickString(status, 'recipient_id') ?? '';

  return {
    kind: 'status',
    externalId,
    providerMessageId,
    conversationId: recipient,
    peerId: recipient,
    direction: 'outbound',
    messageKind: 'system',
    at: isoFromSeconds(status.timestamp),
    status: mapped,
    error,
    raw: status,
  };
}
