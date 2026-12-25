use std::path::PathBuf;
use std::sync::Arc;

use crate::host::AppHandle;
use rusqlite::{params, Connection};
use uuid::Uuid;

use crate::models::{
    ActivityEntry, ActivityQuery, ForwardKind, Host, HostGroup, HostOptions, KnownHostRecord,
    PortForward, Snippet, SshKeyRecord,
};

const MIGRATIONS: &str = "
CREATE TABLE IF NOT EXISTS host_groups (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS hosts (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    hostname TEXT NOT NULL,
    port INTEGER NOT NULL DEFAULT 22,
    username TEXT NOT NULL,
    auth_type TEXT NOT NULL,
    key_id TEXT,
    group_id TEXT REFERENCES host_groups(id) ON DELETE SET NULL,
    mac_address TEXT,
    os_id TEXT,
    last_connected_at INTEGER,
    sync_version INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS keys (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    public_key TEXT NOT NULL,
    key_type TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    sync_version INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS known_hosts (
    hostname TEXT NOT NULL,
    port INTEGER NOT NULL,
    key_type TEXT NOT NULL,
    public_key TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (hostname, port)
);

CREATE TABLE IF NOT EXISTS snippets (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    command TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS port_forwards (
    id TEXT PRIMARY KEY,
    host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    local_port INTEGER NOT NULL,
    remote_host TEXT NOT NULL,
    remote_port INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS host_facts (
    host_id TEXT NOT NULL,
    fact TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (host_id, fact)
);
";

fn read_options(raw: Option<String>) -> HostOptions {
    raw.and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

fn write_options(options: &HostOptions) -> Option<String> {
    if options.is_empty() {
        None
    } else {
        serde_json::to_string(options).ok()
    }
}

/// Local activity history. Never part of backups or sync.
const ACTIVITY_LOG_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS activity_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at INTEGER NOT NULL,
    kind TEXT NOT NULL,
    host_id TEXT,
    host_name TEXT,
    session_id TEXT,
    source TEXT,
    detail TEXT NOT NULL,
    status TEXT,
    duration_secs INTEGER
);
CREATE INDEX IF NOT EXISTS activity_log_at ON activity_log(at DESC);
CREATE INDEX IF NOT EXISTS activity_log_host ON activity_log(host_id, at DESC);
";

pub struct Database {
    conn: Connection,
}

impl Database {
    pub fn open_path(db_path: PathBuf) -> anyhow::Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let conn = Connection::open(db_path)?;
        conn.execute_batch(MIGRATIONS)?;
        let db = Self { conn };
        db.run_migrations()?;
        Ok(db)
    }

    /// Replace the open connection with another account database.
    pub fn reopen(&mut self, db_path: PathBuf) -> anyhow::Result<()> {
        let next = Self::open_path(db_path)?;
        self.conn = next.conn;
        Ok(())
    }

    fn run_migrations(&self) -> anyhow::Result<()> {
        if !Self::column_exists(&self.conn, "hosts", "group_id") {
            self.conn
                .execute("ALTER TABLE hosts ADD COLUMN group_id TEXT", [])?;
        }

        if !Self::column_exists(&self.conn, "hosts", "mac_address") {
            self.conn
                .execute("ALTER TABLE hosts ADD COLUMN mac_address TEXT", [])?;
        }

        if !Self::column_exists(&self.conn, "hosts", "os_id") {
            self.conn
                .execute("ALTER TABLE hosts ADD COLUMN os_id TEXT", [])?;
        }

        if !Self::column_exists(&self.conn, "port_forwards", "kind") {
            self.conn.execute(
                "ALTER TABLE port_forwards ADD COLUMN kind TEXT NOT NULL DEFAULT 'local'",
                [],
            )?;
        }

        if !Self::column_exists(&self.conn, "hosts", "options") {
            self.conn
                .execute("ALTER TABLE hosts ADD COLUMN options TEXT", [])?;
        }

        self.conn.execute_batch(ACTIVITY_LOG_SCHEMA)?;

        if !Self::column_exists(&self.conn, "hosts", "last_connected_at") {
            self.conn
                .execute("ALTER TABLE hosts ADD COLUMN last_connected_at INTEGER", [])?;
        }

        if Self::column_exists(&self.conn, "hosts", "group_name") {
            let mut stmt = self
                .conn
                .prepare("SELECT DISTINCT group_name FROM hosts WHERE group_name IS NOT NULL AND group_name != ''")?;
            let legacy_names: Vec<String> = stmt
                .query_map([], |row| row.get(0))?
                .filter_map(|r| r.ok())
                .collect();

            let now = chrono::Utc::now().timestamp();
            for name in legacy_names {
                let id = Uuid::new_v4().to_string();
                let _ = self.conn.execute(
                    "INSERT OR IGNORE INTO host_groups (id, name, created_at) VALUES (?1, ?2, ?3)",
                    params![id, name, now],
                );

                self.conn.execute(
                    "UPDATE hosts SET group_id = (SELECT id FROM host_groups WHERE name = ?1 LIMIT 1) WHERE group_name = ?1",
                    params![name],
                )?;
            }

            self.conn
                .execute_batch("ALTER TABLE hosts DROP COLUMN group_name;")
                .ok();
        }

        Ok(())
    }

    fn column_exists(conn: &Connection, table: &str, column: &str) -> bool {
        conn.prepare(&format!("PRAGMA table_info({table})"))
            .ok()
            .and_then(|mut stmt| {
                stmt.query_map([], |row| row.get::<_, String>(1))
                    .ok()
                    .map(|rows| rows.filter_map(|r| r.ok()).any(|name| name == column))
            })
            .unwrap_or(false)
    }

    pub fn list_groups(&self) -> anyhow::Result<Vec<HostGroup>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, created_at FROM host_groups ORDER BY name ASC")?;

        let rows = stmt.query_map([], |row| {
            Ok(HostGroup {
                id: row.get(0)?,
                name: row.get(1)?,
                created_at: row.get(2)?,
            })
        })?;

        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn create_group(&self, name: &str) -> anyhow::Result<HostGroup> {
        let group = HostGroup {
            id: Uuid::new_v4().to_string(),
            name: name.to_string(),
            created_at: chrono::Utc::now().timestamp(),
        };

        self.insert_group(&group)?;
        Ok(group)
    }

    pub fn insert_group(&self, group: &HostGroup) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO host_groups (id, name, created_at) VALUES (?1, ?2, ?3)",
            params![group.id, group.name, group.created_at],
        )?;
        Ok(())
    }

    pub fn update_group(&self, id: &str, name: &str) -> anyhow::Result<HostGroup> {
        self.conn.execute(
            "UPDATE host_groups SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;

        self.conn
            .query_row(
                "SELECT id, name, created_at FROM host_groups WHERE id = ?1",
                params![id],
                |row| {
                    Ok(HostGroup {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        created_at: row.get(2)?,
                    })
                },
            )
            .map_err(Into::into)
    }

    pub fn delete_group(&self, id: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE hosts SET group_id = NULL WHERE group_id = ?1",
            params![id],
        )?;
        self.conn
            .execute("DELETE FROM host_groups WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn move_host_to_group(&self, host_id: &str, group_id: Option<&str>) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE hosts SET group_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![host_id, group_id, chrono::Utc::now().timestamp()],
        )?;
        Ok(())
    }

    pub fn list_hosts(&self) -> anyhow::Result<Vec<Host>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, hostname, port, username, auth_type, key_id, group_id, mac_address, os_id,
                    last_connected_at, created_at, updated_at, options
             FROM hosts ORDER BY name ASC",
        )?;

        let rows = stmt.query_map([], |row| {
            Ok(Host {
                id: row.get(0)?,
                name: row.get(1)?,
                hostname: row.get(2)?,
                port: row.get(3)?,
                username: row.get(4)?,
                auth_type: row.get(5)?,
                key_id: row.get(6)?,
                group_id: row.get(7)?,
                mac_address: row.get(8)?,
                os_id: row.get(9)?,
                last_connected_at: row.get(10)?,
                created_at: row.get(11)?,
                updated_at: row.get(12)?,
                options: read_options(row.get(13)?),
            })
        })?;

        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn get_host(&self, id: &str) -> anyhow::Result<Option<Host>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, hostname, port, username, auth_type, key_id, group_id, mac_address, os_id,
                    last_connected_at, created_at, updated_at, options
             FROM hosts WHERE id = ?1",
        )?;

        let mut rows = stmt.query(params![id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(Host {
                id: row.get(0)?,
                name: row.get(1)?,
                hostname: row.get(2)?,
                port: row.get(3)?,
                username: row.get(4)?,
                auth_type: row.get(5)?,
                key_id: row.get(6)?,
                group_id: row.get(7)?,
                mac_address: row.get(8)?,
                os_id: row.get(9)?,
                last_connected_at: row.get(10)?,
                created_at: row.get(11)?,
                updated_at: row.get(12)?,
                options: read_options(row.get(13)?),
            }))
        } else {
            Ok(None)
        }
    }

    pub fn insert_host(&self, host: &Host) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO hosts (id, name, hostname, port, username, auth_type, key_id, group_id, mac_address, os_id,
             last_connected_at, created_at, updated_at, options)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                host.id,
                host.name,
                host.hostname,
                host.port,
                host.username,
                host.auth_type,
                host.key_id,
                host.group_id,
                host.mac_address,
                host.os_id,
                host.last_connected_at,
                host.created_at,
                host.updated_at,
                write_options(&host.options),
            ],
        )?;
        Ok(())
    }

    pub fn update_host(&self, host: &Host) -> anyhow::Result<()> {
        // At another address there may be another machine: what was learned
        // about the old one doesn't hold.
        self.conn.execute(
            "DELETE FROM host_facts WHERE host_id = ?1 AND EXISTS (
                SELECT 1 FROM hosts WHERE id = ?1 AND (hostname, port) IS NOT (?2, ?3))",
            params![host.id, host.hostname, host.port],
        )?;
        self.conn.execute(
            "UPDATE hosts SET name = ?2, hostname = ?3, port = ?4, username = ?5, auth_type = ?6,
             key_id = ?7, group_id = ?8, mac_address = ?9, os_id = ?10, last_connected_at = ?11,
             updated_at = ?12, options = ?13 WHERE id = ?1",
            params![
                host.id,
                host.name,
                host.hostname,
                host.port,
                host.username,
                host.auth_type,
                host.key_id,
                host.group_id,
                host.mac_address,
                host.os_id,
                host.last_connected_at,
                host.updated_at,
                write_options(&host.options),
            ],
        )?;
        Ok(())
    }

    pub fn set_host_os_id(&self, host_id: &str, os_id: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE hosts SET os_id = ?2 WHERE id = ?1",
            params![host_id, os_id],
        )?;
        Ok(())
    }

    pub fn touch_host_connected(&self, host_id: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE hosts SET last_connected_at = ?2 WHERE id = ?1",
            params![host_id, chrono::Utc::now().timestamp()],
        )?;
        Ok(())
    }

    /// Something this computer learned about a host by itself (which agent
    /// key gets in, for example). Never synced or backed up.
    pub fn host_fact(&self, host_id: &str, fact: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT value FROM host_facts WHERE host_id = ?1 AND fact = ?2",
                params![host_id, fact],
                |row| row.get(0),
            )
            .ok()
    }

    pub fn set_host_fact(&self, host_id: &str, fact: &str, value: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO host_facts (host_id, fact, value) VALUES (?1, ?2, ?3)
             ON CONFLICT(host_id, fact) DO UPDATE SET value = excluded.value",
            params![host_id, fact, value],
        )?;
        Ok(())
    }

    pub fn delete_host(&self, id: &str) -> anyhow::Result<()> {
        self.conn
            .execute("DELETE FROM host_facts WHERE host_id = ?1", params![id])?;
        self.conn
            .execute("DELETE FROM hosts WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn list_keys(&self) -> anyhow::Result<Vec<SshKeyRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, public_key, key_type, fingerprint, created_at FROM keys ORDER BY name ASC",
        )?;

        let rows = stmt.query_map([], |row| {
            Ok(SshKeyRecord {
                id: row.get(0)?,
                name: row.get(1)?,
                public_key: row.get(2)?,
                key_type: row.get(3)?,
                fingerprint: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;

        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn get_key(&self, id: &str) -> anyhow::Result<Option<SshKeyRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, public_key, key_type, fingerprint, created_at FROM keys WHERE id = ?1",
        )?;

        let mut rows = stmt.query_map(params![id], |row| {
            Ok(SshKeyRecord {
                id: row.get(0)?,
                name: row.get(1)?,
                public_key: row.get(2)?,
                key_type: row.get(3)?,
                fingerprint: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;

        rows.next().transpose().map_err(Into::into)
    }

    pub fn insert_key(&self, key: &SshKeyRecord) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO keys (id, name, public_key, key_type, fingerprint, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                key.id,
                key.name,
                key.public_key,
                key.key_type,
                key.fingerprint,
                key.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn delete_key(&self, id: &str) -> anyhow::Result<()> {
        // Drop host links first so reconnect prompts for a key instead of
        // loading a ghost UUID after Keychain delete + re-import.
        self.conn.execute(
            "UPDATE hosts SET key_id = NULL, auth_type = CASE
                WHEN auth_type = 'key' THEN 'none'
                ELSE auth_type
             END, updated_at = ?1
             WHERE key_id = ?2",
            params![chrono::Utc::now().timestamp(), id],
        )?;
        self.conn
            .execute("DELETE FROM keys WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn find_key_by_fingerprint(
        &self,
        fingerprint: &str,
    ) -> anyhow::Result<Option<SshKeyRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, public_key, key_type, fingerprint, created_at
             FROM keys WHERE fingerprint = ?1 LIMIT 1",
        )?;
        let mut rows = stmt.query_map(params![fingerprint], |row| {
            Ok(SshKeyRecord {
                id: row.get(0)?,
                name: row.get(1)?,
                public_key: row.get(2)?,
                key_type: row.get(3)?,
                fingerprint: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;
        rows.next().transpose().map_err(Into::into)
    }

    pub fn clear_all_hosts(&self) -> anyhow::Result<()> {
        self.conn.execute("DELETE FROM hosts", [])?;
        Ok(())
    }

    pub fn clear_all_keys(&self) -> anyhow::Result<()> {
        self.conn.execute("DELETE FROM keys", [])?;
        Ok(())
    }

    pub fn clear_all_groups(&self) -> anyhow::Result<()> {
        self.conn.execute("DELETE FROM host_groups", [])?;
        Ok(())
    }

    pub fn get_known_host(
        &self,
        hostname: &str,
        port: i64,
    ) -> anyhow::Result<Option<KnownHostRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT hostname, port, key_type, public_key, fingerprint, created_at
             FROM known_hosts WHERE hostname = ?1 AND port = ?2",
        )?;
        let mut rows = stmt.query(params![hostname, port])?;
        if let Some(row) = rows.next()? {
            Ok(Some(KnownHostRecord {
                hostname: row.get(0)?,
                port: row.get(1)?,
                key_type: row.get(2)?,
                public_key: row.get(3)?,
                fingerprint: row.get(4)?,
                created_at: row.get(5)?,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn list_known_hosts(&self) -> anyhow::Result<Vec<KnownHostRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT hostname, port, key_type, public_key, fingerprint, created_at
             FROM known_hosts ORDER BY hostname ASC, port ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(KnownHostRecord {
                hostname: row.get(0)?,
                port: row.get(1)?,
                key_type: row.get(2)?,
                public_key: row.get(3)?,
                fingerprint: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Forgets a server's key, so the next connection asks again.
    pub fn delete_known_host(&self, hostname: &str, port: i64) -> anyhow::Result<bool> {
        let changed = self.conn.execute(
            "DELETE FROM known_hosts WHERE hostname = ?1 AND port = ?2",
            params![hostname, port],
        )?;
        Ok(changed > 0)
    }

    pub fn upsert_known_host(&self, record: &KnownHostRecord) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO known_hosts (hostname, port, key_type, public_key, fingerprint, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(hostname, port) DO UPDATE SET
               key_type = excluded.key_type,
               public_key = excluded.public_key,
               fingerprint = excluded.fingerprint,
               created_at = excluded.created_at",
            params![
                record.hostname,
                record.port,
                record.key_type,
                record.public_key,
                record.fingerprint,
                record.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_snippets(&self) -> anyhow::Result<Vec<Snippet>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, command, created_at FROM snippets ORDER BY name ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok(Snippet {
                id: row.get(0)?,
                name: row.get(1)?,
                command: row.get(2)?,
                created_at: row.get(3)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn insert_snippet(&self, snippet: &Snippet) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO snippets (id, name, command, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![
                snippet.id,
                snippet.name,
                snippet.command,
                snippet.created_at
            ],
        )?;
        Ok(())
    }

    pub fn update_snippet(&self, id: &str, name: &str, command: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE snippets SET name = ?2, command = ?3 WHERE id = ?1",
            params![id, name, command],
        )?;
        Ok(())
    }

    pub fn delete_snippet(&self, id: &str) -> anyhow::Result<()> {
        self.conn
            .execute("DELETE FROM snippets WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn list_port_forwards(&self, host_id: Option<&str>) -> anyhow::Result<Vec<PortForward>> {
        let (sql, use_filter) = match host_id {
            Some(_) => (
                "SELECT id, host_id, label, local_port, remote_host, remote_port, created_at, kind
                 FROM port_forwards WHERE host_id = ?1 ORDER BY created_at ASC",
                true,
            ),
            None => (
                "SELECT id, host_id, label, local_port, remote_host, remote_port, created_at, kind
                 FROM port_forwards ORDER BY created_at ASC",
                false,
            ),
        };

        let mut stmt = self.conn.prepare(sql)?;
        let map_row = |row: &rusqlite::Row<'_>| {
            Ok(PortForward {
                id: row.get(0)?,
                host_id: row.get(1)?,
                label: row.get(2)?,
                local_port: row.get(3)?,
                remote_host: row.get(4)?,
                remote_port: row.get(5)?,
                created_at: row.get(6)?,
                kind: row
                    .get::<_, Option<String>>(7)?
                    .unwrap_or_else(|| ForwardKind::Local.as_str().to_string()),
            })
        };

        let rows = if use_filter {
            stmt.query_map(params![host_id.unwrap()], map_row)?
                .collect::<Result<Vec<_>, _>>()?
        } else {
            stmt.query_map([], map_row)?
                .collect::<Result<Vec<_>, _>>()?
        };
        Ok(rows)
    }

    pub fn insert_port_forward(&self, fwd: &PortForward) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO port_forwards (id, host_id, label, local_port, remote_host, remote_port, created_at, kind)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                fwd.id,
                fwd.host_id,
                fwd.label,
                fwd.local_port,
                fwd.remote_host,
                fwd.remote_port,
                fwd.created_at,
                fwd.kind,
            ],
        )?;
        Ok(())
    }

    pub fn delete_port_forward(&self, id: &str) -> anyhow::Result<()> {
        self.conn
            .execute("DELETE FROM port_forwards WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn insert_activity(&self, entry: &ActivityEntry) -> anyhow::Result<()> {
        let at = if entry.at > 0 {
            entry.at
        } else {
            chrono::Utc::now().timestamp()
        };
        self.conn.execute(
            "INSERT INTO activity_log (at, kind, host_id, host_name, session_id, source, detail, status, duration_secs)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                at,
                entry.kind,
                entry.host_id,
                entry.host_name,
                entry.session_id,
                entry.source,
                entry.detail.chars().take(4000).collect::<String>(),
                entry.status,
                entry.duration_secs,
            ],
        )?;
        Ok(())
    }

    pub fn list_activity(&self, query: &ActivityQuery) -> anyhow::Result<Vec<ActivityEntry>> {
        let mut sql = String::from(
            "SELECT id, at, kind, host_id, host_name, session_id, source, detail, status, duration_secs
             FROM activity_log WHERE 1 = 1",
        );
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        if !query.kinds.is_empty() {
            let marks = vec!["?"; query.kinds.len()].join(", ");
            sql.push_str(&format!(" AND kind IN ({marks})"));
            values.extend(query.kinds.iter().cloned().map(Into::into));
        }
        if let Some(host_id) = query.host_id.as_ref().filter(|h| !h.is_empty()) {
            sql.push_str(" AND host_id = ?");
            values.push(host_id.clone().into());
        }
        if let Some(search) = query
            .search
            .as_ref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            let escaped = search
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            sql.push_str(" AND (detail LIKE ? ESCAPE '\\' OR host_name LIKE ? ESCAPE '\\')");
            let pattern = format!("%{escaped}%");
            values.push(pattern.clone().into());
            values.push(pattern.into());
        }
        if let Some(before) = query.before_id {
            sql.push_str(" AND id < ?");
            values.push(before.into());
        }
        sql.push_str(" ORDER BY id DESC LIMIT ?");
        values.push(query.limit.unwrap_or(200).clamp(1, 1000).into());

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), |row| {
            Ok(ActivityEntry {
                id: row.get(0)?,
                at: row.get(1)?,
                kind: row.get(2)?,
                host_id: row.get(3)?,
                host_name: row.get(4)?,
                session_id: row.get(5)?,
                source: row.get(6)?,
                detail: row.get(7)?,
                status: row.get(8)?,
                duration_secs: row.get(9)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn clear_activity(&self) -> anyhow::Result<()> {
        self.conn.execute("DELETE FROM activity_log", [])?;
        Ok(())
    }

    pub fn prune_activity(&self, older_than: i64) -> anyhow::Result<()> {
        self.conn.execute(
            "DELETE FROM activity_log WHERE at < ?1",
            params![older_than],
        )?;
        Ok(())
    }

    pub fn get_sync_meta(&self, key: &str) -> anyhow::Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT value FROM sync_meta WHERE key = ?1")?;
        let mut rows = stmt.query(params![key])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    pub fn set_sync_meta(&self, key: &str, value: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO sync_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn delete_sync_meta(&self, key: &str) -> anyhow::Result<()> {
        self.conn
            .execute("DELETE FROM sync_meta WHERE key = ?1", params![key])?;
        Ok(())
    }
}

pub type SharedDatabase = Arc<parking_lot::Mutex<Database>>;

pub fn init_database(app: &AppHandle, account_id: &str) -> anyhow::Result<SharedDatabase> {
    let path = crate::store::accounts::account_db_path(app, account_id)?;
    Ok(Arc::new(parking_lot::Mutex::new(Database::open_path(
        path,
    )?)))
}
