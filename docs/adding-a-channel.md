# Adding a channel

The rule the project is built on: adding a channel must not require editing `core`. If a change you
need touches core logic, that is a design bug; open an issue with the change instead of making it.

## The five steps

1. **Create the crate**: `channels/<name>/` with a `Cargo.toml` depending on `unified-core` and a
   `src/lib.rs` with `#![deny(unsafe_code)]`.
2. **Write the API module**: endpoints as constants or configuration, request bodies as functions,
   and a config struct whose `Debug` redacts every secret. Every existing adapter has a test for that.
3. **Write the webhook module**: serde structs for the provider payload, then a `parse` function
   returning `Vec<WebhookEvent>` built with `Message::inbound(..)`, `Message::outbound(..)` and the
   builder methods.
4. **Implement `Channel`** in `channel.rs`: `id`, `capabilities`, `verify_webhook`, `send`, and
   `mark_read` only if the provider really supports it.
5. **Add it to the relay**: a parser in `relay/src/channels/<name>.ts`, one entry in
   `relay/src/channels/index.ts`, and the signature check in `relay/src/routes/webhooks.ts`. Add the
   channel name to `ChannelId` in `core/src/domain.rs`; that enum is the one place a channel is named
   in the core, and adding a variant is not the same as editing core logic.

## Rules the tests enforce

- **Verify before parse.** `verify_webhook` must check the signature over the raw bytes and return
  `Error::SignatureMismatch` on failure.
- **Unknown provider types become `MessageKind::Unsupported`,** never a dropped event. Losing the
  fact that something arrived is worse than a placeholder.
- **Keep the raw payload** in `Message::raw`. It is sealed with the message, and it is what makes a
  provider change debuggable.
- **No invented endpoints.** If you cannot confirm a URL against the provider's current docs, make it
  configuration and write down what to verify. `docs/channels/tiktok.md` is the example.
- **Capabilities must be honest.** `supports_read_receipts: true` with a `mark_read` that returns
  `Unsupported` is a lie the UI will repeat.

## Checklist

- [ ] crate builds and tests with `cargo test -p unified-channel-<name>`
- [ ] config `Debug` redacts secrets, with a test
- [ ] unsigned webhook is refused, with a test
- [ ] a text fixture produces one inbound message, with a test
- [ ] a media fixture produces an attachment with the right kind
- [ ] `send` posts to the expected URL with the expected body, with a fake transport
- [ ] limits live in `limits.rs` and reach the UI through `ChannelCapabilities`
- [ ] `docs/channels/<name>.md` says what to verify before shipping
- [ ] relay parser plus a Worker test that a signed delivery is stored once and deduped
