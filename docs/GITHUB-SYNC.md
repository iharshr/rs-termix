# Encrypted GitHub profile sync

This preview provides an explicit CLI operation. It does not create a repository, run on a schedule or sign you into GitHub. Use a private repository dedicated to configuration. The code repository named `rs-termix` is rejected as a sync target.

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

The portable data contains stable IDs, names, addresses, ports, usernames, folders, tags and pins. The runtime encrypts this versioned snapshot using the [age format](https://age-encryption.org/) before publishing to GitHub. It never uploads the SQLite file, passwords, private keys, command history or session output. GitHub can still observe repository ownership, timing, file size and commit history.

The format permits up to 1,024 profiles and 1 MiB of encoded JSON. The GitHub transport imposes a narrower 1,000,000-byte ciphertext limit so that it can read the result back through the same API. A successful sync retains the encrypted common base in the local database. The local host catalog itself remains plaintext.

## Resolving failures

| Situation | What to do |
| --- | --- |
| Both devices edited the same UUID differently, or one edited what the other deleted | The merge stops. Compare the devices against the last known good state. Reconcile manually and preview again. The preview has no conflict editor |
| Different UUIDs point to the same address, port and username | Back up both catalogs. Identify which record to keep and reconcile before retrying. Use a fresh second database when onboarding |
| Wrong passphrase or invalid ciphertext | Confirm the repository and passphrase. Preserve both copies. Do not replace the remote snapshot with an empty one |
| Remote file disappeared after a successful sync | Restore the expected file from the private repo's history. A known base prevents silently treating disappearance as an empty catalog |
| Remote revision changed while publishing | The conditional write can fail. Rerun preview and review the new plan |
| Remote publication succeeded but local state changed before commit | Keep the database and encrypted base intact. Preview again to reconcile. The local transaction rejects stale data |
| History was rewritten or an older valid snapshot was restored | Stop and compare with a backup. The current CLI cannot prove freshness of an otherwise valid encrypted file |

Testing uses a mock remote with two independent SQLite databases. Complete a real, authorized two-device drill before relying on this for recovery. The [roadmap](ROADMAP.md) covers GitHub sign-in, a GUI for conflict resolution, revision history checks and selective sync.
