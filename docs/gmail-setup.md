# Setting up Gmail

There are two ways in:

- **An app password** works on Linux and Android, for almost any personal Gmail account. Start here,
  above all on Android.
- **Google's own sign-in** needs a client in Google Cloud. On Linux you can make your own. On Android it
  only works for the account that owns the released app's client: see [below](#android).

## With an app password

1. Turn on [2-Step Verification](https://myaccount.google.com/signinoptions/twosv) for the account, if
   it's off.
2. Make an app password at <https://myaccount.google.com/apppasswords>, signed in to the same account.
3. Give it to Chainmail:
   - **Android:** type your address, press Continue, and choose "Use an app password" when Google's
     sign-in doesn't work out.
   - **Linux:** Add Account, Another Provider, then your Gmail address and the app password.

Google doesn't offer app passwords to accounts with Advanced Protection or with security keys as the only
second step, and many work and school accounts can't use them. It cancels them when you
change your Google password, so you'd make a new one then.

## With your own Google client (Linux)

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

Google allows each combination of package name and signing key in one project only, and the released app's
is taken. That project is in Personal mode, so Google's sign-in works for its owner and tells everyone else
that access is blocked. Use an app password, or build the app with your own key (see
[development.md](development.md)) and register that.

The phone's own Google account is used, so there is no file to copy. In your project, add a
second client under <https://console.cloud.google.com/auth/clients>:

1. Choose **Android** as the application type.
2. Package name: `io.github.michaelmassoni.Chainmail`
3. SHA-1 certificate fingerprint of the key it's signed with. The released app's is
   `B3:0A:D5:47:66:E4:85:0B:33:FC:5F:4C:66:C7:3B:EF:27:C7:F3:37`
