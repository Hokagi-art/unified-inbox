/** Channel parser lookup. Adding a channel means adding one entry here. */

import type { ChannelName, ParsedEvent } from '../events.js';
import { parseInstagram } from './instagram.js';
import { parseMessenger } from './messenger.js';
import { parseTelegram } from './telegram.js';
import { parseTikTok } from './tiktok.js';
import { parseWhatsApp } from './whatsapp.js';

/** Every channel the relay accepts webhooks for. */
export const CHANNELS: ChannelName[] = ['whatsapp', 'messenger', 'instagram', 'tiktok', 'telegram'];

/** True when the string names a channel. */
export function isChannel(value: string): value is ChannelName {
  return (CHANNELS as string[]).includes(value);
}

/** Parse a verified payload with the channel's parser. */
export function parseForChannel(channel: ChannelName, payload: unknown): ParsedEvent[] {
  switch (channel) {
    case 'whatsapp':
      return parseWhatsApp(payload);
    case 'messenger':
      return parseMessenger(payload);
    case 'instagram':
      return parseInstagram(payload);
    case 'tiktok':
      return parseTikTok(payload);
    case 'telegram':
      return parseTelegram(payload);
  }
}

/** Channels that use Meta's signature and handshake scheme. */
export function isMetaChannel(channel: ChannelName): boolean {
  return channel === 'whatsapp' || channel === 'messenger' || channel === 'instagram';
}
