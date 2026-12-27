# GitHub login and encrypted workspace sync

Open **Account & sync**. The page is headed **GitHub account & sync**. The desktop app needs no flag. For the browser, run the following command on the computer hosting your workspace and use the complete private URL it prints. Without the flag the page says that sync is off.

```sh
rs-termix serve --enable-sync
```

The browser controls the local runtime and its database. Keep the launch URL private. Closing a browser tab leaves the Rust worker running until you pause sync, sign out or stop the runtime. The desktop app starts no web server. Use one active sync runtime per SQLite file.

## Choose your sign-in method

**Restricted · GitHub App** is selected by default. Choose it to limit GitHub access to a single repository. Authorize [rs-termix-sync](https://github.com/apps/rs-termix-sync) and grant it access to just your personal `rs-termix-config` repository. See [restricted installation](#restricted-installation) for first-time setup.

**Automatic setup · OAuth** creates or reuses your personal private `rs-termix-config` repository directly after GitHub authorization. No GitHub App installation or GitHub CLI is required. Choose **Sign in with GitHub OAuth** and verify the application name **rs-termix Automatic Sync**.

GitHub requires the [`repo` scope to create private repositories](https://docs.github.com/en/rest/repos/repos#create-a-repository-for-the-authenticated-user) using OAuth. This [grants broad access](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/scopes-for-oauth-apps), including read and write access to public and private repositories available to that authorization. rs-termix limits OAuth sync to your personal `rs-termix-config` and checks the repository ID before applying changes. That safeguard is enforced by the client. The token itself has broader powers. Choose restricted access if you want GitHub to enforce a narrower grant.

## Connect your first device

1. Back up the local database with the app closed. Update every device before enabling workspace sync. Older builds cannot read newer snapshots (see [saved layouts](#saved-layouts)).
2. Select a method and click its sign-in button. Desktop and browser copy the short device code and open GitHub. Paste the code, check the app name and account, then authorize. If blocked, use **Copy code & open GitHub** or enter the displayed code manually at [github.com/login/device](https://github.com/login/device). Authorize only a code from a sign-in you initiated.
3. The app looks for `YOUR-LOGIN/rs-termix-config`. It reuses a verified private repository or tries to create one. Restricted access may prompt for installation. With OAuth, **Retry OAuth setup** repeats a failed or interrupted lookup before any creation attempt. Check GitHub permissions or account restrictions if it fails again.
4. OAuth uses the displayed personal repository. Restricted access also lets you choose another dedicated private repository as `owner/name`. Choose a strong unique passphrase of at least 12 characters and at most 4,096 UTF-8 bytes. Save it in your password manager. **Losing the passphrase can make the synced data unrecoverable.**
5. Choose **Preview encrypted sync**. Review local and remote counts, including deletions. Check saved scripts for embedded secrets. A preview writes no local catalog or remote data. Approval is single-use, expires after two minutes and checks the reviewed database and remote version again.
6. Optionally enable **Remember on this device**. Choose **Apply reviewed changes & enable automatic sync**. This authorizes future merges of all supported categories, including deletions, without a new prompt for every edit. Local SQLite records remain readable by your operating system account.

Signing out removes local credentials for the device. To revoke the broader grant across devices, open [Authorized OAuth Apps](https://github.com/settings/applications) and revoke **rs-termix Automatic Sync**. Other devices using OAuth will need to sign in again. You can use restricted access with the same personal repository and passphrase after installing the GitHub App there.

### Restricted installation

GitHub treats [device authorization](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-a-user-access-token-for-a-github-app#using-the-device-flow-to-generate-a-user-access-token) and installation as separate approvals. The built-in app requests **Administration** read/write for [private repository creation](https://docs.github.com/en/rest/repos/repos#create-a-repository-for-the-authenticated-user), **Contents** read/write for encrypted snapshots and required **Metadata** read access. Administration also grants management powers on the repositories you select. Restrict installation to the dedicated sync repository. You can [review or revoke the installation](https://github.com/settings/installations) at any time.

The first time you sign in, GitHub can refuse creation before installation and require an existing repository before installation. **No GitHub CLI is needed on either device.**

1. If the repository is missing, select **Create private repository on GitHub**. Check the personal owner and **Private** visibility on the [prefilled form](https://github.com/new?name=rs-termix-config&visibility=private&readme=1), turn on **Add README** and create the repository. Skip this step if it exists.
2. Choose **Install or configure rs-termix-sync**, select **Only select repositories** and choose just `rs-termix-config`. GitHub requires this permission from you.
3. Return to rs-termix. Desktop and web check access for up to three minutes with the panel open. The browser also checks when you return from the installation link. These automatic checks are read-only. If needed, **Retry private repository setup** repeats the lookup and creation attempt.

If the runtime computer has a system installation of `gh`, **Optional · Create with my matching GitHub CLI login** provides a shortcut for step 1. Only that button authorizes running the CLI. The adapter checks the account name and numeric ID against the authorized user before creation. It never requests a CLI token. The runtime [refreshes expiring device grants](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/refreshing-user-access-tokens) when the provider supplies a refresh token.

Sign-in can create a repository. **It cannot upload your workspace.** A separate preview and approval starts encrypted sync. The only managed workspace file is `rs-termix/profiles.age`. The app rejects public, archived, disabled or redirected repositories and any repository named `rs-termix`. Automatic provisioning rejects forks and mismatched owners. If the device has already synced to a repository that becomes inaccessible, restore access instead of creating a replacement.

### Use your own GitHub App

For an existing repository, a self-managed [GitHub App](https://github.com/settings/apps) needs device flow, **Contents** read/write and **Metadata** read. Install it only on your private sync repository. Set `RS_TERMIX_GITHUB_CLIENT_ID` at runtime or build time to override the built-in sign-in choices. An explicitly empty environment value enables manual client ID entry. Custom registrations use an existing repository. Only the explicit built-in OAuth choice requests the `repo` scope. Never provide a client secret or private key.

### Use a fine-grained token

As an alternative, [create a fine-grained personal access token](https://github.com/settings/personal-access-tokens/new) restricted to the private configuration repository with **Contents** read and write access. Enter it in the masked token field. The runtime verifies the account before preview. Replace an expired token by signing out and connecting again. GitHub credentials used for Projects and encrypted sync are independent.

## What travels

| Included in the encrypted snapshot | Stays on each device |
| --- | --- |
| SSH host IDs, names, addresses, ports, usernames, groups, tags and pins | Private keys, saved passwords and passphrases, SSH agent, accepted host keys, SSH authentication and engine choices, and other credentials |
| Saved remote folder bookmarks | Local file picker paths and transfer state |
| Named layouts, ordered tab and pane definitions, host IDs and destinations, divider positions and assistant visibility | Restore-on-startup switch, last workspace, drafts, terminal buffers, active connections and Quick Connect targets |
| Script definitions including literal command text, remote working directory and destination | Prompted parameter values, execution approvals and output |
| Local, remote and SOCKS tunnel definitions with the exact SSH endpoint | Live listeners, processes and connections |
| OpenVPN and OpenConnect definitions: servers, type, options and optional username | VPN passwords, keys, certificates, saved trust and active sessions |
| Pinned navigation, sidebar visibility and width, stacked or side-by-side terminal layout | Window placement, open sessions, API keys, AI chats, project paths, files and plans |

**Literal text in a saved script is included.** Avoid embedding credentials in scripts. Sync never executes a command, opens a port, connects to SSH, activates a VPN or transfers host trust. Review received commands and destinations before use. Retargeting or deleting a host clears its bound scripts and bookmarks, except that a change arriving through sync is [held](#held-changes) on a device that would lose data. Tunnels retain their original endpoint and require a fresh edit after the destination changes.

## Saved layouts

Open **Layouts** in the header (on desktop, the **All tabs and layouts** button), enter a name and choose **Save layout**. When automatic sync is enabled, use **Sync now** for an immediate update or wait for the next check. Open it on the second device and choose the layout to restore it. You can share up to 32 names, each up to 96 UTF-8 bytes. A layout has up to 100 tabs and four visible panes. Desktop pins Dashboard first and skips the browser import screen. Web skips the native MCP setup tab. Both skip destinations whose ID, address, username or port changed. Restoring an existing tab preserves the live session. Other terminals wait for **Connect**.

**Upgrade all clients before syncing layouts.** Desktop keeps existing named layouts in SQLite. Opening the updated web app on the old browser origin imports its local layouts into the runtime database. An existing name in SQLite wins. The browser keeps the previous list under `termix-legacy-layout-backup`. If sync is active, these saved layouts are eligible for the next automatic update.

The first synced layout upgrades the encrypted workspace from v3 to v4. A vault stays on v4 after the last layout is deleted. Older builds cannot read v4. A network profile with a newer field, such as any OpenVPN profile, a group, a reported system or a needed certificate file, upgrades the vault to v5. Releases up to v0.3.1 cannot read v5. Different names merge independently. If two devices edit the same name differently, or one deletes it while another edits it, sync stops before writing. Preserve the arrangement you want under a new name, reconcile the original on both devices and use **Sync now**.

**Restore last workspace on startup** is off by default. It uses a separate local copy. Desktop updates it on normal exit. Web stores it as you work in browser storage scoped to the origin, including the port. Use a stable local port for repeat visits. Switching it off clears the copy and keeps your named layouts.

## Automatic updates and another device

The worker checks a SQLite change counter every four seconds while enabled. It checks GitHub about every 90 seconds when idle and retries after failures. **Sync now** requests an immediate check. A matching encrypted base avoids repeated passphrase work on an unchanged, already unlocked vault.

On a second device start with an empty database, sign in and use the same repository and passphrase. Preview and enable sync. Importing the same catalog twice can create duplicate endpoints with different IDs. A browser and desktop sharing a database already share local data.

By default, the token and passphrase stay in runtime memory for the session. **Remember** stores the login, refresh information if present, repository and passphrase together in the runtime user's OS credential store. Windows uses Credential Manager, macOS uses Keychain and Linux uses `/usr/bin/secret-tool` with an unlocked Secret Service. On Linux install `libsecret-tools` on Debian/Ubuntu or `libsecret` on Fedora if needed. Headless systems without a credential service can use session-only mode. SQLite stores a random local device reference. The reference is bound to the current database path. A remembered runtime attempts a sync on next launch, including browser runtimes launched with `--enable-sync`.

**Pause** stops updates and forgets saved credentials while keeping this session signed in. **Sign out** also clears the in-memory login. Neither action deletes the GitHub repository or local records. Revoke access independently on GitHub if a device is lost. If a keychain is inaccessible, unlock it and restart or forget the saved login. Check the system credential store for leftover rs-termix entries when cleanup fails.

## Merging and recovery

The runtime decrypts a common ancestor and the remote snapshot, merges independent changes and checks the result against the current database. A conditional [GitHub Contents API](https://docs.github.com/en/rest/repos/contents) write uses the observed file revision. A single SQLite transaction verifies the original inputs again and updates all categories and the encrypted base. A v1 or v2 catalog can be upgraded. A known v3 base rejects a downgrade.

| Situation | Recovery |
| --- | --- |
| Competing edits or deletion versus edit of a host, script, network profile or layout, other than a [held change](#held-changes) | Publication stops and the message counts the conflicts by category. Compare the records on the devices. Save matching values or undo one side, then use **Sync now**. Automatic retries never choose a winner for you. |
| The same host saved separately on two devices with different details or an attached key | Publication stops. Give both copies the same details and remove the private key from this device's copy, then attach it again after syncing. You can instead delete this device's copy. |
| A host deleted and added again on another device while this device holds the deletion, or moved to the destination of another saved host | Publication stops, and the copies cannot be joined. To keep this device's copy, delete the other device's copy there and sync both devices. A deletion that affects data here is then [held](#held-changes). Or delete this device's copy, which also removes its private key, scripts and folders. |
| Different scripts or network profiles saved under one name | Publication stops. Rename one, or make both copies identical without a saved login on this device. |
| A reviewed source or revision changed | Preview again. The previous approval cannot be reused. |
| Wrong passphrase or invalid encrypted data | Confirm the repository and passphrase. Preserve both copies. Do not replace the remote file with an empty catalog. |
| Deleted snapshot with a known local base | Restore the intended encrypted file from repository history before retrying. |
| Remote write succeeded but local commit failed | Keep the database, passphrase and encrypted base. Retry the merge after checking the local changes. |
| Rewritten history or older valid ciphertext | Pause and compare with an independent backup. A valid encrypted snapshot alone cannot prove freshness. |

Records created separately on two devices with identical content are joined under the published ID. Window and navigation settings do not block sync. When two devices change the same setting, the device that publishes last wins.

Sync accepts up to 1,024 hosts, and host names are limited to 256 bytes.

The encrypted file has a 1,000,000-byte limit. GitHub can observe timing, file size, commit history and repository ownership. Keep independent backups. This feature does not rotate vault keys or provide a conflict editor.

## Held changes

A merge can replace data that matters on this device. Sync holds a host deletion, or a new address, port or username, from another device when this device has edited or deleted that host itself, or has a private key, saved scripts or saved folders for it. This device keeps its version. The remote file keeps the other device's change, and every other record syncs as usual.

A hold is reported alongside a successful sync or preview. It is not an error, including with `--apply`. The preview and the sync status name up to three held hosts, where each one moved or that it was deleted, and what would be affected here. The notice returns until the difference is resolved. In either UI, delete the host on both devices or give both copies the same details. If the other device moves the host back to its earlier destination, the hold ends. The scripts and folders saved here stay and are published again. If both devices then have different versions of one script, sync stops with a conflict.

You can also settle a hold in **Account & sync** on desktop or web with **Keep mine** or **Accept theirs**. Each lists what would be removed and asks again before removing anything. The manual CLI has no option. An authenticated client can use the `keep-mine` and `accept-theirs` actions of `POST /api/sync`, sending a held entry's `review` value in `hold`. **Keep mine** publishes this device's host, folders and scripts, and removes the ones the other device saved for that host. **Accept theirs** applies the other change. It discards the folders and scripts saved here for that host, and any attached key unless the destination stays the same. The `review` value covers the contents of the scripts and folders on both sides, not only their number. If the held change is different by then, nothing is applied for it and the list is refreshed.

## Manual CLI

Supply `RS_TERMIX_GITHUB_TOKEN` and `RS_TERMIX_SYNC_PASSPHRASE` through a process-scoped secret manager. Keep them out of command arguments and shell history. Pause automatic sync before a separate CLI operation.

```sh
rs-termix sync OWNER/rs-termix-config --workspace
rs-termix sync OWNER/rs-termix-config --workspace --apply
```

The CLI recalculates the merge when applying. Without `--workspace`, existing scripts continue to preview and publish only profiles and folder bookmarks. This legacy mode refuses v3 and newer vaults. The older profile-only v1 format upgrades to v2 in legacy mode.

See [verification](VERIFICATION.md#live-encrypted-sync-without-github-cli) for the live GitHub round trip, its scope and credential-store checks.
