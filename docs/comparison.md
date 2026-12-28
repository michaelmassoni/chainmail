# Compared with other mail apps

Written on 2026-12-29 about Apple Mail, Gmail, Outlook and Thunderbird. Satchel's side was checked in
the code. Theirs is partly from their help pages and partly general knowledge. No reliable survey says how
often each feature is used, so the order is a judgement: how many of the four have it, how often it
would come up, and whether it suits a minimal app. Check a row again before building on it.

Satchel already has what they share: several accounts, a unified inbox, conversations, folders, search
here and on the server, archive, delete, move, spam, swipes, selecting several, attachments,
signatures, address suggestions, blocked remote images, undo send, instant mail and notifications.

## Missing, most useful first

| | Feature | Who has it | In Satchel today | Effort |
|---|---|---|---|---|
| 1 | **Stars** (flags) | all | `flagged` is synced and stored, but never shown or changed | small: another kind in the action queue, like read marks |
| 2 | **Drafts on every device** | all | drafts stay where they're written; the server's Drafts can be read, not continued | large: uploads, replacing old copies, conflicts |
| 3 | **Unsubscribe** button | Apple, Gmail, Outlook | only the link in the message | small to medium: `List-Unsubscribe`, with one click where RFC 8058 allows |
| 4 | **Search by sender or date** | all | words match anywhere; filters for unread, attachments and folder | medium: the index already has people in a column of their own |
| 5 | **Spell check on the desktop** | all | none; phone keyboards do it | small to medium: a library such as `libspelling` |
| 6 | **Print, or save as PDF** | all on a computer | none | medium: both web views can print |
| 7 | **Missing attachment reminder** | Gmail, Outlook, Thunderbird | none | small |
| 8 | **Scheduled sending** | Apple, Gmail, Outlook | none | medium, but only goes if that device is on and online |
| 9 | **Snooze** | Apple, Gmail, Outlook | none | large: mail servers have no standard for it, so devices would disagree |
| 10 | **Acting on one message** in a conversation | all | archive, delete and move take the whole conversation | medium |
| 11 | **Text size** when reading on the desktop | all | none; pinch to zoom on the phone | small |
| 12 | **Notifications per account** | all | one switch for everything | small |

Less common, or a poor fit: muting a conversation, blocking a sender (Mark as spam comes close),
templates, pictures within the text, phone contacts as suggestions, a home screen widget, an app lock,
read receipts, turning conversations off.

## Left out on purpose

Calendar and invitations, address book, chat, feeds, filters and rules, automatic categories, AI
writing, PGP and S/MIME, telemetry. Writing with formatting was offered and turned down. Filters set up
at the mail provider still work, since they run on the server.

## Ahead of some of them

No tracking or ads, remote images blocked by two separate barriers, sending from any address on your
domain, never a silent second send, and no permanent delete.
