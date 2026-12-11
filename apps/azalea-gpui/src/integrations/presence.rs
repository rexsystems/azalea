//! Discord Rich Presence (lib/desktopPrefs.ts `sendPresenceActivity`).
//! Counts and flags only. Host details never go to Discord.

use std::cell::Cell;

use azalea_core::discord::{discord_presence_activity, DiscordPresence, PresenceActivity};
use gpui::App;

thread_local! {
    // The web sends from a React effect, so it only fires when a value changes.
    static LAST: Cell<Option<(usize, usize, bool, bool)>> = const { Cell::new(None) };
}

pub fn send(ssh: usize, local: usize, files: bool, batch: bool, cx: &App) {
    let next = (ssh, local, files, batch);
    if LAST.with(|last| last.replace(Some(next))) == Some(next) {
        return;
    }
    let app = crate::bridge::core(cx);
    discord_presence_activity(
        app.state::<DiscordPresence>(),
        PresenceActivity {
            ssh_sessions: ssh as u32,
            local_terminals: local as u32,
            browsing_files: files,
            running_batch: batch,
        },
    );
}
