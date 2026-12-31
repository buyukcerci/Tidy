# Connect Google Drive

[Tidy](../README.md) · [Install](../README.md#install-and-run) · **Connect Google Drive** · [Drive scan](drive-scan.md) · [Build and develop](development.md) · [Privacy](../PRIVACY.md)

Tidy signs in to Google through an OAuth client. The client is either built into
the app or one you make yourself. Both ways Tidy talks to Google directly, with
no server in between.

The button on the Overview page shows which one you have:

- **Connect Google Drive:** a client is ready. Go to [Sign in](#sign-in).
- **Set up Google sign-in:** there is no client yet, so
  [make your own](#make-your-own-client) first.

## Make your own client

The setup wizard in the app opens each Google Cloud page for you. If your build
already has a default client, open the wizard with "Advanced: use your own
Google client".

1. **Create a project.**
2. **Turn on the Google Drive API.**
3. **Set up the consent screen** with the External audience.
4. **Add the app links** on the Branding page:
   - Homepage: `https://github.com/buyukcerci/Tidy`
   - Privacy policy: `https://github.com/buyukcerci/Tidy/blob/main/PRIVACY.md`
   - Authorized domain: `github.com`
5. **Publish the app** (optional), so its status reads In production. If you
   stay in Testing, add yourself as a test user. Google then signs Tidy out
   every 7 days.
6. **Create a Desktop app client** and download its JSON file.
7. **Add the file to Tidy:** drop it in, choose it, or paste its text. Tidy also
   offers the newest `client_secret*.json` it finds in your Downloads folder.

Google asks for the links in step 4 before the app can be published. It accepts
`github.com` for your own unverified client, and the Publish app button turns on
once the links are saved.

## Sign in

1. Press **Connect Google Drive**. Google's page opens in your browser.
2. Google warns that the app is unverified. That is expected for your own
   client: choose Advanced, then Go to Tidy.
3. Make sure the Google Drive box is ticked. Without it Tidy cannot read your
   Drive and the sign-in stops.

Tidy asks for full access to your Drive, but this version only reads file
details. See [Drive scan](drive-scan.md).

The refresh token from Google is kept in the system keychain. On Linux this
needs a Secret Service provider such as KWallet or GNOME Keyring.

## Go back to the default client

Your own client takes priority over the one built into the app. To switch back,
disconnect your account and press "Use Tidy's built-in Google client".
