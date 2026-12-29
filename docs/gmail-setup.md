# Setting up Gmail

Google requires every app that reads mail to have its own "client". You make one once.

1. Open <https://console.cloud.google.com/auth/overview/personal> **with the Gmail account
   you'll read in Chainmail**. Use this page, not the normal setup, which only offers External.
2. Create a new project if asked. An existing External project can't be switched to Personal.
3. Choose **Desktop app** as the application type. Leave the AI agent box unticked.
4. Accept the terms, continue, and download the JSON file.

Personal mode needs no verification, and sign-ins don't expire after 7 days as they do in
External's Testing mode. It only works for the account that created it, and can't be changed
later. A public release would use a separate project.

Keep that file out of any repository. Check it with:

    nix develop -c cargo run -p chainmail-probe -- login ~/Downloads/client_secret_XXX.json

This opens your browser, saves the sign-in to your keyring, and tests IMAP and SMTP. It sends
nothing and changes no mail.

## Android

The phone's own Google account is used, so there is no file to copy. In the same project, add a
second client under <https://console.cloud.google.com/auth/clients>:

1. Choose **Android** as the application type.
2. Package name: `io.github.michaelmassoni.Chainmail`
3. SHA-1 certificate fingerprint of the released app:
   `B3:0A:D5:47:66:E4:85:0B:33:FC:5F:4C:66:C7:3B:EF:27:C7:F3:37`

A build signed with another key, such as a debug build, needs a client with that key's fingerprint.
