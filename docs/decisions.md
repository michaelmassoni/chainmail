# Decisions

- **Two panes** (list and message) with a hideable sidebar; one pane when narrow.
- **HTML mail** renders fully with scripts off and remote images blocked until clicked.
- **Plain text** composing only.
- **Closing the window** keeps Satchel running for new mail.
- **90 days** of mail kept offline by default; older mail on demand.
- **Gmail thread IDs:** `async-imap` can request them but its `Fetch` type has no accessor, so
  `core/src/imap.rs` sends `UID FETCH` itself and reads the parsed attributes.
- **Google scopes:** `https://mail.google.com/` for mail, plus `openid email` so the address
  doesn't have to be typed.
- **Google endpoints are fixed in code**, not read from the client file, so a tampered file
  can't send tokens elsewhere.
- **TLS** uses rustls with `aws-lc-rs` and the system's certificates.
- **Icons** are Adwaita's, not the system theme: loading Papirus slows startup (measured in
  Jotdown, see `desktop/src/desktop.rs`).
- **Reading pane:** a conversation is a short list of its messages above the chosen one, rather
  than every message stacked in one long page. Stacking web views needs scripts to measure their
  height and breaks scrolling; this way scripts stay fully off.
- **HTML mail has two independent barriers:** a content policy placed before the message, and a
  web view whose only proxy doesn't exist. `web.rs` tests each one alone.
- **Offline window:** the last 90 days or the newest 200 messages in a folder, whichever is more.
  Scrolling to the end fetches 200 more. Inbox and Sent always sync; other folders once opened.
- **Message identity:** Gmail's message ID, otherwise a hash of the content. A `Message-ID` can be
  forged, so it's only used for threading, and blank or malformed ones are ignored.
- **Incoming mail needs TLS from the first byte** (port 993). STARTTLS is for sending only.
- **Server lookup** results are shown before the password is sent, since DNS can be forged.
- **Wrong password:** no automatic retries, which could lock the account.
- **Syncing opens folders read-only**, so it can't mark mail as read.
- **Attachments open on click** in the default app, from a read-only copy in the private runtime
  folder, cleared at the next start. File types that can run programs are only ever saved.
- **Nested folders** come from the server's own separator. The usual folders (Sent, Trash) stay at
  the top even if the server nests them.
- **Server lookup** also asks the provider named in the domain's mail (MX) records, skipping
  shared endings such as `co.uk`.
