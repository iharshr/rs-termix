# Encrypted GitHub profile and folder sync

This preview provides an explicit CLI operation. It does not create a repository, run on a schedule or sign you into GitHub. Use a private repository dedicated to configuration. The code repository named `rs-termix` is rejected as a sync target.

SSH tunnels and OpenConnect profiles stay in the local database. Syncing an SSH host never opens a port or starts a VPN. If the host address, username or SSH port changes, edit its tunnel in [Network](NETWORK.md) and select the new destination before starting it.

## Before the first sync

1. Choose an existing private repository such as `OWNER/rs-termix-config` with an initialized default branch. Only the encrypted file `rs-termix/profiles.age` is managed. Use a separate repo for each independent catalog.
2. Supply `RS_TERMIX_GITHUB_TOKEN` to the sync process. Limit the token to the chosen repository. Reading needs repository metadata and contents access. Publishing also requires contents write access. See the [GitHub Contents API](https://docs.github.com/en/rest/repos/contents).
3. Supply a strong, unique `RS_TERMIX_SYNC_PASSPHRASE` through a secret manager. The CLI requires at least 12 characters. Save the passphrase separately. Another device needs the same secret. GitHub login alone cannot recover an encrypted catalog.
4. Back up each device's local database with the app closed. Start with one authoritative device and an empty database on the second. Independently importing identical hosts on both devices assigns different UUIDs, which can create duplicate endpoint conflicts.

Keep tokens, passphrases, exports, database files and recovery material out of Git, shell history and screenshots. Environment variables are a development interface. Use a narrowly scoped process environment and remove the variables after the operation.

## Preview and apply

Run the first command on device A and review the proposed local and remote additions, edits and deletions. The second command recalculates the merge against the current state and applies it. A preview does not reserve a revision. If another device may have changed the repository, review again before proceeding.

```sh
./target/release/rs-termix sync OWNER/rs-termix-config
./target/release/rs-termix sync OWNER/rs-termix-config --apply
```

Repeat on device B with the same repo and passphrase. Prefix the subcommand with `--db PATH` if you selected a different database. Reload the UI to see changes made from the CLI. Each invocation processes the **entire host catalog**. Changes include deletions. No profile is automatically connected.

The portable data contains stable IDs, names, addresses, ports, usernames, host groups, tags, pins and saved remote directory paths. The runtime encrypts the snapshot using the [age format](https://age-encryption.org/) before publishing to GitHub. The SQLite file, saved scripts, parameter values, passwords, private keys, command history and session output stay out of the snapshot. GitHub can still observe repository ownership, timing, file size and commit history.

## Saved folders and upgrades

**Update every device before the first apply.** This build reads profile-only version 1 snapshots and publishes version 2. Older clients will reject version 2. If the CLI has already stored a version 2 base and encounters a version 1 remote, it stops. Check the repository history and restore the expected encrypted snapshot.

On each device, the preview reports additions and deletions of saved folders separately for the local database and the private repository. It omits names and paths. The first upgrade treats existing local folders as additions. Run preview and apply on device A, then B, then A again to bring both up to date. Close and reopen Files to see the imported bookmarks.

- Different folders added to the same host merge. Removing a previously synced folder also removes it on a device that left it unchanged. This removes a shortcut only. No remote directory is deleted.
- Folders are exact paths keyed by the host ID. Spaces and Unicode are preserved. A host can have up to 64 paths, each up to 4096 bytes. A merged set over this limit stops publication.
- If one device changes the address, username or port, or deletes a host while the other edits its bookmarks, sync stops for review. Applying a destination change also removes the old destination’s local scripts. The preview warns how many would be removed. Back them up first.
- Sync never connects to a target or runs a script. A saved script retains its original working directory even if a folder shortcut is removed.

The format permits up to 1,024 profiles and 1 MiB of encoded JSON. The GitHub transport imposes a narrower 1,000,000-byte ciphertext limit so that it can read the result back through the same API. A successful sync retains the encrypted common base in the local database. The local host catalog itself remains plaintext.

## Resolving failures

| Situation | What to do |
| --- | --- |
| Both devices edited the same UUID differently, or one edited what the other deleted | The merge stops. Compare the devices against the last known good state. Reconcile manually and preview again. The preview has no conflict editor |
| Folder edits conflict with a changed SSH destination | Back up both databases. Decide which host owns each path and reconcile the destination before retrying. A path is never silently reassigned to another server |
| Different UUIDs point to the same address, port and username | Back up both catalogs. Identify which record to keep and reconcile before retrying. Use a fresh second database when onboarding |
| Wrong passphrase or invalid ciphertext | Confirm the repository and passphrase. Preserve both copies. Do not replace the remote snapshot with an empty one |
| Remote file disappeared after a successful sync | Restore the expected file from the private repo's history. A known base prevents silently treating disappearance as an empty catalog |
| Remote revision changed while publishing | The conditional write can fail. Rerun preview and review the new plan |
| Remote publication succeeded but local state changed before commit | Keep the database and encrypted base intact. Preview again to reconcile. The local transaction rejects stale data |
| History was rewritten or an older valid snapshot was restored | Stop and compare with a backup. The current CLI cannot prove freshness of an otherwise valid encrypted file |

Testing uses a mock remote with two independent SQLite databases. Complete a real, authorized two-device drill before relying on this for recovery. The [roadmap](ROADMAP.md) covers GitHub sign-in, a GUI for conflict resolution, revision history checks and selective sync.
