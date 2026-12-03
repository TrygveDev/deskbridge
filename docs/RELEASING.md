# Releasing Deskbridge

Releases are built by [`.github/workflows/release.yml`](../.github/workflows/release.yml). A run
produces:

| File | What it is |
| --- | --- |
| `Deskbridge-<version>-windows-x64-setup.exe` | Windows installer (Inno Setup) |
| `Deskbridge-<version>-windows-x64.zip` | Windows, portable: unzip and run `deskbridge.exe` |
| `Deskbridge-<version>-macos-universal.dmg` | macOS 13+, Apple silicon and Intel |
| `deskbridge_<version>_amd64.deb` | Ubuntu 22.04+ / Debian 12+ |
| `deskbridge-<version>-linux-x86_64.tar.gz` | Other Linux: binary, desktop file, icon |
| `SHA256SUMS.txt` | Checksums of all of the above |

## Cutting a release

1. Bump the version in the root `Cargo.toml` (`[workspace.package] version`), then run
   `cargo check` so `Cargo.lock` picks it up. Commit both:

   ```sh
   git commit -am "Deskbridge 0.3.0"
   ```

2. Tag the commit with the same version, prefixed with `v`, and push both:

   ```sh
   git tag v0.3.0
   git push origin main v0.3.0
   ```

3. The tag starts the Release workflow. It builds and tests the three packages and then creates
   the GitHub Release `v0.3.0` with all the files and notes generated from the merged pull
   requests and commits since the last release. Edit the notes on GitHub afterwards if you like.

   - The workflow stops early if the tag doesn't match the version in `Cargo.toml`.
   - A tag with a `-` in it (`v0.3.0-beta.1`) makes a **pre-release**. The Debian package's
     version becomes `0.3.0~beta.1` so it sorts before `0.3.0`. Windows and macOS show the
     numeric part (`0.3.0`) in places that only accept numbers.

**Trying the packages without releasing:** on GitHub, Actions → Release → Run workflow, pick the
branch, leave "publish" unticked. The files appear under the run's *Artifacts*. Ticking "publish"
creates the release (and the tag `v<version>`) at that branch's commit.

## macOS signing and notarization

Without the secrets below the workflow still builds a `.dmg`, but the app in it is only ad-hoc
signed (the log says so). People then have to allow it by hand (see below), and macOS forgets the
Screen Recording and Accessibility permissions on every update, because it grants them per
signature. With a Developer ID certificate, the app is signed with the hardened runtime,
notarized by Apple and stapled, and so is the `.dmg`; it opens without warnings and keeps its
permissions across updates.

You need a paid [Apple Developer Program](https://developer.apple.com/programs/) membership.

### 1. Create a Developer ID Application certificate

1. On a Mac, open **Keychain Access** → Keychain Access menu → Certificate Assistant →
   **Request a Certificate From a Certificate Authority…**. Enter your email, choose
   "Saved to disk", and save the `.certSigningRequest` file.
2. At [developer.apple.com → Certificates](https://developer.apple.com/account/resources/certificates/list)
   click **+**, choose **Developer ID Application** (G2 Sub-CA), upload the request and download
   the `.cer`.
3. Double-click the `.cer` to add it to your login keychain. It shows up under **My Certificates**
   as `Developer ID Application: Your Name (TEAMID)` with a private key under it.

(Alternatively: Xcode → Settings → Accounts → Manage Certificates → + → Developer ID
Application.)

### 2. Export it as a .p12 and base64 it

1. In Keychain Access → **My Certificates**, right-click the Developer ID Application certificate
   (the certificate, so that its private key is included) → **Export…** → format
   **Personal Information Exchange (.p12)**. Choose a strong password.
2. Base64 it onto the clipboard:

   ```sh
   base64 -i DeveloperID.p12 | pbcopy
   ```

Delete the `.p12` once it's stored as a secret.

### 3. Find the signing identity and Team ID

```sh
security find-identity -v -p codesigning
#   1) 0123ABCD… "Developer ID Application: Jane Doe (AB12CD34EF)"
```

The quoted text is the signing identity; the 10 characters in parentheses are the **Team ID**
(also shown at [developer.apple.com → Membership details](https://developer.apple.com/account#MembershipDetailsCard)).

### 4. Create an app-specific password (for notarization)

1. Sign in at [account.apple.com](https://account.apple.com) with the Apple ID that belongs to
   the developer team.
2. **Sign-In and Security → App-Specific Passwords → +**, name it e.g. "Deskbridge notarization".
3. Copy the password (`abcd-efgh-ijkl-mnop`).

### 5. Add the secrets to the repository

GitHub → the repository → **Settings → Secrets and variables → Actions → New repository secret**:

| Secret | Value |
| --- | --- |
| `MACOS_CERTIFICATE` | the base64 text from step 2 |
| `MACOS_CERTIFICATE_PASSWORD` | the `.p12` password |
| `MACOS_SIGNING_IDENTITY` | `Developer ID Application: Jane Doe (AB12CD34EF)` |
| `APPLE_ID` | the Apple ID email |
| `APPLE_TEAM_ID` | `AB12CD34EF` |
| `APPLE_APP_PASSWORD` | the app-specific password |

The next run signs and notarizes; the macOS job's log ends with "Signed, notarized and stapled."

**Alternative to the Apple ID: an App Store Connect API key** (doesn't depend on a person's
account). At [App Store Connect → Users and Access → Integrations → Team Keys](https://appstoreconnect.apple.com/access/integrations/api)
create a key with the *Developer* role, download the `.p8` (only possible once), and set these
secrets instead of `APPLE_ID` / `APPLE_TEAM_ID` / `APPLE_APP_PASSWORD`:

| Secret | Value |
| --- | --- |
| `APPLE_API_KEY` | the contents of the `.p8` file (or its base64) |
| `APPLE_API_KEY_ID` | the key's ID, e.g. `2X9R4HXF34` |
| `APPLE_API_ISSUER` | the Issuer ID shown above the keys list (a UUID) |

If both are set, the API key is used.

**Building locally:** `packaging/macos/build-dmg.sh` reads the same variables. On your own Mac
leave `MACOS_CERTIFICATE` unset (the certificate is already in your keychain), set
`MACOS_SIGNING_IDENTITY`, and for notarization either the variables above or a saved profile:

```sh
xcrun notarytool store-credentials deskbridge --apple-id you@example.com --team-id AB12CD34EF
MACOS_SIGNING_IDENTITY="Developer ID Application: Jane Doe (AB12CD34EF)" \
NOTARY_KEYCHAIN_PROFILE=deskbridge packaging/macos/build-dmg.sh
```

## What people see with unsigned builds

### Windows

The installer and `deskbridge.exe` aren't code-signed, so **Microsoft Defender SmartScreen**
shows "Windows protected your PC" the first times they're downloaded and run. Click
**More info → Run anyway**. (The warning fades as a file builds up reputation; an
[Authenticode certificate](https://learn.microsoft.com/windows/win32/seccrypto/cryptography-tools)
or [Azure Trusted Signing](https://learn.microsoft.com/azure/trusted-signing/) removes it.)
The installer installs just for the current user by default (into
`%LOCALAPPDATA%\Programs\Deskbridge`), with no administrator prompt, so updates don't ask
either. Its first screen also offers "For everyone", which installs to Program Files and asks for
administrator rights (silently: `/ALLUSERS`).

If Tailscale isn't installed, the options page has "Install Tailscale (needed to connect)",
ticked. Setup then downloads Tailscale's installer (about 170 MB) from pkgs.tailscale.com and
runs it with `msiexec /passive` once Deskbridge is in place; Windows asks for permission for that
part. If the download or install fails, Setup says so and finishes anyway: the app offers the
same install in its first steps. Updates (`/UPDATE`) never offer it. Silently:
`/MERGETASKS=!installtailscale` leaves it out.

### macOS (without the secrets above)

Opening the app says *"Deskbridge" can't be opened because Apple cannot check it for malicious
software* (or, for a downloaded file, that it's damaged or from an unidentified developer).
To allow it:

- macOS 15 and later: try to open it once, then **System Settings → Privacy & Security**,
  scroll down to the message about Deskbridge and click **Open Anyway**, then confirm.
- macOS 13–14: right-click (Control-click) Deskbridge in Applications → **Open** → **Open**.
- Or in Terminal: `xattr -dr com.apple.quarantine /Applications/Deskbridge.app`

After every update of an unsigned build, macOS asks again for **Screen Recording** and
**Accessibility** (System Settings → Privacy & Security); remove the old Deskbridge entry and
allow the new one.

### Linux

Nothing is signed and nothing warns: `sudo apt install ./deskbridge_<version>_amd64.deb` (or
double-click it) installs it with its dependencies, and Deskbridge appears among the
applications. `apt` also offers Tailscale, which Deskbridge needs, if its repository is set up
([tailscale.com/download/linux](https://tailscale.com/download/linux)). To verify a download:
`sha256sum -c SHA256SUMS.txt --ignore-missing`.

From the `.tar.gz`: extract it and run `./deskbridge`. It needs Vulkan, Wayland or X11
(xkbcommon), fontconfig and ALSA libraries, which desktop installs have.

## Installers in this repository

| Path | |
| --- | --- |
| `crates/app/build.rs` | Embeds the icon and version info in `deskbridge.exe` |
| `packaging/windows/deskbridge.iss` | Inno Setup script (needs Inno Setup 6.6 or later) |
| `packaging/windows/wizard/` | The wizard's images, one per DPI scale |
| `packaging/macos/build-dmg.sh` | Universal `.app`, signing, notarization, `.dmg` |
| `packaging/macos/dmg-settings.py`, `dmg/` | The `.dmg` window's layout ([dmgbuild](https://github.com/dmgbuild/dmgbuild)) and background |
| `packaging/macos/Info.plist`, `Deskbridge.entitlements` | The bundle's metadata and hardened-runtime entitlements |
| `packaging/linux/build-deb.sh` | `.deb` and `.tar.gz` |
| `packaging/linux/deskbridge.desktop` | The Linux menu entry |
| `packaging/linux/io.github.trygvedev.deskbridge.metainfo.xml` | AppStream metadata for software centres |
| `packaging/icon/make_icon.py` | Draws the icon in every format above, the wizard images and the `.dmg` background |
| `.github/scripts/` | The release workflow's installer and update tests, and its screenshots |

The Windows installer's `AppId` (in `deskbridge.iss`) must never change: upgrades find the
installed copy by it. Settings live outside the install folder (`%APPDATA%\Deskbridge`,
`~/Library/Application Support/Deskbridge`, `~/.config/deskbridge`) and survive uninstalling.

### What the in-app updater relies on

`crates/app/src/update.rs` reads the GitHub releases list and picks files by name, so keep these
the same:

- The asset names in the table at the top, and `SHA256SUMS.txt` in `sha256sum` format
  (`<hex>  <file name>` per line).
- Windows: the updater runs `Deskbridge-X-windows-x64-setup.exe /VERYSILENT /SUPPRESSMSGBOXES
  /NORESTART /UPDATE` and quits. With `/UPDATE` the setup keeps the previous install's folder,
  mode and options, leaves the "open when I sign in" Run value alone (the app's own switch owns
  it after the first install), and starts `deskbridge.exe --updated` when it's done. The release
  workflow tests this end to end against a fake release list (`.github/scripts/`).
- The installed copy counts as updatable because `unins000.exe` sits beside it.
