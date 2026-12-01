//! Optional Discord Rich Presence, off by default.
//!
//! Privacy rule: the frontend only ever sends counts and on/off flags. No host
//! name, address, username or command reaches this module, so none can reach
//! Discord, whatever the setting.

use discord_rich_presence::{
    activity::{Activity, Assets, Button, Timestamps},
    DiscordIpc, DiscordIpcClient,
};
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::State;

/// Public ID of the "Azalea" app in the Discord Developer Portal.
/// A fork can point at its own app with AZALEA_DISCORD_CLIENT_ID at build time.
const CLIENT_ID: Option<&str> = match option_env!("AZALEA_DISCORD_CLIENT_ID") {
    Some(id) => Some(id),
    None => Some("1577291673862410311"),
};
const PROJECT_URL: &str = "https://github.com/rexsystems/azalea";
/// Discord applies at most one presence update every 15 seconds.
const RETRY_EVERY: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresenceMode {
    #[default]
    Off,
    /// "Azalea" and the time it has been open.
    Basic,
    /// Basic plus what kind of work is happening, as counts only.
    Activity,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PresenceActivity {
    pub ssh_sessions: u32,
    pub local_terminals: u32,
    pub browsing_files: bool,
    pub running_batch: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordStatus {
    pub configured: bool,
    pub connected: bool,
}

enum Message {
    Mode(PresenceMode),
    Activity(PresenceActivity),
}

pub struct DiscordPresence {
    sender: Mutex<Option<Sender<Message>>>,
    connected: Arc<AtomicBool>,
}

impl DiscordPresence {
    pub fn new(mode: PresenceMode) -> Self {
        let connected = Arc::new(AtomicBool::new(false));
        let sender = CLIENT_ID.filter(|id| !id.trim().is_empty()).map(|id| {
            let (sender, receiver) = mpsc::channel();
            let flag = connected.clone();
            let id = id.trim().to_string();
            thread::Builder::new()
                .name("discord-presence".into())
                .spawn(move || run(id, mode, receiver, flag))
                .map(|_| sender)
                .ok()
        });
        Self {
            sender: Mutex::new(sender.flatten()),
            connected,
        }
    }

    fn send(&self, message: Message) {
        if let Some(sender) = self.sender.lock().expect("discord sender").as_ref() {
            let _ = sender.send(message);
        }
    }

    pub fn set_mode(&self, mode: PresenceMode) {
        self.send(Message::Mode(mode));
    }

    pub fn status(&self) -> DiscordStatus {
        DiscordStatus {
            configured: self.sender.lock().expect("discord sender").is_some(),
            connected: self.connected.load(Ordering::Relaxed),
        }
    }
}

fn unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn plural(count: u32, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

/// The two text lines Discord shows under the app name, or none for Basic.
pub fn describe(mode: PresenceMode, activity: PresenceActivity) -> Option<(String, String)> {
    if mode != PresenceMode::Activity {
        return None;
    }
    let details = match (activity.ssh_sessions, activity.local_terminals) {
        (0, 0) => "Idle".to_string(),
        (0, local) => format!("In {}", plural(local, "local terminal", "local terminals")),
        (ssh, _) => format!("In {}", plural(ssh, "SSH session", "SSH sessions")),
    };
    let state = if activity.running_batch {
        "Running a command on several hosts"
    } else if activity.browsing_files {
        "Browsing files"
    } else if activity.ssh_sessions + activity.local_terminals > 0 {
        "Working in the terminal"
    } else {
        "Looking at saved hosts"
    };
    Some((details, state.to_string()))
}

fn publish(
    client: &mut DiscordIpcClient,
    mode: PresenceMode,
    activity: PresenceActivity,
    started: i64,
) -> bool {
    let lines = describe(mode, activity);
    let mut payload = Activity::new()
        .timestamps(Timestamps::new().start(started))
        .assets(
            Assets::new()
                .large_image("logo")
                .large_text("Azalea SSH client"),
        )
        .buttons(vec![Button::new("Get Azalea", PROJECT_URL)]);
    if let Some((details, state)) = lines.as_ref() {
        payload = payload.details(details.as_str()).state(state.as_str());
    }
    client.set_activity(payload).is_ok()
}

fn disconnect(client: &mut Option<DiscordIpcClient>, connected: &AtomicBool) {
    if let Some(mut active) = client.take() {
        let _ = active.clear_activity();
        let _ = active.close();
    }
    connected.store(false, Ordering::Relaxed);
}

fn run(
    client_id: String,
    mut mode: PresenceMode,
    receiver: mpsc::Receiver<Message>,
    connected: Arc<AtomicBool>,
) {
    let started = unix_millis();
    let mut activity = PresenceActivity::default();
    let mut client: Option<DiscordIpcClient> = None;
    let mut dirty = true;
    let mut last_attempt: Option<Instant> = None;

    loop {
        match receiver.recv_timeout(RETRY_EVERY) {
            Ok(Message::Mode(next)) => {
                dirty |= next != mode;
                mode = next;
            }
            Ok(Message::Activity(next)) => {
                dirty |= next != activity;
                activity = next;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                disconnect(&mut client, &connected);
                return;
            }
        }
        // Coalesce a burst of updates (opening several tabs) into one publish.
        while let Ok(message) = receiver.try_recv() {
            match message {
                Message::Mode(next) => {
                    dirty |= next != mode;
                    mode = next;
                }
                Message::Activity(next) => {
                    dirty |= next != activity;
                    activity = next;
                }
            }
        }

        if mode == PresenceMode::Off {
            disconnect(&mut client, &connected);
            continue;
        }

        if client.is_none() {
            let due = last_attempt.is_none_or(|at| at.elapsed() >= RETRY_EVERY);
            if !due {
                continue;
            }
            last_attempt = Some(Instant::now());
            let mut fresh = DiscordIpcClient::new(&client_id);
            if fresh.connect().is_err() {
                // Discord is not running; try again later.
                continue;
            }
            client = Some(fresh);
            connected.store(true, Ordering::Relaxed);
            dirty = true;
        }

        if dirty {
            let ok = client
                .as_mut()
                .is_some_and(|active| publish(active, mode, activity, started));
            if ok {
                dirty = false;
            } else {
                // Discord closed or the pipe broke: drop it and reconnect later.
                if let Some(mut broken) = client.take() {
                    let _ = broken.close();
                }
                connected.store(false, Ordering::Relaxed);
            }
        }
    }
}

#[tauri::command]
pub fn discord_presence_activity(presence: State<'_, DiscordPresence>, activity: PresenceActivity) {
    presence.send(Message::Activity(activity));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_mode_shares_no_activity_lines() {
        let busy = PresenceActivity {
            ssh_sessions: 4,
            local_terminals: 1,
            browsing_files: true,
            running_batch: true,
        };
        assert_eq!(describe(PresenceMode::Basic, busy), None);
        assert_eq!(describe(PresenceMode::Off, busy), None);
    }

    #[test]
    fn activity_mode_describes_counts_only() {
        let (details, state) = describe(
            PresenceMode::Activity,
            PresenceActivity {
                ssh_sessions: 1,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(details, "In 1 SSH session");
        assert_eq!(state, "Working in the terminal");

        let (details, state) = describe(
            PresenceMode::Activity,
            PresenceActivity {
                ssh_sessions: 3,
                browsing_files: true,
                running_batch: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(details, "In 3 SSH sessions");
        assert_eq!(state, "Running a command on several hosts");

        let (details, state) =
            describe(PresenceMode::Activity, PresenceActivity::default()).unwrap();
        assert_eq!(details, "Idle");
        assert_eq!(state, "Looking at saved hosts");
    }
}
