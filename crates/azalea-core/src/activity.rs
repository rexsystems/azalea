//! Local activity log: connections, commands and file changes. Stored in the
//! profile database, never synced or exported.

use crate::models::{ActivityEntry, ActivityQuery, Host};
use crate::sessions::SharedSshSessionManager;
use crate::store::SharedDatabase;

/// Entries older than this are removed at startup.
pub const RETENTION_DAYS: i64 = 90;

const COMMAND_SOURCES: [&str; 7] = [
    "typed",
    "snippet",
    "ai",
    "voice",
    "broadcast",
    "palette",
    "startup",
];

pub fn entry(kind: &str, host: &Host, session_id: &str, detail: String) -> ActivityEntry {
    ActivityEntry {
        kind: kind.into(),
        host_id: Some(host.id.clone()),
        host_name: Some(host.name.clone()),
        session_id: Some(session_id.into()),
        detail,
        ..Default::default()
    }
}

/// Best effort: a full disk must never break a connection.
pub fn record(db: &SharedDatabase, entry: ActivityEntry) {
    if let Err(error) = db.lock().insert_activity(&entry) {
        eprintln!("Could not write the activity log: {error}");
    }
}

pub fn prune(db: &SharedDatabase) {
    let cutoff = chrono::Utc::now().timestamp() - RETENTION_DAYS * 24 * 3600;
    let _ = db.lock().prune_activity(cutoff);
}

/// Strips the line ending and control characters a terminal line can carry.
pub fn clean_command(raw: &str) -> Option<String> {
    let line: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control() || *c == '\t')
        .take(2000)
        .collect();
    let line = line.trim().to_string();
    (!line.is_empty()).then_some(line)
}

/// Records a file transfer or edit on an SSH session.
pub async fn record_file<T, E: std::fmt::Display>(
    db: &SharedDatabase,
    manager: &SharedSshSessionManager,
    session_id: &str,
    detail: String,
    result: &Result<T, E>,
) {
    let Some(host_id) = manager.lock().await.host_id_of(session_id) else {
        return;
    };
    let Some(host) = db.lock().get_host(&host_id).ok().flatten() else {
        return;
    };
    let mut entry = entry("file", &host, session_id, detail);
    entry.status = Some(match result {
        Ok(_) => "ok".to_string(),
        Err(err) => format!("failed: {err}"),
    });
    record(db, entry);
}

pub fn list_activity(
    db: crate::host::State<'_, SharedDatabase>,
    query: ActivityQuery,
) -> Result<Vec<ActivityEntry>, String> {
    db.lock().list_activity(&query).map_err(|e| e.to_string())
}

pub fn clear_activity(db: crate::host::State<'_, SharedDatabase>) -> Result<(), String> {
    db.lock().clear_activity().map_err(|e| e.to_string())
}

/// Records a command run in a terminal tab. Local terminals have no host.
pub async fn log_session_command(
    db: crate::host::State<'_, SharedDatabase>,
    manager: crate::host::State<'_, SharedSshSessionManager>,
    session_id: String,
    command: String,
    source: String,
) -> Result<(), String> {
    let Some(command) = clean_command(&command) else {
        return Ok(());
    };
    let source = if COMMAND_SOURCES.contains(&source.as_str()) {
        source
    } else {
        "typed".to_string()
    };
    let host = manager.lock().await.session_host(&session_id);
    let mut entry = match host {
        Some(host) => entry("command", &host, &session_id, command),
        None => ActivityEntry {
            kind: "command".into(),
            host_name: Some("Local terminal".into()),
            session_id: Some(session_id),
            detail: command,
            ..Default::default()
        },
    };
    entry.source = Some(source);
    record(&db, entry);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::clean_command;

    #[test]
    fn commands_are_trimmed_and_stripped_of_control_characters() {
        assert_eq!(clean_command("  ls -la\r\n").as_deref(), Some("ls -la"));
        assert_eq!(
            clean_command("echo \u{1b}[31mhi").as_deref(),
            Some("echo [31mhi")
        );
        assert_eq!(clean_command("   \n"), None);
    }
}
