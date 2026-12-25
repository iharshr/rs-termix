-- Schema version 2: the built-in SSH engine. Everything here belongs to this
-- device. No sync_clock triggers and no part in a sync snapshot.
CREATE TABLE local_host_keys (
    address TEXT NOT NULL COLLATE NOCASE,
    port INTEGER NOT NULL CHECK(port BETWEEN 1 AND 65535),
    algorithm TEXT NOT NULL,
    public_key TEXT NOT NULL,
    added_at INTEGER NOT NULL,
    PRIMARY KEY(address, port, algorithm)
);

-- Only hosts that differ from the defaults have a row. Kept across a new
-- destination, removed with the host.
CREATE TABLE local_ssh_hosts (
    host_id TEXT PRIMARY KEY,
    auth TEXT NOT NULL DEFAULT 'auto' CHECK(auth IN ('auto','key','password','agent')),
    engine TEXT NOT NULL DEFAULT 'builtin' CHECK(engine IN ('builtin','system'))
);

-- References to OS keyring entries, never the secrets. A NULL host_id marks an
-- entry whose keyring item still has to be deleted. No foreign key: sync
-- replaces all hosts, then reconciles in the same transaction.
CREATE TABLE local_ssh_secrets (
    marker TEXT PRIMARY KEY,
    host_id TEXT,
    address TEXT NOT NULL,
    port INTEGER NOT NULL,
    username TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('password','passphrase')),
    binding TEXT NOT NULL,
    UNIQUE(host_id, kind)
);
