# Releasing Disk Usage Explorer

**Every merge to `main` ships a release.** [`.github/workflows/release.yml`](../.github/workflows/release.yml) runs on a macOS runner, builds a universal (Apple silicon + Intel) app, signs it with your Developer ID, notarizes and staples the app and the DMG, signs the updater bundle, and publishes everything as a [GitHub Release on this repository](https://github.com/gsabran/tidy-disk/releases). Installed copies check `https://github.com/gsabran/tidy-disk/releases/latest/download/latest.json` on launch (and from **Disk Usage Explorer → Check for Updates…**), so a merge becomes an update prompt for everyone running the app.

There is nothing to type: the version is worked out for you. See [Versioning](#versioning) for how, and [Cutting a minor or major release](#cutting-a-minor-or-major-release) when you want more than a patch bump.

The repository must stay **public**: the updater and the DMG download are both anonymous, and a private repository's release assets need a token.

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

### 4. Add the secrets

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
```

No token is needed for publishing: the release lands in this repository, so the
job's built-in `GITHUB_TOKEN` with `contents: write` covers it.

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

\* Either the API key trio or the Apple ID trio.

### 5. Dry run (recommended)

**Actions → Release → Run workflow** on `main` with **Publish** unchecked builds, signs, notarizes and verifies the current version without publishing anything. Download the `release-v<version>` artifact from the run to inspect the DMG.

## Versioning

The committed version — `0.1.0` in `package.json`, `Cargo.toml`, `Cargo.lock` and `src-tauri/tauri.conf.json` — declares the **series**, `major.minor`. The patch number comes from the tags:

```
pnpm release next   # the version the next merge will ship
pnpm release check  # the committed version; fails if the four files disagree
```

`next` returns the committed version while no tag has claimed it, and otherwise one past the highest `v<major>.<minor>.*` tag:

| Committed | Existing tags | Next release |
| --- | --- | --- |
| `0.1.0` | none | `0.1.0` |
| `0.1.0` | `v0.1.0` | `0.1.1` |
| `0.1.0` | `v0.1.0`, `v0.1.1`, `v0.1.2` | `0.1.3` |
| `0.2.0` | `v0.1.*` only | `0.2.0` |

The workflow calls `next`, then `pnpm release set <version>` to write that version into the four files **without committing**. The version is baked into that build and the tag is created on the merge commit, so `main` is never rewritten by CI and the committed `0.1.0` stays as the series marker. Nothing pushes to `main` from a workflow.

Releases are serialized (`concurrency: release`, never cancelled), which is what keeps the numbering correct: a queued run reads the tags only after the run ahead of it has created its own tag. GitHub keeps just one run pending per group, so merging several PRs in quick succession can skip intermediate patch numbers — the newest merge wins. Nothing breaks; the version simply jumps.

## Cutting a minor or major release

Bump the series in a normal pull request and merge it:

```sh
pnpm release 0.2.0 --notes "Short description users see in the update prompt" --no-push
```

That writes the four files, commits `Release v0.2.0` and creates the annotated tag. Push the commit and the tag together and the tag run publishes exactly `0.2.0`:

```sh
git push --atomic origin HEAD refs/tags/v0.2.0
```

Dropping `--no-push` does that push for you. Either way the branch run is skipped for `Release v*` commits, so the tag run is the only one that publishes.

If you would rather not tag by hand, just change the version in the four files to `0.2.0` on a branch and merge it — `next` finds no `v0.2.*` tag and ships `0.2.0`.

A run takes roughly 20–40 minutes, most of it compiling twice for the universal binary and waiting on Apple's notary service. The release appears on this repository's Releases page only after every asset is uploaded.

## Verifying a release

Download the DMG from <https://github.com/gsabran/tidy-disk/releases/latest> with a browser (so it gets quarantined like a user's download), open it, and drag the app to Applications. Then:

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

curl -sL https://github.com/gsabran/tidy-disk/releases/latest/download/latest.json | jq .
```

The release workflow runs the same `codesign`, `spctl` and `stapler` checks before publishing, so a failure there stops the release.

**Update from an older version:** keep the previous release installed, cut the next one, then launch the old app. It should prompt "Disk Usage Explorer X is available", download, install, and relaunch on the new version (check **Disk Usage Explorer → About**). **Check for Updates…** in the app menu does the same on demand and says when you're already up to date.

## Troubleshooting

- **Notarization rejected:** the log names the offending file. Fetch it with `xcrun notarytool log <submission-id> --key AuthKey_<KEYID>.p8 --key-id <KEYID> --issuer <ISSUER>`. Unsigned Mach-O files under `Contents/Resources` are the usual cause: the bundler doesn't sign `bundle.resources`, which is why the workflow signs the macOS remote agents itself.
- **Updater says the signature is invalid:** the `pubkey` in `tauri.conf.json` doesn't match `TAURI_SIGNING_PRIVATE_KEY`.
- **Publish step gets 403:** the `permissions: contents: write` block on the `release` job is what grants it, so check that first. Otherwise look for a tag ruleset or tag protection rule blocking the tag, or an organization policy capping workflow token permissions.
- **"release vX.Y.Z already exists":** the workflow refuses to reuse a version. Re-running a finished run hits this, since its tag is already claimed; merge again for a fresh patch number, or `gh release delete vX.Y.Z --cleanup-tag` if you really want to redo that exact version.
- **A release is stuck as a draft:** older runs could strand one. The publish step now resolves the draft by id rather than by tag, so it either publishes or fails loudly; delete leftovers with `gh release delete <tag>`.
- **The app says it is up to date after a release:** check `latest.json` actually advanced — `curl -sL https://github.com/gsabran/tidy-disk/releases/latest/download/latest.json | jq .version`. The updater only prompts when that version is higher than the installed one.
- **Local builds:** `pnpm tauri build` needs the updater private key because `createUpdaterArtifacts` is on. Use `pnpm app`, or pass `--config '{"bundle":{"createUpdaterArtifacts":false}}'`.
