/** Worker bindings and configuration. */
export interface Env {
  /** D1 database binding. */
  DB: D1Database;
  /** Base64url 32 byte key that wraps every account key. Worker secret. */
  MASTER_KEY: string;
  /** Shared token that lets a client create the first device of an account. Worker secret. */
  BOOTSTRAP_TOKEN: string;
  /** Meta app secret, used to verify WhatsApp, Messenger and Instagram signatures. */
  META_APP_SECRET: string;
  /** The verify token typed into the Meta app dashboard. */
  META_VERIFY_TOKEN: string;
  /** Secret token passed to Telegram's setWebhook. */
  TELEGRAM_WEBHOOK_SECRET: string;
  /** TikTok app secret. */
  TIKTOK_APP_SECRET: string;
  /**
   * Bot token from BotFather, used only by the polling adapter. It is the only credential on that
   * path: a long poll makes no inbound request, so there is nothing to authenticate but the call
   * the relay itself makes.
   */
  TELEGRAM_BOT_TOKEN?: string;
  /** How long stored messages live, in hours. */
  MESSAGE_TTL_HOURS?: string;
  /** How long a pairing ticket lives, in seconds. */
  PAIRING_TTL_SECONDS?: string;
  /**
   * The per-account socket. One Durable Object per account holds that account's open WebSockets,
   * hibernating while they are idle.
   */
  DEVICE_SOCKET: DurableObjectNamespace;
}

/** Default message TTL when the variable is missing. */
export const DEFAULT_MESSAGE_TTL_HOURS = 72;

/** Default pairing ticket lifetime. */
export const DEFAULT_PAIRING_TTL_SECONDS = 300;

/** Read the TTL from the environment, with a floor and a ceiling. */
export function messageTtlHours(env: Env): number {
  const parsed = Number.parseInt(env.MESSAGE_TTL_HOURS ?? '', 10);
  if (!Number.isFinite(parsed)) return DEFAULT_MESSAGE_TTL_HOURS;
  return Math.min(Math.max(parsed, 1), 24 * 30);
}

/** Read the pairing TTL from the environment. */
export function pairingTtlSeconds(env: Env): number {
  const parsed = Number.parseInt(env.PAIRING_TTL_SECONDS ?? '', 10);
  if (!Number.isFinite(parsed)) return DEFAULT_PAIRING_TTL_SECONDS;
  return Math.min(Math.max(parsed, 60), 3600);
}
