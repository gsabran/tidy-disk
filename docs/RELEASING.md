# Releasing Disk Usage Explorer

Pushing a `v*` tag runs [`.github/workflows/release.yml`](../.github/workflows/release.yml) on a macOS runner. It builds a universal (Apple silicon + Intel) app, signs it with your Developer ID, notarizes and staples the app and the DMG, signs the updater bundle, and publishes everything as a GitHub Release on [gsabran/tidy-disk-releases](https://github.com/gsabran/tidy-disk-releases). Installed copies check `https://github.com/gsabran/tidy-disk-releases/releases/latest/download/latest.json` on launch (and from **Disk Usage Explorer → Check for Updates…**), so users never need access to this repository.

Each release publishes four assets:

| Asset | Purpose |
| --- | --- |
| `Disk-Usage-Explorer_<version>_universal.dmg` | What people download and install |
| `Disk-Usage-Explorer_<version>_universal.app.tar.gz` | The bundle the in-app updater downloads |
| `Disk-Usage-Explorer_<version>_universal.app.tar.gz.sig` | Updater signature for that bundle |
| `latest.json` | Updater manifest pointing at the bundle and its signature |

## One-time setup

Do these in order. Nothing here is committed to the repository except the updater **public** key in step 3.

### 1. Developer ID Application certificate

You need a paid Apple Developer Program membership.

1. On your Mac, open **Keychain Access → Certificate Assistant → Request a Certificate From a Certificate Authority…**. Enter your email, pick **Saved to disk**, and save the `.certSigningRequest` file.
2. Go to <https://developer.apple.com/account/resources/certificates/add>, choose **Developer ID Application** (G2 Sub-CA), upload the request, then download the `.cer` and double-click it so it lands in your login keychain next to its private key.
3. In Keychain Access, open **My Certificates**, select **Developer ID Application: <Your Name> (<TEAMID>)**, right-click → **Export…**, save as `DeveloperID.p12`, and set a strong export password.
4. Encode it and note the identity name:

   ```sh
   base64 -i DeveloperID.p12 | pbcopy          # → secret APPLE_CERTIFICATE
   security find-identity -v -p codesigning    # → "Developer ID Application: Name (TEAMID)"
   ```

   The export password becomes `APPLE_CERTIFICATE_PASSWORD`. The identity string becomes `APPLE_SIGNING_IDENTITY` (optional: the workflow picks the Developer ID identity from the certificate if you leave it unset). Delete `DeveloperID.p12` once the secrets are saved.

### 2. App Store Connect API key (for notarization)

1. Go to <https://appstoreconnect.apple.com/access/integrations/api> (**Users and Access → Integrations → App Store Connect API → Team Keys**). Request access first if the page asks.
2. Click **+**, name it `Disk Usage Explorer notarization`, role **Developer**, and generate.
3. Note the **Key ID** (`APPLE_API_KEY`) and the **Issuer ID** shown above the table (`APPLE_API_ISSUER`).
4. Download `AuthKey_<KEYID>.p8`. Apple only lets you download it once. Its full text, including the `BEGIN/END PRIVATE KEY` lines, is `APPLE_API_PRIVATE_KEY`:

   ```sh
   pbcopy < AuthKey_<KEYID>.p8
   ```

   The workflow writes it to a temporary file and hands Tauri `APPLE_API_KEY_PATH`.

**Fallback:** if you'd rather use your Apple ID, create an app-specific password at <https://account.apple.com> (**Sign-In and Security → App-Specific Passwords**) and set `APPLE_ID`, `APPLE_PASSWORD` (the app-specific password) and `APPLE_TEAM_ID` (the 10-character team ID in the identity name) instead. The API key wins when both are set.

### 3. Updater signing keypair

The updater refuses any download not signed by this key, so keep the private key safe and backed up: if it's lost, existing installs can no longer auto-update.

```sh
pnpm install
pnpm tauri signer generate -w ~/.tauri/tidy-disk-updater.key
```

Choose a strong password when prompted and save it in your login keychain:

```sh
security add-generic-password -s tidy-disk-updater -a signing -w   # prompts for the password
security find-generic-password -s tidy-disk-updater -a signing -w   # prints it when you need it
```

Then:

1. Open `src-tauri/tauri.conf.json` and replace the value of `plugins.updater.pubkey` (currently `REPLACE_ME_WITH_UPDATER_PUBLIC_KEY …`) with the contents of `~/.tauri/tidy-disk-updater.key.pub`. Commit and push that change. The release workflow stops early while the placeholder is still there.
2. The contents of `~/.tauri/tidy-disk-updater.key` become `TAURI_SIGNING_PRIVATE_KEY`, and the password becomes `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.

### 4. Token for the releases repository

The workflow runs in `gsabran/tidy-disk` but publishes to `gsabran/tidy-disk-releases`, which the built-in `GITHUB_TOKEN` can't write to.

1. Go to <https://github.com/settings/personal-access-tokens/new> (fine-grained token).
2. Name it `tidy-disk releases`, resource owner **gsabran**, pick an expiration (put a reminder in your calendar to rotate it).
3. **Repository access → Only select repositories → gsabran/tidy-disk-releases**.
4. **Repository permissions → Contents → Read and write** (Metadata read-only is added automatically).
5. Generate and copy it: this is `RELEASES_REPO_TOKEN`.

`gsabran/tidy-disk-releases` must stay public (the updater downloads anonymously) and must have at least one commit (it does).

### 5. Add the secrets

Add each one under **gsabran/tidy-disk → Settings → Secrets and variables → Actions → New repository secret**, or with the GitHub CLI:

```sh
R=gsabran/tidy-disk
base64 -i DeveloperID.p12 | gh secret set APPLE_CERTIFICATE --repo $R
gh secret set APPLE_CERTIFICATE_PASSWORD --repo $R
gh secret set APPLE_SIGNING_IDENTITY --repo $R --body "Developer ID Application: Name (TEAMID)"
gh secret set APPLE_API_KEY --repo $R --body "<Key ID>"
gh secret set APPLE_API_ISSUER --repo $R --body "<Issuer ID>"
gh secret set APPLE_API_PRIVATE_KEY --repo $R < AuthKey_<KEYID>.p8
gh secret set TAURI_SIGNING_PRIVATE_KEY --repo $R < ~/.tauri/tidy-disk-updater.key
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --repo $R
gh secret set RELEASES_REPO_TOKEN --repo $R
```

(`gh secret set` without `--body` or stdin prompts for the value, so passwords stay out of your shell history.)

| Secret | Required | Comes from |
| --- | --- | --- |
| `APPLE_CERTIFICATE` | yes | Base64 of the exported `.p12` (step 1) |
| `APPLE_CERTIFICATE_PASSWORD` | yes | The `.p12` export password (step 1) |
| `APPLE_SIGNING_IDENTITY` | no | `security find-identity -v -p codesigning` (step 1); auto-detected if unset |
| `APPLE_API_KEY` | yes* | App Store Connect Key ID (step 2) |
| `APPLE_API_ISSUER` | yes* | App Store Connect Issuer ID (step 2) |
| `APPLE_API_PRIVATE_KEY` | yes* | Text of `AuthKey_<KEYID>.p8` (step 2) |
| `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` | * | Fallback to the three above (step 2) |
| `TAURI_SIGNING_PRIVATE_KEY` | yes | `~/.tauri/tidy-disk-updater.key` (step 3) |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | yes | Password chosen in step 3, kept in the login keychain (service `tidy-disk-updater`) |
| `RELEASES_REPO_TOKEN` | yes | Fine-grained PAT (step 4) |

\* Either the API key trio or the Apple ID trio.

### 6. Dry run (recommended)

**Actions → Release → Run workflow** on `main` with **Publish** unchecked builds, signs, notarizes and verifies the current version without publishing anything. Download the `release-v<version>` artifact from the run to inspect the DMG.

## Cutting a release

From an up-to-date, clean `main`:

```sh
pnpm release 0.2.0 --notes "Short description users see in the update prompt"
```

This sets the version in `package.json`, `Cargo.toml` (workspace), `Cargo.lock` and `src-tauri/tauri.conf.json`, commits `Release v0.2.0`, creates an annotated tag `v0.2.0` whose message becomes the release notes, and pushes the commit and the tag together. Add `--no-push` to stop before pushing. `pnpm release check` prints the current version and fails if the files disagree (CI runs it on every PR).

The version already in the files is `0.1.0`, so for the very first release you can tag it as is:

```sh
git tag -a v0.1.0 -m "First release" && git push origin v0.1.0
```

The workflow refuses to run if the tag doesn't match the version in the files. It takes roughly 20–40 minutes, most of it compiling twice for the universal binary and waiting on Apple's notary service. The release appears on gsabran/tidy-disk-releases only after every asset is uploaded.

## Verifying a release

Download the DMG from <https://github.com/gsabran/tidy-disk-releases/releases/latest> with a browser (so it gets quarantined like a user's download), open it, and drag the app to Applications. Then:

```sh
APP="/Applications/Disk Usage Explorer.app"
spctl -a -vv "$APP"                 # accepted, source=Notarized Developer ID
xcrun stapler validate "$APP"       # The validate action worked!
codesign --verify --deep --strict -vv "$APP"
codesign -dv "$APP/Contents/Resources/resources/agent/disk-agent-aarch64-macos"   # flags=0x10000(runtime)
lipo -archs "$APP/Contents/MacOS/disk-usage-explorer"                              # x86_64 arm64

DMG=~/Downloads/Disk-Usage-Explorer_*_universal.dmg
spctl -a -t open --context context:primary-signature -vv $DMG   # accepted, source=Notarized Developer ID
xcrun stapler validate $DMG

curl -sL https://github.com/gsabran/tidy-disk-releases/releases/latest/download/latest.json | jq .
```

The release workflow runs the same `codesign`, `spctl` and `stapler` checks before publishing, so a failure there stops the release.

**Update from an older version:** keep the previous release installed, cut the next one, then launch the old app. It should prompt "Disk Usage Explorer X is available", download, install, and relaunch on the new version (check **Disk Usage Explorer → About**). **Check for Updates…** in the app menu does the same on demand and says when you're already up to date.

## Troubleshooting

- **Notarization rejected:** the log names the offending file. Fetch it with `xcrun notarytool log <submission-id> --key AuthKey_<KEYID>.p8 --key-id <KEYID> --issuer <ISSUER>`. Unsigned Mach-O files under `Contents/Resources` are the usual cause: the bundler doesn't sign `bundle.resources`, which is why the workflow signs the macOS remote agents itself.
- **Updater says the signature is invalid:** the `pubkey` in `tauri.conf.json` doesn't match `TAURI_SIGNING_PRIVATE_KEY`.
- **Publish step gets 403/404:** `RELEASES_REPO_TOKEN` expired or lacks Contents: write on gsabran/tidy-disk-releases.
- **Local builds:** `pnpm tauri build` needs the updater private key because `createUpdaterArtifacts` is on. Use `pnpm app`, or pass `--config '{"bundle":{"createUpdaterArtifacts":false}}'`.
