# Move SSH profiles from Termix

The importer reads a JSON file. It never connects to Termix, changes its database, starts a session or runs a script. Keep the old installation available until you have verified the new catalog and authenticated to each important host.

## Choose a safe export

1. In the Termix Hosts panel, open **Import / Export** and choose **Export**. Select the hosts to migrate. Choose a share or credential-free export for profiles only. To migrate keys, choose an export that includes credentials and handle the file as a secret. Include connection details, folders, tags, pin state and routing information so rs-termix can recognize unsupported routes.
2. Save the export outside any source or sync repository. Check that the SSH usernames you need are present. Termix can include decrypted private keys and passwords when credentials are selected. See the [official export guide](https://docs.termix.site/guide/import-export/).
3. Start rs-termix ([README](../README.md)) and open the import:
   - Desktop: in the hosts panel, open **More host actions**, choose **Import Termix**, then **Choose Termix JSON export**.
   - Web: choose **Import from Termix** in the side rail, or **Import Termix** under **More host actions** in the hosts panel. Drop the file on the page or browse for it.

   Key import is off by default. To include keys, turn on **Include SSH keys** (desktop) or **Include supported SSH private keys from this export** (web) before you choose the file. Changing it drops the preview, so choose the file again. Review the eligible hosts, skipped count and warnings. Confirm with **Import** only if the addresses, usernames and ports look right. **Cancel preview** writes nothing.
4. Check the resulting catalog and test one non-production connection. On first contact, compare the host key fingerprint with a trusted source before accepting it. Passwords are not imported: enter them when asked or in **Edit host**, where you can choose **Remember on this device**. Migrate the rest after this check passes.

In the browser, the file is sent to the local rs-termix process for the preview and again for the import. The desktop app reads it itself. The importer stores allowed profile fields and, only with explicit opt-in, validated private keys encrypted on this device. Neither the AI assistant nor GitHub sync receives the raw file. A credential-free export minimizes what passes through browser and process memory. Treat terminal output and preview reports as private because they include connection metadata.

## Try it without real hosts

Save this synthetic example in a file outside the project, such as `/tmp/rs-termix-sample.json`. The reserved `.example` name is for inspecting the catalog only.

```json
{
  "version": "1",
  "hosts": [
    {
      "connectionType": "ssh",
      "name": "Build runner",
      "ip": "build.example",
      "port": 2222,
      "username": "operator",
      "folder": "Lab/Build",
      "tags": ["linux", "ci"],
      "pin": true
    }
  ]
}
```

Use a fresh database to rehearse the migration. Run these commands from the project root after building the release binary.

```sh
./target/release/rs-termix --db /tmp/rs-termix-trial.sqlite3 import /tmp/rs-termix-sample.json
./target/release/rs-termix --db /tmp/rs-termix-trial.sqlite3 hosts
./target/release/rs-termix --db /tmp/rs-termix-trial.sqlite3 import /tmp/rs-termix-sample.json --apply
./target/release/rs-termix --db /tmp/rs-termix-trial.sqlite3 import /tmp/rs-termix-sample.json
```

On a fresh database the first command reports one candidate. The second shows an empty catalog. The third imports the host. The last reports one skipped duplicate. Opening a database can create the file and schema even during a preview. It does not add profile rows until apply.

## Import keys or repair an earlier import

A successful profile import does not prove that authentication is configured. If `ssh -i a.pem user@host` works but the imported profile is rejected (`The server rejected the sign-in`, or `Permission denied (publickey)` with system OpenSSH), open **Edit host**, choose **Private key**, attach that same key and save. Check the server, SSH username and port against the working command. rs-termix does not search your filesystem or read paths contained in an export.

Alternatively, reimport a Termix JSON export containing the key with key import enabled. The preview counts keys for new profiles, keys for matching profiles missing a key, existing attached keys, and unavailable keys. Confirming can repair matching profiles without creating duplicate profiles or changing their metadata. Matching uses address (case insensitive), port and the exact username. Profile names are never used to select credentials or destinations. Existing keys are retained. To replace an existing key, use **Edit host**.

For the CLI, add `--include-keys` to both preview and apply:

```sh
./target/release/rs-termix --db /tmp/rs-termix-trial.sqlite3 import /tmp/export-with-keys.json --include-keys
./target/release/rs-termix --db /tmp/rs-termix-trial.sqlite3 import /tmp/export-with-keys.json --include-keys --apply
```

Without `--apply`, preview does not save profiles, keys or a device encryption key. With `--apply` alone, only profiles are imported. An unavailable key may be missing, invalid, ambiguously linked, or unable to be saved on this device. Other eligible profiles can still import. Attach unavailable keys in **Edit host**. Passwords, key passphrases and sudo passwords are never migrated. A protected key asks for its passphrase when connecting. Legacy PEM keys encrypted with AES-256 and encrypted `EC PRIVATE KEY` files need conversion with `ssh-keygen -p`, or system OpenSSH for that host. Keys stay out of reports, host listings and GitHub sync. Another machine needs its own key attachment. Keep the secret export outside source and sync repositories.

## Compatibility contract

| Input or field | Preview behavior |
| --- | --- |
| JSON object with `hosts` array | Reads the standard or share host export |
| Plaintext user export with `userData.sshHosts` | Reads SSH host rows only |
| Bare array of host objects | Accepted for simple interchange |
| `name`, `ip`, `port`, `username` | Use the address for an absent name and 22 for an absent port. Accept `address`, `hostname`, `host` and `user` aliases. Reject contradictory values |
| `credentialAlias` or `credentialId` | Resolve only a unique explicit alias in `credentials` or ID in `userData.sshCredentials`. Use a linked username when absent. Contradictory or ambiguous links cannot supply a key; a row without a usable username is skipped. No name guessing or unrelated credential fallback |
| `folder`, `tags`, `pin` | Preserve the folder or `group` string, parse tag arrays or comma-separated and JSON-encoded lists, carry over pin state |
| Duplicate address, port and username | Skip profile creation without overwriting metadata. With key import enabled, an identical existing profile without a key can receive the validated key. Existing keys are retained |
| Inline `key` / `privateKey`, or a uniquely linked credential key | Import only with explicit key opt-in and existing OpenSSH/PEM validation, at most 64 KiB per key. A resolved inline key with an explicit username takes precedence. Never follow exported paths |
| Passwords, key passphrases, sudo secrets and protocol logins | Excluded from storage and the report |
| Disabled SSH, non-SSH protocols, jump hosts, SOCKS routes or port knocking | Skip the affected rows. Known non-routing SSH options are ignored. Unknown SSH options cause a skip |
| Plugin data, account settings, notes, colors, icons, parent links, terminal preferences, scripts, tunnels and history | Outside this importer. Keep the original export until the remaining workflows have been checked |
| Encrypted backups, raw SQLite, ZIP archives and OpenSSH config | Unsupported. Obtain a supported JSON export from the original application |

Imports are bounded at 16 MiB. Each new profile gets a local UUID. Matching profiles retain their UUID. Applying a batch revalidates it against the current catalog and writes eligible records in one transaction. An invalid row can be skipped while other rows succeed. The report explains the first 20 profile skips by row number. A duplicate profile counts as skipped even when its missing key is imported; use the separate key counts to review authentication changes. An unexpected database failure rolls back the transaction. There is no batch undo. Rehearse on an isolated database or take a backup with the app closed.

## Evidence and future changes

The initial mapping was checked against [Termix host export](https://github.com/Termix-SSH/Termix/blob/fe781f1f18a66eeabb2765cd769e09b69f0bd052/src/backend/hosts/import/host-export.ts), [user export](https://github.com/Termix-SSH/Termix/blob/fe781f1f18a66eeabb2765cd769e09b69f0bd052/src/backend/utils/user-data-export.ts) and [upstream export tests](https://github.com/Termix-SSH/Termix/blob/fe781f1f18a66eeabb2765cd769e09b69f0bd052/src/backend/tests/hosts/import/host-export.test.ts) at revision `fe781f1f1`. Key mapping was also checked against the local sibling Termix source: host exports use inline `key`, and plaintext user exports provide `userData.sshCredentials` linked by `credentialId`; share exports provide `credentialAlias`. The tests in this project use synthetic input. A real deployment can include other plugin versions, export wrappers or linked records.

When supporting another version, add a sanitized fixture, a preview test, an apply-and-reopen test and a repeat-import test. Check error messages and persisted data for accidental secret retention. Never commit an actual export.
