//! Saved scripts require an explicit reviewed launch. A saved revision
//! belongs to one SSH endpoint. Inputs and previews never enter SQLite or sync.
use super::{Host, Store, db_error, valid_directory};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};
use uuid::Uuid;

#[derive(Clone, Serialize)]
pub struct Script {
    pub id: String,
    pub revision: String,
    pub name: String,
    pub command: String,
    pub directory: String,
    pub parameters: Vec<String>,
}

pub struct NewScript {
    pub name: String,
    pub command: String,
    pub directory: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptRun {
    pub id: String,
    pub revision: String,
    pub values: Vec<String>,
    pub preview: String,
}

/// A newly checked launch. The PTY adapter cannot take a command from JSON.
pub struct PreparedScript {
    host: Host,
    body: String,
}

impl PreparedScript {
    pub fn command_for(&self, host: &Host) -> Result<&str> {
        ensure!(
            self.host.id == host.id
                && self.host.address == host.address
                && self.host.port == host.port
                && self.host.username == host.username,
            "Script belongs to another destination"
        );
        Ok(&self.body)
    }
}

fn literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn single_line(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}

// Reserve a small namespace of POSIX variables. This is lexical discovery,
// not shell parsing. A value is assigned once, never substituted into source.
fn parameter_names(command: &str) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for tail in command.split('$').skip(1) {
        let word = tail.strip_prefix('{').unwrap_or(tail);
        if let Some(rest) = word.strip_prefix("RS_") {
            let name = rest
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or_default();
            ensure!(
                !name.is_empty() && name.len() <= 32,
                "Use a parameter name of 1–32 letters, digits or underscores after RS_"
            );
            if !names.iter().any(|n| n == name) {
                ensure!(names.len() < 4, "Use at most four script parameters");
                names.push(name.to_owned());
            }
        }
    }
    Ok(names)
}

impl Script {
    pub(super) fn checked(id: String, revision: String, input: NewScript) -> Result<Self> {
        let NewScript {
            name,
            command,
            directory,
        } = input;
        ensure!(
            single_line(&name, 100),
            "Enter a script name of up to 100 bytes"
        );
        ensure!(
            directory.is_empty() || valid_directory(&directory),
            "Invalid script directory"
        );
        let command = command.replace("\r\n", "\n");
        ensure!(
            !command.trim().is_empty()
                && command.len() <= 8192
                && !command
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\t' | '\n')),
            "Enter a script of up to 8192 bytes without control characters"
        );
        let parameters = parameter_names(&command)?;
        Ok(Self {
            id,
            revision,
            name: name.trim().to_owned(),
            command,
            directory,
            parameters,
        })
    }

    /// The exact source to be passed to /bin/sh -c, including the directory
    /// guard and literal assignments. Run values are positional in discovery order.
    pub fn preview(&self, values: &[String]) -> Result<String> {
        ensure!(
            values.len() == self.parameters.len(),
            "Fill in every script parameter"
        );
        let mut body = String::new();
        if !self.directory.is_empty() {
            let prefix = if self.directory.starts_with('/') || self.directory.starts_with("./") {
                ""
            } else {
                "./"
            };
            body.push_str(&format!(
                "CDPATH= cd -P {} || exit 1\n",
                literal(&format!("{prefix}{}", self.directory))
            ));
        }
        for (key, value) in self.parameters.iter().zip(values) {
            ensure!(
                single_line(value, 512),
                "Provide a single line of up to 512 bytes per parameter"
            );
            body.push_str(&format!("RS_{key}={}\n", literal(value)));
        }
        body.push_str(&self.command);
        Ok(body)
    }
}

pub(super) async fn init(pool: &SqlitePool) -> Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS host_scripts (
            id TEXT PRIMARY KEY, revision TEXT NOT NULL, host_id TEXT NOT NULL,
            address TEXT NOT NULL, port INTEGER NOT NULL, username TEXT NOT NULL,
            name TEXT NOT NULL, command TEXT NOT NULL, directory TEXT NOT NULL,
            UNIQUE(host_id,name COLLATE NOCASE)
        )",
    )
    .execute(pool)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "CREATE TRIGGER IF NOT EXISTS clear_changed_host_scripts
         AFTER UPDATE OF address,port,username ON hosts BEGIN
            DELETE FROM host_scripts WHERE host_id=NEW.id AND
            (address != NEW.address COLLATE BINARY OR port != NEW.port OR username != NEW.username);
         END",
    )
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(())
}

// Profile sync replaces the host table inside a transaction. Compare against
// the final destinations so a sync or a rename never detaches valid scripts.
pub(super) async fn reconcile(tx: &mut Transaction<'_, Sqlite>) -> Result<()> {
    sqlx::query(
        "DELETE FROM host_scripts WHERE NOT EXISTS (
            SELECT 1 FROM hosts WHERE hosts.id=host_scripts.host_id
            AND hosts.address=host_scripts.address COLLATE BINARY
            AND hosts.port=host_scripts.port AND hosts.username=host_scripts.username
        )",
    )
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

fn from_row(row: sqlx::sqlite::SqliteRow) -> Result<Script> {
    Script::checked(
        row.try_get("id").map_err(db_error)?,
        row.try_get("revision").map_err(db_error)?,
        NewScript {
            name: row.try_get("name").map_err(db_error)?,
            command: row.try_get("command").map_err(db_error)?,
            directory: row.try_get("directory").map_err(db_error)?,
        },
    )
}

impl Store {
    /// Count local-only scripts which would lose their destination. The sync
    /// preview needs the count, never the script names or commands.
    pub async fn script_removals(&self, merged: &rs_termix_sync::Snapshot) -> Result<i64> {
        let rows = sqlx::query_as::<_, (String, String, u16, String, i64)>(
            "SELECT host_id,address,port,username,COUNT(*) FROM host_scripts
             GROUP BY host_id,address,port,username",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        let profiles = merged.profiles();
        Ok(rows
            .into_iter()
            .filter_map(|(id, address, port, username, count)| {
                let kept = profiles
                    .binary_search_by(|p| p.id.cmp(&id))
                    .is_ok_and(|index| {
                        let profile = &profiles[index];
                        profile.address == address
                            && profile.port == port
                            && profile.username == username
                    });
                (!kept).then_some(count)
            })
            .sum())
    }

    async fn script_tx(&self, host: &Host, write: bool) -> Result<Transaction<'_, Sqlite>> {
        let mut tx = if write {
            self.pool.begin_with("BEGIN IMMEDIATE").await
        } else {
            self.pool.begin().await
        }
        .map_err(db_error)?;
        let current = sqlx::query_scalar::<_, i64>(
            "SELECT 1 FROM hosts WHERE id=? AND address=? COLLATE BINARY AND port=? AND username=?",
        )
        .bind(&host.id)
        .bind(&host.address)
        .bind(host.port)
        .bind(&host.username)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        ensure!(
            current.is_some(),
            "Saved profile changed or no longer exists"
        );
        Ok(tx)
    }

    pub async fn list_scripts(&self, host: &Host) -> Result<Vec<Script>> {
        let mut tx = self.script_tx(host, false).await?;
        let rows = sqlx::query(
            "SELECT * FROM host_scripts WHERE host_id=? AND address=? AND port=? AND username=?
             ORDER BY name COLLATE NOCASE, id",
        )
        .bind(&host.id)
        .bind(&host.address)
        .bind(host.port)
        .bind(&host.username)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        rows.into_iter().map(from_row).collect()
    }

    pub async fn save_script(
        &self,
        host: &Host,
        previous: Option<(&str, &str)>,
        input: NewScript,
    ) -> Result<Script> {
        let id = previous
            .map(|(id, _)| id.to_owned())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let script = Script::checked(id, Uuid::new_v4().to_string(), input)?;
        let mut tx = self.script_tx(host, true).await?;
        if let Some((id, revision)) = previous {
            let existing = sqlx::query("SELECT * FROM host_scripts WHERE host_id=? AND id=? AND revision=? AND address=? AND port=? AND username=?")
                .bind(&host.id).bind(id).bind(revision).bind(&host.address).bind(host.port).bind(&host.username).fetch_optional(&mut *tx).await.map_err(db_error)?;
            if let Some(row) = existing {
                let existing = from_row(row)?;
                if existing.name == script.name
                    && existing.command == script.command
                    && existing.directory == script.directory
                {
                    tx.commit().await.map_err(db_error)?;
                    return Ok(existing);
                }
            }
            let changed = sqlx::query(
                "UPDATE host_scripts SET name=?,command=?,directory=?,revision=?
                 WHERE host_id=? AND id=? AND revision=? AND address=? AND port=? AND username=?",
            )
            .bind(&script.name)
            .bind(&script.command)
            .bind(&script.directory)
            .bind(&script.revision)
            .bind(&host.id)
            .bind(id)
            .bind(revision)
            .bind(&host.address)
            .bind(host.port)
            .bind(&host.username)
            .execute(&mut *tx)
            .await
            .map_err(save_error)?;
            ensure!(
                changed.rows_affected() == 1,
                "Script changed or was removed. Reload Scripts."
            );
        } else {
            let count =
                sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM host_scripts WHERE host_id=?")
                    .bind(&host.id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db_error)?;
            ensure!(count < 64, "Script limit reached (64 per host)");
            sqlx::query(
                "INSERT INTO host_scripts (id,revision,host_id,address,port,username,name,command,directory)
                 VALUES (?,?,?,?,?,?,?,?,?)"
            ).bind(&script.id).bind(&script.revision).bind(&host.id).bind(&host.address).bind(host.port)
                .bind(&host.username).bind(&script.name).bind(&script.command).bind(&script.directory)
                .execute(&mut *tx).await.map_err(save_error)?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(script)
    }

    pub async fn remove_script(&self, host: &Host, id: &str, revision: &str) -> Result<()> {
        let mut tx = self.script_tx(host, true).await?;
        let changed = sqlx::query("DELETE FROM host_scripts WHERE host_id=? AND id=? AND revision=? AND address=? AND port=? AND username=?")
            .bind(&host.id).bind(id).bind(revision).bind(&host.address).bind(host.port).bind(&host.username)
            .execute(&mut *tx).await.map_err(db_error)?;
        ensure!(
            changed.rows_affected() == 1,
            "Script changed or was removed. Reload Scripts."
        );
        tx.commit().await.map_err(db_error)?;
        Ok(())
    }

    pub async fn preview_script(
        &self,
        host: &Host,
        id: &str,
        revision: &str,
        values: &[String],
    ) -> Result<String> {
        let mut tx = self.script_tx(host, false).await?;
        let row = sqlx::query(
            "SELECT * FROM host_scripts WHERE host_id=? AND id=? AND revision=? AND address=? AND port=? AND username=?"
        ).bind(&host.id).bind(id).bind(revision).bind(&host.address).bind(host.port).bind(&host.username)
            .fetch_optional(&mut *tx).await.map_err(db_error)?
            .ok_or_else(|| anyhow::anyhow!("Script changed or was removed. Reload Scripts."))?;
        tx.commit().await.map_err(db_error)?;
        from_row(row)?.preview(values)
    }

    pub async fn prepare_script(&self, host: &Host, run: &ScriptRun) -> Result<PreparedScript> {
        let body = self
            .preview_script(host, &run.id, &run.revision, &run.values)
            .await?;
        ensure!(
            body == run.preview,
            "Preview changed. Review the script again."
        );
        Ok(PreparedScript {
            host: host.clone(),
            body,
        })
    }
}

fn save_error(error: sqlx::Error) -> anyhow::Error {
    if error
        .as_database_error()
        .is_some_and(|e| e.is_unique_violation())
    {
        anyhow::anyhow!("Choose a unique script name for this host")
    } else {
        db_error(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NewHost;

    fn input(command: &str) -> NewScript {
        NewScript {
            name: "Status".into(),
            command: command.into(),
            directory: String::new(),
        }
    }
    fn target(name: &str, address: &str) -> NewHost {
        NewHost {
            name: name.into(),
            address: address.into(),
            username: "user".into(),
            port: 22,
            folder: String::new(),
            tags: vec![],
            pinned: false,
        }
    }

    #[test]
    fn parameter_inputs_are_ordered_literal_and_bounded() {
        let source = "printf '%s\\n' \"$RS_item\" \"${RS_2nd}\" \"$RS_item\"\r\n";
        let script = Script::checked("a".into(), "v".into(), input(source)).unwrap();
        assert_eq!(script.parameters, ["item", "2nd"]);
        assert_eq!(
            script.preview(&["a'b".into(), "☃".into()]).unwrap(),
            format!(
                "RS_item='a'\\''b'\nRS_2nd='☃'\n{}",
                source.replace("\r\n", "\n")
            )
        );
        for invalid in [
            vec![],
            vec!["only".into()],
            vec!["x".into(), " ".into()],
            vec!["x".into(), "a\nb".into()],
            vec!["x".into(), "a".repeat(513)],
            vec!["a".into(), "b".into(), "c".into()],
        ] {
            assert!(script.preview(&invalid).is_err());
        }
        for command in [
            " ",
            "\x1b[2J",
            "one\rtwo",
            "$RS_a $RS_b $RS_c $RS_d $RS_e",
            "$RS_",
            &"x".repeat(8193),
        ] {
            assert!(Script::checked("a".into(), "v".into(), input(command)).is_err());
        }
    }

    #[tokio::test]
    async fn changes_invalidate_reviews_and_scripts_sync() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("test.sqlite");
        let store = Store::open(&path).await.unwrap();
        let host = store
            .add_host(target("North", "north.invalid"))
            .await
            .unwrap();
        let other = store
            .add_host(target("South", "south.invalid"))
            .await
            .unwrap();
        let (before, _) = store.sync_state("repo").await.unwrap();
        let saved = store
            .save_script(&host, None, input("printf '%s' \"$RS_value\""))
            .await
            .unwrap();
        assert!(
            store
                .save_script(&host, None, input("false"))
                .await
                .is_err()
        );
        let (after, _) = store.sync_state("repo").await.unwrap();
        assert_ne!(before, after);
        assert_eq!(after.scripts().len(), 1);
        store
            .apply_sync("repo", &after, None, &after, b"synthetic")
            .await
            .unwrap();
        let store = Store::open(&path).await.unwrap();
        let script = store.list_scripts(&host).await.unwrap().remove(0);
        assert_eq!(script.revision, saved.revision);
        let values = vec!["one".into()];
        let run = ScriptRun {
            id: script.id.clone(),
            revision: script.revision.clone(),
            preview: script.preview(&values).unwrap(),
            values,
        };
        let approved = store.prepare_script(&host, &run).await.unwrap();
        assert_eq!(approved.command_for(&host).unwrap(), run.preview);
        assert!(approved.command_for(&other).is_err());
        assert!(store.prepare_script(&other, &run).await.is_err());
        let mut tampered = run.clone();
        tampered.values[0] = "two".into();
        assert!(store.prepare_script(&host, &tampered).await.is_err());
        let first = Some((run.id.as_str(), run.revision.as_str()));
        assert!(
            store
                .save_script(&other, first, input("true"))
                .await
                .is_err()
        );
        let updated = store
            .save_script(&host, first, input("true"))
            .await
            .unwrap();
        assert_ne!(updated.revision, run.revision);
        assert!(store.prepare_script(&host, &run).await.is_err());
        assert!(
            store
                .save_script(&host, first, input("false"))
                .await
                .is_err()
        );
        assert!(
            store
                .remove_script(&host, &run.id, &run.revision)
                .await
                .is_err()
        );
        store
            .remove_script(&host, &updated.id, &updated.revision)
            .await
            .unwrap();
        assert!(store.list_scripts(&host).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn no_retargeting_by_edit_deletion_or_sync() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("test.sqlite")).await.unwrap();
        let host = store.add_host(target("A", "a.invalid")).await.unwrap();
        store.save_script(&host, None, input("pwd")).await.unwrap();
        store
            .update_host(&host.id, target("Renamed", "a.invalid"))
            .await
            .unwrap();
        assert_eq!(store.list_scripts(&host).await.unwrap().len(), 1);
        let moved = store
            .update_host(&host.id, target("Renamed", "b.invalid"))
            .await
            .unwrap();
        assert!(store.list_scripts(&host).await.is_err());
        assert!(store.list_scripts(&moved).await.unwrap().is_empty());
        store.save_script(&moved, None, input("pwd")).await.unwrap();
        let (local, _) = store.sync_state("repo").await.unwrap();
        let mut profiles = local.profiles().to_vec();
        profiles[0].port = 2222;
        let changed = rs_termix_sync::Snapshot::new(profiles).unwrap();
        assert_eq!(store.script_removals(&local).await.unwrap(), 0);
        assert_eq!(store.script_removals(&changed).await.unwrap(), 1);
        store
            .apply_sync("repo", &local, None, &changed, b"new")
            .await
            .unwrap();
        let current = store.get_host(&host.id).await.unwrap().unwrap();
        assert!(store.list_scripts(&current).await.unwrap().is_empty());
        store
            .save_script(&current, None, input("pwd"))
            .await
            .unwrap();
        store.delete_host(&host.id).await.unwrap();
        let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM host_scripts")
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }
}
