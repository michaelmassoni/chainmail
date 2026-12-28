# Setting up Gmail

Google requires every app that reads mail to have its own "client". You make one once.

1. Open <https://console.cloud.google.com/auth/overview/personal> **with the Gmail account
   you'll read in Satchel**. Use this page, not the normal setup, which only offers External.
2. Create a new project if asked. An existing External project can't be switched to Personal.
3. Choose **Desktop app** as the application type. Leave the AI agent box unticked.
4. Accept the terms, continue, and download the JSON file.

Personal mode needs no verification, and sign-ins don't expire after 7 days as they do in
External's Testing mode. It only works for the account that created it, and can't be changed
later. A public release would use a separate project.

Keep that file out of any repository. Check it with:

    nix develop -c cargo run -p satchel-probe -- login ~/Downloads/client_secret_XXX.json

This opens your browser, saves the sign-in to your keyring, and tests IMAP and SMTP. It sends
nothing and changes no mail.
