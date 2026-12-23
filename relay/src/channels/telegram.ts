/**
 * Telegram Bot API update parsing.
 *
 * In webhook mode the Bot API posts a single update object, not an array. A bot never sees its
 * own messages echoed back, so everything here is inbound.
 */

import { asArray, asRecord, isoFromSeconds, pickString } from '../json.js';
import { attachment, type AttachmentKind, type ParsedEvent } from '../events.js';

/** Parse one Bot API update. */
export function parseTelegram(payload: unknown): ParsedEvent[] {
  const root = asRecord(payload);
  if (!root) return [];
  const message = asRecord(root.message) ?? asRecord(root.edited_message);
  if (!message) return [];

  const chat = asRecord(message.chat);
  const chatId = chat?.id;
  const peerId =
    typeof chatId === 'number' ? String(chatId) : typeof chatId === 'string' ? chatId : null;
  const messageId = message.message_id;
  const providerMessageId =
    typeof messageId === 'number'
      ? String(messageId)
      : typeof messageId === 'string'
        ? messageId
        : null;
  if (!peerId || !providerMessageId) return [];

  const peerName =
    pickString(chat, 'title', 'first_name') ?? pickString(asRecord(message.from), 'first_name');
  const externalId = pickString(root, 'bot_id');

  const media = mediaFor(message);
  const text = pickString(message, 'text', 'caption');
  const at = isoFromSeconds(message.date);

  return [
    {
      kind: 'message',
      externalId,
      providerMessageId,
      conversationId: peerId,
      peerId,
      peerName,
      direction: 'inbound',
      messageKind: media ? 'media' : text !== null ? 'text' : 'unsupported',
      text,
      attachments: media
        ? [
            attachment(media.kind, {
              provider_id: media.fileId,
              mime_type: media.mimeType,
              file_name: media.fileName,
              size_bytes: media.size,
            }),
          ]
        : [],
      at,
      raw: message,
    },
  ];
}

interface MediaInfo {
  kind: AttachmentKind;
  fileId: string | null;
  mimeType: string | null;
  fileName: string | null;
  size: number | null;
}

function mediaFor(message: Record<string, unknown>): MediaInfo | null {
  const photos = asArray(message.photo);
  const lastPhoto = asRecord(photos[photos.length - 1]);
  if (lastPhoto) {
    return {
      kind: 'image',
      fileId: pickString(lastPhoto, 'file_id'),
      mimeType: null,
      fileName: null,
      size: sizeOf(lastPhoto),
    };
  }
  const document = asRecord(message.document);
  if (document) {
    return {
      kind: 'document',
      fileId: pickString(document, 'file_id'),
      mimeType: pickString(document, 'mime_type'),
      fileName: pickString(document, 'file_name'),
      size: sizeOf(document),
    };
  }
  const voice = asRecord(message.voice);
  if (voice) {
    return {
      kind: 'voice',
      fileId: pickString(voice, 'file_id'),
      mimeType: pickString(voice, 'mime_type'),
      fileName: null,
      size: sizeOf(voice),
    };
  }
  const video = asRecord(message.video);
  if (video) {
    return {
      kind: 'video',
      fileId: pickString(video, 'file_id'),
      mimeType: pickString(video, 'mime_type'),
      fileName: null,
      size: sizeOf(video),
    };
  }
  const sticker = asRecord(message.sticker);
  if (sticker) {
    return {
      kind: 'sticker',
      fileId: pickString(sticker, 'file_id'),
      mimeType: null,
      fileName: null,
      size: sizeOf(sticker),
    };
  }
  if (message.location) {
    return { kind: 'location', fileId: null, mimeType: null, fileName: null, size: null };
  }
  return null;
}

function sizeOf(record: Record<string, unknown>): number | null {
  const size = record.file_size;
  return typeof size === 'number' ? size : null;
}
