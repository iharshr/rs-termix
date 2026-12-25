-- Schema version 3: VPN options and certificates. Everything here belongs to
-- this device. No sync_clock triggers and no part in a sync snapshot.
CREATE TABLE local_vpn_options (
    profile_id TEXT PRIMARY KEY,
    reconnect INTEGER NOT NULL DEFAULT 1 CHECK(reconnect IN (0,1)),
    on_launch INTEGER NOT NULL DEFAULT 0 CHECK(on_launch IN (0,1)),
    approved TEXT NOT NULL DEFAULT '',        -- 'v1:' and SHA-256, for every network kind
    approved_spec TEXT NOT NULL DEFAULT '',   -- JSON, only to name what sync changed
    rejected INTEGER NOT NULL DEFAULT 0 CHECK(rejected IN (0,1)) -- the saved password was refused
);
CREATE UNIQUE INDEX one_vpn_on_launch ON local_vpn_options(on_launch) WHERE on_launch=1;

-- One sealed bundle per profile. The kinds are not secret: they tell the user
-- what is missing without unlocking anything.
CREATE TABLE local_vpn_material (
    profile_id TEXT PRIMARY KEY,
    kinds TEXT NOT NULL,
    ciphertext BLOB NOT NULL CHECK(length(ciphertext) BETWEEN 40 AND 200000)
);

-- References to OS keyring entries for key passphrases. A NULL profile_id marks
-- an entry whose keyring item still has to be deleted.
CREATE TABLE local_vpn_passphrases (
    marker TEXT PRIMARY KEY,
    profile_id TEXT UNIQUE,
    binding TEXT NOT NULL
);

CREATE TABLE local_desktop (
    id INTEGER PRIMARY KEY CHECK(id=1),
    on_close TEXT NOT NULL DEFAULT 'auto' CHECK(on_close IN ('auto','background','quit')),
    notify INTEGER NOT NULL DEFAULT 1 CHECK(notify IN (0,1))
);
INSERT INTO local_desktop(id) VALUES (1);
