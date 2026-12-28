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
