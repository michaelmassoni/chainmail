# Setting up Gmail

Google requires every app that reads mail to have its own "client". You make one once.
Google moves these pages around, so button names may differ slightly.

1. Open <https://console.cloud.google.com/> **with the Gmail account you'll read in Satchel**
   and create a project called Satchel.
2. Go to **Google Auth Platform** and start the setup. Use `Satchel` as the app name.
3. For the audience, choose **Personal** mode.
   - It needs no verification, and sign-ins don't expire after 7 days as they do in Testing mode.
   - It only works for the account that created it, and can't be changed later. A public release
     would use a separate project.
4. Under **Clients**, create a client of type **Desktop app** and download its JSON file.

Keep that file out of any repository. Check it with:

    nix develop -c cargo run -p satchel-probe -- login ~/Downloads/client_secret_XXX.json

This opens your browser, saves the sign-in to your keyring, and tests IMAP and SMTP. It sends
nothing and changes no mail.
