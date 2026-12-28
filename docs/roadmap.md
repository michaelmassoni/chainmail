# Roadmap

Done: sign-in, syncing, unified inbox, conversations, HTML mail, attachments.

## Next: acting on mail
- Archive, delete, mark read and unread, through a saved queue that survives restarts
- New mail straight away (IMAP IDLE)
- **Create folders** in a chosen account, including inside another folder

## Then: writing
- Composer, replies, forwarding, signatures, drafts, outbox, contact suggestions, `mailto:` links
- **Send from any address on a custom domain** (catch-all), without an account for each:
  - Replies come from the address the message was sent to. Check `To` and `Cc` for the account's
    domain, then `Delivered-To` and `X-Original-To`.
  - New mail offers the main address, previously used ones, and typing any other.
  - Only offer this for accounts where it's turned on. Gmail rewrites unknown senders.
  - Check with a real test message that the provider accepts it.

## Then: everyday use
- Search, running in the background, notifications, start at login, keyboard shortcuts

## Later, if publishing
- Flatpak, app store details, check the name is free, Google verification
