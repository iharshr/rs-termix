-- Schema version 4: Files, Docker, stats and project choices of this device. No
-- sync_clock triggers and no part in a sync snapshot. No foreign keys: sync
-- replaces all hosts, then reconciles in the same transaction.
CREATE TABLE local_file_endpoints (          -- only hosts that do not use SFTP
    host_id TEXT PRIMARY KEY, address TEXT NOT NULL,
    protocol TEXT NOT NULL CHECK(protocol IN ('ftps','ftp')),
    port INTEGER NOT NULL CHECK(port BETWEEN 1 AND 65535),
    username TEXT NOT NULL DEFAULT '',       -- empty: the host's username
    plain_accepted INTEGER NOT NULL DEFAULT 0 CHECK(plain_accepted IN (0,1))
);
CREATE TABLE local_tls_pins (
    address TEXT NOT NULL COLLATE NOCASE, port INTEGER NOT NULL,
    sha256 TEXT NOT NULL, added_at INTEGER NOT NULL, PRIMARY KEY(address, port)
);
CREATE TABLE local_docker_engines (          -- host_id '' is this device
    host_id TEXT PRIMARY KEY, destination TEXT NOT NULL, engine TEXT NOT NULL
);
CREATE TABLE local_monitored_hosts (host_id TEXT PRIMARY KEY, destination TEXT NOT NULL);
CREATE TABLE local_project_trust (path TEXT PRIMARY KEY, trusted_at INTEGER NOT NULL);
CREATE TABLE local_compose_projects (        -- so that Down is not a dead end
    host_id TEXT NOT NULL, destination TEXT NOT NULL, endpoint TEXT NOT NULL,
    project TEXT NOT NULL, directory TEXT NOT NULL, files TEXT NOT NULL, -- JSON array of paths
    used_at INTEGER NOT NULL, PRIMARY KEY(host_id, endpoint, project)
);
