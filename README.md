<div align="center">

<img src="desktop/data/icons/hicolor/scalable/apps/io.github.michaelmassoni.Satchel.svg" width="128" height="128" alt="">

# Satchel

A minimal native email app for Linux: one unified inbox, and nothing that isn't email.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/dark.png">
  <img src="docs/screenshots/light.png" width="800" alt="Satchel with folders on the left, a list of messages, and an open conversation">
</picture>

</div>

- **Gmail** through browser sign-in, and any other provider over IMAP and SMTP
- **Conversations, search and folders**, with recent mail kept for offline reading
- **Private:** remote pictures stay blocked until you allow them, and there's no telemetry
- **Undo** for sending, moving and deleting, and nothing is ever deleted for good
- **At home on GNOME-style desktops:** GTK 4 and libadwaita, light and dark
- **Any address on your own domain** can send and receive

**Status:** early development. Works day to day with Gmail and an IMAP host, but has had
little testing beyond that.

Run it with `nix run`. To connect Gmail you need your own Google client: see
[docs/gmail-setup.md](docs/gmail-setup.md).
What comes next is in [docs/roadmap.md](docs/roadmap.md).

GPL-3.0-or-later.
