# Decisions

- **Two panes** (list and message) with a hideable sidebar; one pane when narrow.
- **HTML mail** renders fully with scripts off and remote images blocked until clicked.
- **Plain text** composing only.
- **Closing the window** keeps Chainmail running for new mail.
- **90 days** of mail kept offline by default; older mail on demand.
- **Gmail thread IDs:** `async-imap` can request them but its `Fetch` type has no accessor, so
  `core/src/imap.rs` sends `UID FETCH` itself and reads the parsed attributes.
- **Google scopes:** `https://mail.google.com/` for mail, plus `openid email` so the address
  doesn't have to be typed.
- **Google endpoints are fixed in code**, not read from the client file, so a tampered file
  can't send tokens elsewhere.
- **TLS** uses rustls with `aws-lc-rs` and the system's certificates.
- **Icons** are from Lucide, picked by hand and built into the app (`desktop/data/symbolic`), with
  Adwaita's for small arrows and the like. They don't come from the system theme: loading
  Papirus slows startup (measured in Jotdown, see `desktop/src/desktop.rs`).
- **The app icon** is an envelope whose flap is closed by a chain, on the pale blue that Tessera's apps use by
  default. On Android the background is a colour of its own, so the launcher picks the shape.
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
- **Changes wait in a queue** (`actions` table) until the server confirms them. `locations` always
  mirrors the server; the `shown` view hides what's on its way out. If the server refuses, the
  queue entry is dropped and the message reappears with an explanation.
- **Undo** holds a move back for five seconds, so undoing never needs the server. Only the latest
  move can be undone. Closing the window sends it straight away.
- **Archive, delete and move** act on a conversation's messages in the folder being shown. Your
  replies in Sent stay there. Archive is only for inboxes, since on Gmail archiving from a label
  would remove the label.
- **After archiving, deleting or moving** the open conversation, the next one opens, or the one
  before at the end of the list. In a narrow window, where a message covers the list, the list comes
  back instead. Undo goes back to what was open.
- **The right-click menu** acts on the conversation under the pointer without opening it, or marking
  it read. On a ticked one it acts on all that are ticked. Answers are to its newest message.
- **The list is updated in place.** The row with the focus is never taken out and put back, because
  GTK would then lose the place and start again from the top.
- **Mark as Spam and Not Spam** move mail to Spam and back to the inbox, which is how mail servers
  learn. It isn't offered for mail you sent, are writing or have deleted.
- **How far back mail is downloaded** is one choice for all accounts, 90 days to start with. Choosing
  more has every folder looked at again, and choosing less removes nothing.
- **Empty Spam** moves everything to Trash, with the same chance to undo. Older spam that isn't
  downloaded follows, except what arrived since the last sync, because nobody has seen it.
- **No permanent deletes:** Delete means Trash, and there's no Delete in Trash. Servers with
  neither `MOVE` nor `UIDPLUS` can't move mail safely, so Chainmail refuses.
- **Opening a conversation marks all of it read.** Mark as Unread applies to its newest message.
- **Stars** are the server's own mark, so Gmail and other mail apps show the same ones. A conversation is
  starred if any of its messages is. Starring marks the newest one here, and removing takes all of them off.
  Find them with the Starred filter in search; there's no folder for them.
- **Unsubscribe** appears where the message's headers or its text have a link for it, but not in Spam. In a
  reply or forward a link in the text doesn't count, since it could unsubscribe whoever passed it on. Chainmail asks
  the site itself only if you agree, the sender signed the link and the mail server says the signature is
  good, as the standard (RFC 8058) wants. The request carries nothing about you beyond the link, isn't
  repeated, and never goes to an address on your own network. Otherwise it opens the sender's page in the
  browser: from the headers, or else the unsubscribe link in the message. It never starts an email, which
  the user didn't want, so a list that only takes email gets no button.
- **A forgotten attachment** is asked about when what you wrote says "attached" or similar, in English, and
  no file is. Quotes, forwarded text and your signature don't count.
- **Deleted mail and spam** don't show up in conversations outside those folders.
- **New mail** arrives through `IDLE` on the inbox. Other folders are checked every five minutes.
- **Sending never repeats itself.** A message is marked as being sent, on disk, just before it's
  handed over. If the connection or Chainmail dies after that, it may have gone, so it waits in
  Unsent for you to decide. Failures before that point (offline, for example) are retried.
- **A resent message keeps its Message-ID** unless it was edited, so servers can spot a repeat.
- **Send can be undone** for five seconds, like moving. Closing Chainmail sends straight away.
- **Drafts stay on the device they're written on.** Saving them on the server too would leave copies to
  clean up. Other mail apps do sync them: see [comparison.md](comparison.md).
- **Copies in Sent** are added by Chainmail after checking the message isn't there already. Gmail
  adds its own.
- **Any address at a domain** is a switch per account, off by default, because it's only right
  when the whole domain is yours. Gmail doesn't have it: it replaces addresses it doesn't know.
- **Mail links** fill in recipients, subject and text, never attachments or other headers.
- **Trusted image senders** still have images blocked in Spam, or when the mail server's check says
  the sender is forged. Trusting a domain covers its subdomains, and isn't offered for providers
  where anyone can get an address.
- **Suggestions** come from downloaded mail, people you've written to first. No address book.
- **Renaming** is only for your own folders. The mail on this computer is kept, not downloaded again.
- **Dragging** a conversation works within its own account, and not to Drafts or Sent.
- **Combined folders** are chosen one by one: All Inboxes and All Sent to start with. They appear
  once there are two accounts, since with one they'd only repeat its folders.
- **Reply address:** To and Cc decide first. What the mail server noted (`Delivered-To` and others)
  only matters for blind copies, because with a catch-all it can name the mailbox instead.
- **Forwarding** keeps the original's formatting and embedded pictures below your plain-text note.
  The original can be left out but not edited. Its remote images stay blocked here, but the
  recipient's app may load them.
- **Replying** does the same, with the original as a quote. "Quote as Text" turns it into plain text
  that can be edited and answered line by line. A plain message is always quoted that way. What you
  write is plain text either way.
- **Search** looks through the mail on this computer as you type, and drafts. It starts with the
  folder you're in, or everywhere from All Inboxes, and the place can be changed. Spam and Trash are
  left out of a search everywhere unless you add them. Unread and Attachments also work without any
  words. Search Server asks the servers for older mail in the same places, only when clicked.
- **Each search result shows its folder.** A conversation in several counts as being in the inbox if
  it's there, and in Spam or Trash only if nothing else in it matches.
- **Actions on a search result** apply to the folder it's in, not the one shown before searching.
- **Notifications** are only for mail that arrives after the first sync. The sender chooses their
  name and subject, so markup in them is made harmless: a desktop could otherwise load a picture
  from the web and tell the sender their mail had arrived.
- **Start at login** writes an autostart entry with Chainmail's full path, corrected at each start.
- **Default mail app** is a button in Preferences, and only for mail links. Chainmail never takes over
  by itself.
- **Quit** (menu or Ctrl+Q) ends Chainmail; logging out does the same, finishing changes first.
- **Font DPI** is set to the standard 96 where the desktop gives none. Otherwise WebKit gives every
  web view but the first a zoom of NaN, and it looks blank.
- **Selecting several** closes the open message, so it's always clear what an action applies to.
  Moving them is one action: one Undo brings all of them back. Moving to a folder needs them to be
  from one account, and drafts can't be selected.
- **Closing a message being written** asks whether to keep it as a draft, unless nothing was
  changed since it opened. It's still saved while you write, in case something goes wrong. Quitting
  asks too, but logging out can't wait for an answer, so it saves.
- **The app was called Satchel** until 2026-12-29. At its first start Chainmail asks a running Satchel to
  quit, since two apps on the same mail could send a message twice. Then it takes over Satchel's folders,
  saved sign-ins and start at login. It never writes over newer files. See `desktop/src/former.rs`.

## Android

- **The application ID changed with the name**, so Android sees Chainmail as a new app: nothing carries over
  from Satchel. The release key is still Satchel's, with its old file name and certificate.
- **The same core.** `ffi/` exposes it to Kotlin. It is outside the main workspace, so desktop builds
  don't need Android's tools.
- **Instant mail** needs a connection held open by a foreground service, since there is no push
  server. Android requires a permanent notification for that, which can be hidden, and an exemption
  from battery limits, or it cuts the connection while the phone sleeps.
- **A check every 15 minutes** as well, because a dead connection looks like a quiet one to a
  sleeping phone. It leaves out accounts whose password was refused.
- **The first start is guided:** welcome, notifications, running in the background, the account, a name, and
  then another account or the inbox. What Android already allows is skipped, and "Not now" is respected:
  after that only the settings offer it. Closed halfway, it picks up again at the next start. "Add an
  account" in the settings uses the same pages.
- **One button signs in.** The address decides: Gmail, or a domain whose mail Google runs, goes to Google's
  page, and the rest to a password page showing the servers it will be sent to.
- **Gmail works with an app password too,** because Google's sign-in only lets in the account that owns the
  released app's client. It's offered once Google's sign-in fails. Being turned away by Google and closing
  its page look the same to the app, so the text covers both.
- **Gmail means Gmail's servers,** however the account signs in: they file sent mail themselves and keep one
  message in several folders.
- **The password box isn't Material's newest,** which gives accessibility services the typed password in full.
- **Gmail** uses Google Play services, because Google no longer allows the desktop's browser method on
  Android. It keeps the sign-in; Chainmail only ever holds short-lived tokens.
- **Passwords** are encrypted with a key in Android's Keystore, and left out of backups.
- **HTML mail** is blocked twice, as on the desktop: by the page's own policy, and by a web view with
  no network until images are loaded. Android's web view still opened connections for
  `<link rel="preconnect">`, which neither covers, so the core turns such tags into comments. JavaScript is always off, and only a tap can open a link.
- **Attachments** open in another app through a temporary copy, cleared at the next start. Android app
  packages can only be saved.
- **Dark mode** recolours HTML mail on Android 13 and later, using the web view's own feature. It can
  hide dark logos, so the original colours are one tap away, or can be kept for all mail. The desktop's
  web view has no such feature, so mail stays light there.
- **Writing on the phone** follows the same rules: plain text, the original kept below, five seconds to
  undo, drafts only on that phone, in Unsent. A message is saved from the moment it's opened, because
  Android can stop the app at any time, and thrown away again if nothing was written.
- **What other apps share** becomes a message to look over, never one that's sent. Only files that
  Android has lent to Chainmail are read, never a path, which could point at Chainmail's own.
- **A message that wasn't sent** gets a notification on the phone, since the app is usually closed by
  the time that's known.
- **Searching on the phone** starts in the folder being looked at, All Inboxes included, and Everywhere is
  one tap away. The rest is as on the desktop.
- **The archive swipe deletes in Spam**, where nothing gets archived.
- **Notifications** show who it's from, the account, the subject and, opened out, the start of the
  message without quoted text. Android's own setting hides all that on the lock screen.
- **Delete on a notification** has no Undo, because there's nowhere to show it. The mail is in Trash.
- **A new folder can be made while moving mail**, which then goes into it. If the folder is made but
  can't be found yet, nothing is moved.
- **Folders are changed by a long press** in the sidebar, and only your own ones, as on the desktop.
- **Settings aren't shared between devices:** colours, combined folders, how far back to download, names
  and signatures are set on each.
- **When a server refuses a folder change,** its own sentence is shown, without the codes around it.
- **An account's colour** goes by its position until one is picked, and is chosen on each device.
- **Emptying spam asks first** on the phone, and can still be undone.
- **Save all** puts attachments in Downloads, because Android doesn't let that folder be picked.
- **An empty list** says why: mail on its way, out of reach, or really none. Folders other than the
  inbox and Sent are only downloaded once opened, and then come before anything else being downloaded.
- **Swipes** default to "Move to…" on the right and Archive on the left, and can be changed. One that
  makes no sense in a folder, such as archiving outside an inbox, does nothing there.
- **Undo** works as on the desktop. Leaving the app tells the server straight away.
- **The journal** records times and delays, never what a message says.
