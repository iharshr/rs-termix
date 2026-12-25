-- Schema version 1. It adopts every database written before versions were
-- recorded, so each statement must leave existing tables and rows alone.
-- Released migrations are frozen: change the schema by adding a new file.
CREATE TABLE IF NOT EXISTS hosts (id TEXT PRIMARY KEY, name TEXT NOT NULL, address TEXT NOT NULL COLLATE NOCASE, port INTEGER NOT NULL CHECK(port BETWEEN 1 AND 65535), username TEXT NOT NULL, folder TEXT NOT NULL, tags TEXT NOT NULL, pinned INTEGER NOT NULL, UNIQUE(address,port,username));
CREATE TABLE IF NOT EXISTS sync_bases (repo TEXT PRIMARY KEY, ciphertext BLOB NOT NULL);

-- Do not cascade profile deletion. Sync temporarily removes all hosts, then
-- reconciles bookmarks against the final destinations in one transaction.
CREATE TABLE IF NOT EXISTS directory_bookmarks (
    host_id TEXT NOT NULL, address TEXT NOT NULL, port INTEGER NOT NULL,
    username TEXT NOT NULL, path TEXT NOT NULL, PRIMARY KEY(host_id,path)
);
CREATE TRIGGER IF NOT EXISTS clear_changed_directory_bookmarks
AFTER UPDATE OF address,port,username ON hosts BEGIN
    DELETE FROM directory_bookmarks WHERE host_id=NEW.id
        AND (address != NEW.address COLLATE BINARY OR port != NEW.port OR username != NEW.username);
END;

CREATE TABLE IF NOT EXISTS host_scripts (
    id TEXT PRIMARY KEY, revision TEXT NOT NULL, host_id TEXT NOT NULL,
    address TEXT NOT NULL, port INTEGER NOT NULL, username TEXT NOT NULL,
    name TEXT NOT NULL, command TEXT NOT NULL, directory TEXT NOT NULL,
    UNIQUE(host_id,name COLLATE NOCASE)
);
CREATE TRIGGER IF NOT EXISTS clear_changed_host_scripts
AFTER UPDATE OF address,port,username ON hosts BEGIN
    DELETE FROM host_scripts WHERE host_id=NEW.id AND
        (address != NEW.address COLLATE BINARY OR port != NEW.port OR username != NEW.username);
END;

CREATE TABLE IF NOT EXISTS network_profiles (id TEXT PRIMARY KEY, revision TEXT NOT NULL, name TEXT NOT NULL UNIQUE COLLATE NOCASE, spec TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS local_vpn_logins (
    profile_id TEXT UNIQUE, revision TEXT NOT NULL, marker TEXT PRIMARY KEY, binding TEXT NOT NULL,
    has_password INTEGER NOT NULL, pin_count INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS local_layouts (name TEXT PRIMARY KEY, layout TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS layout_state (
    id INTEGER PRIMARY KEY CHECK(id=1),
    synced INTEGER NOT NULL DEFAULT 0,
    restore INTEGER NOT NULL DEFAULT 0,
    last_workspace TEXT
);

-- Reconciled after the final insert for the same reason as bookmarks.
CREATE TABLE IF NOT EXISTS local_ssh_keys (
    host_id TEXT PRIMARY KEY, address TEXT NOT NULL, port INTEGER NOT NULL,
    username TEXT NOT NULL, ciphertext BLOB NOT NULL
);

-- Created on first use by earlier releases.
CREATE TABLE IF NOT EXISTS project_paths (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS sync_device (id INTEGER PRIMARY KEY CHECK(id=1), device TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS workspace_settings (id INTEGER PRIMARY KEY CHECK(id=1), value TEXT NOT NULL);
INSERT OR IGNORE INTO workspace_settings VALUES (1,'{"railPinned":false,"sidebarOpen":true,"splitStacked":false,"sidebarWidth":290}');

-- Any portable change advances the clock that wakes the sync worker.
CREATE TABLE IF NOT EXISTS sync_clock (id INTEGER PRIMARY KEY CHECK(id=1), tick INTEGER NOT NULL);
INSERT OR IGNORE INTO sync_clock VALUES (1,0);
CREATE TRIGGER IF NOT EXISTS sync_clock_hosts_INSERT AFTER INSERT ON hosts BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_hosts_UPDATE AFTER UPDATE ON hosts BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_hosts_DELETE AFTER DELETE ON hosts BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_directory_bookmarks_INSERT AFTER INSERT ON directory_bookmarks BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_directory_bookmarks_UPDATE AFTER UPDATE ON directory_bookmarks BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_directory_bookmarks_DELETE AFTER DELETE ON directory_bookmarks BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_host_scripts_INSERT AFTER INSERT ON host_scripts BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_host_scripts_UPDATE AFTER UPDATE ON host_scripts BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_host_scripts_DELETE AFTER DELETE ON host_scripts BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_network_profiles_INSERT AFTER INSERT ON network_profiles BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_network_profiles_UPDATE AFTER UPDATE ON network_profiles BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_network_profiles_DELETE AFTER DELETE ON network_profiles BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_local_layouts_INSERT AFTER INSERT ON local_layouts BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_local_layouts_UPDATE AFTER UPDATE ON local_layouts BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_local_layouts_DELETE AFTER DELETE ON local_layouts BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_workspace_settings_INSERT AFTER INSERT ON workspace_settings BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_workspace_settings_UPDATE AFTER UPDATE ON workspace_settings BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS sync_clock_workspace_settings_DELETE AFTER DELETE ON workspace_settings BEGIN UPDATE sync_clock SET tick=tick+1 WHERE id=1; END;
