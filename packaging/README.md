# Packaging and releases

Everything here is used by `.github/workflows/release.yml`.

- `icons/`: the app icon. `printdex.svg` is the source; the PNG, `.ico`
  (Windows) and `.icns` (macOS) files are rendered from it.
- `minisign.pub`: the public key releases are signed with. The app has it
  built in and only installs updates signed by the matching secret key.
  Until it holds a real key, release builds stop at the signing step and
  the app's updater stays off.

## One-time setup (Max)

1. On your own computer, run `scripts/release-keys.sh`. It makes the key
   pair, writes `packaging/minisign.pub` and prints the secret key.
2. In the repository settings (Secrets and variables › Actions), add
   `MINISIGN_KEY` (the whole secret key file) and `MINISIGN_PASSWORD`.
3. Commit `packaging/minisign.pub`.
4. Store the secret key file in a password manager and delete it from disk.

## Making a release

See [docs/releasing.md](../docs/releasing.md).

Outputs: Linux AppImage; Windows `Setup.exe` and portable zip; macOS `.dmg`
and portable zip (universal, ad-hoc signed, so the first launch needs
right-click › Open); the Velopack update packages (`.nupkg`) and feeds
(`releases.<channel>.json`); a `.minisig` for every file.

Pull requests that change the workflow or this folder run a dry run: the
same builds and packages, uploaded as workflow artifacts, nothing signed or
released.
