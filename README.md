<div align="center">

<img src="desktop/data/icons/hicolor/scalable/apps/io.github.michaelmassoni.Chainmail.svg" width="128" height="128" alt="">

# Chainmail

A minimal native email app for Linux and Android: one unified inbox, and nothing that isn't email.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/dark.png">
  <img src="docs/screenshots/light.png" width="800" alt="Chainmail with folders on the left, a list of messages, and an open conversation">
</picture>

</div>

- **Gmail** through Google's own sign-in, and any other provider over IMAP and SMTP
- **Conversations, search and folders**, with recent mail kept for offline reading
- **New mail at once**, with notifications, for as many accounts as you like
- **Replies and forwards** that keep the original's formatting. What you write is plain text
- **Stars, and Unsubscribe** for mailing lists that offer it
- **Any address on your own domain** can send and receive
- **Undo** for sending, moving and deleting, and nothing is ever deleted for good
- **Private:** remote pictures stay blocked until you allow them, and there's no telemetry
- **At home on each:** GTK 4 and libadwaita on Linux, Material on Android, light and dark

There is no calendar, address book, chat or filters, on purpose.

## Linux

Run it with `nix run github:michaelmassoni/chainmail`. Gmail needs an app
password or your own Google client: see [docs/gmail-setup.md](docs/gmail-setup.md).

## Android

Needs Android 12 or newer. Install it with [Obtainium](https://obtainium.imranr.dev/):

- **App source:** `https://github.com/michaelmassoni/chainmail`
- **Filter APKs by regular expression:** `^chainmail-android-`
- **Filter release titles by regular expression:** `^Chainmail Android `

It does what the desktop app does, with swipes and sharing from other apps. Gmail needs [an app
password](docs/gmail-setup.md), which the app helps you make.

## Status

Used day to day with Gmail and one IMAP host, with little testing beyond that. What comes next is in
[docs/roadmap.md](docs/roadmap.md), how it compares with other mail apps in
[docs/comparison.md](docs/comparison.md), and how to build it in
[docs/development.md](docs/development.md).

GPL-3.0-or-later.
