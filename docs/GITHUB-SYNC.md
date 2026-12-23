# GitHub login and encrypted workspace sync

Open **Account & sync** on desktop. To enable it in the browser, run the following command on the computer hosting your workspace. Use the complete private URL it prints.

```sh
rs-termix serve --enable-sync
```

The browser controls the local runtime and its database. Keep the launch URL private. Closing a browser tab leaves the Rust worker running until you pause sync, sign out or stop the runtime. The desktop app starts no web server. Use one active sync runtime per SQLite file.

[Desktop setup screen](images/desktop-account.png) · [Browser setup screen](images/web-account.png)

## Connect your first device

1. Back up the local database with the app closed. Update every device before enabling workspace sync. Older builds cannot read version 3 snapshots.
2. [Create a dedicated private repository](https://github.com/new), for example `owner/rs-termix-config`, with an initialized default branch. Choose **Private** and add a README. The app rejects public, archived, disabled and redirected repositories and any repository named `rs-termix`. It only manages `rs-termix/profiles.age` in the chosen repository.
3. Sign in using either method below. GitHub sign-in grants access to the repository. Unlocking the encrypted data requires a separate passphrase.
4. Enter the repository as `owner/name`. Choose a strong unique passphrase of at least 12 characters and at most 4,096 UTF-8 bytes. Save it in your password manager. **Losing the passphrase can make the synced data unrecoverable.**
5. Choose **Preview**. Review local and remote counts, including deletions. Check saved scripts for embedded secrets. A preview writes no local catalog or remote data. Approval is single-use, expires after two minutes and checks the reviewed database and remote version again.
6. Optionally enable **Remember on this device**. Choose **Apply reviewed changes & enable automatic sync**. This authorizes future merges of all supported categories, including deletions, without a new prompt for every edit. Local SQLite records remain readable by your operating system account.

### Sign in with GitHub

Use a [GitHub App](https://github.com/settings/apps) that you trust. Enable **Device flow** in the app registration, grant **Contents** read and write access, and install it on just the private configuration repository. Metadata read access is also needed. You can disable webhooks. See GitHub's [device flow guide](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-a-user-access-token-for-a-github-app#using-the-device-flow-to-generate-a-user-access-token).

Supply the app's **public client ID** in the panel, set `RS_TERMIX_GITHUB_CLIENT_ID` on the runtime, or set it when building the binary. An environment value overrides a build-time value. This checkout includes no shared GitHub App registration. Never enter a client secret or app private key.

Select **Sign in with GitHub**, open [github.com/login/device](https://github.com/login/device), and enter the short code shown by rs-termix. Check the app identity and repository access before approving. Enter only a code from a sign-in you initiated. The runtime polls GitHub, verifies the returned user and [refreshes expiring device grants](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/refreshing-user-access-tokens) when the provider supplies a refresh token.

### Use a fine-grained token

If you do not have a GitHub App, [create a fine-grained personal access token](https://github.com/settings/personal-access-tokens/new) restricted to the private configuration repository with **Contents** read and write access. Enter it in the masked token field. The runtime verifies the account before preview. Replace an expired token by signing out and connecting again. GitHub credentials used for Projects and encrypted sync are independent.

## What travels

| Included in the encrypted snapshot | Stays on each device |
| --- | --- |
| SSH host IDs, names, addresses, ports, usernames, groups, tags and pins | Private keys, SSH agent, accepted host keys and credentials |
| Saved remote folder bookmarks | Local file picker paths and transfer state |
| Script definitions including literal command text, remote working directory and destination | Prompted parameter values, execution approvals and output |
| Local, remote and SOCKS tunnel definitions with the exact SSH endpoint | Live listeners, processes and connections |
| OpenConnect gateway, protocol and optional username hint | VPN passwords, certificates and active sessions |
| Pinned navigation, sidebar visibility and width, stacked or side-by-side terminal layout | Window placement, open sessions, API keys, AI chats, project paths, files and plans |

**Literal text in a saved script is included.** Avoid embedding credentials in scripts. Sync never executes a command, opens a port, connects to SSH, activates a VPN or transfers host trust. Review received commands and destinations before use. Retargeting or deleting a host clears its bound scripts and bookmarks. Tunnels retain their original endpoint and require a fresh edit after the destination changes.

## Automatic updates and another device

The worker checks a SQLite change counter every four seconds while enabled. It checks GitHub about every 90 seconds when idle and retries after failures. **Sync now** requests an immediate check. A matching encrypted base avoids repeated passphrase work on an unchanged, already unlocked vault.

On a second device start with an empty database, sign in and use the same repository and passphrase. Preview and enable sync. Importing the same catalog twice can create duplicate endpoints with different IDs. A browser and desktop sharing a database already share local data.

By default, the token and passphrase stay in runtime memory for the session. **Remember** stores the login, refresh information if present, repository and passphrase together in the runtime user's OS credential store. Windows uses Credential Manager, macOS uses Keychain and Linux uses `/usr/bin/secret-tool` with an unlocked Secret Service. On Linux install `libsecret-tools` on Debian/Ubuntu or `libsecret` on Fedora if needed. Headless systems without a credential service can use session-only mode. SQLite stores a random local device reference. The reference is bound to the current database path. A remembered runtime attempts a sync on next launch, including browser runtimes launched with `--enable-sync`.

**Pause** stops updates and forgets saved credentials while keeping this session signed in. **Sign out** also clears the in-memory login. Neither action deletes the GitHub repository or local records. Revoke access independently on GitHub if a device is lost. If a keychain is inaccessible, unlock it and restart or forget the saved login. Check the system credential store for leftover rs-termix entries when cleanup fails.

## Merging and recovery

The runtime decrypts a common ancestor and the remote snapshot, merges independent changes and checks the result against the current database. A conditional [GitHub Contents API](https://docs.github.com/en/rest/repos/contents) write uses the observed file revision. A single SQLite transaction verifies the original inputs again and updates all categories and the encrypted base. A v1 or v2 catalog can be upgraded. A known v3 base rejects a downgrade.

| Situation | Recovery |
| --- | --- |
| Competing edits, deletion versus edit, or duplicate identities | Publication stops. Compare the records on the devices. Save matching values or undo one side, then use **Sync now**. Automatic retries never choose a winner for you. |
| A reviewed source or revision changed | Preview again. The previous approval cannot be reused. |
| Wrong passphrase or invalid encrypted data | Confirm the repository and passphrase. Preserve both copies. Do not replace the remote file with an empty catalog. |
| Deleted snapshot with a known local base | Restore the intended encrypted file from repository history before retrying. |
| Remote write succeeded but local commit failed | Keep the database, passphrase and encrypted base. Retry the merge after checking the local changes. |
| Rewritten history or older valid ciphertext | Pause and compare with an independent backup. A valid encrypted snapshot alone cannot prove freshness. |

The encrypted file has a 1,000,000-byte limit. GitHub can observe timing, file size, commit history and repository ownership. Keep independent backups. This feature does not rotate vault keys or provide a conflict editor.

## Manual CLI

Supply `RS_TERMIX_GITHUB_TOKEN` and `RS_TERMIX_SYNC_PASSPHRASE` through a process-scoped secret manager. Keep them out of command arguments and shell history. Pause automatic sync before a separate CLI operation.

```sh
rs-termix sync OWNER/rs-termix-config --workspace
rs-termix sync OWNER/rs-termix-config --workspace --apply
```

The CLI recalculates the merge when applying. Without `--workspace`, existing scripts continue to preview and publish only profiles and folder bookmarks. This legacy mode refuses a v3 vault. The older profile-only v1 format upgrades to v2 in legacy mode.

See [verification](VERIFICATION.md) for simulated GitHub and credential-store tests. A live two-device account verification remains in the [roadmap](ROADMAP.md).
