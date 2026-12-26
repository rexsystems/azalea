//! "Minecraft": the games on this server. Who plays, how fast it runs, its
//! console, starting and stopping, and backups of the world.

mod view;

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::Entity;
use gpui_component::input::InputState;

use super::chart;
use super::logs::{Logs, View};
use super::now::lasting;
use super::*;
use crate::api::{
    GameAct, GameAnswer, GameDone, GameKeeper, GameLists, GameLook, GameSearch, GameServer,
    GameWire, LogLevel, LogLine, LogSource, WhatToPack, WorldBackup,
};
use crate::app::PendingPrompt;

/// Between two looks while somebody watches, and while the window is behind
/// others.
const EVERY: Duration = Duration::from_secs(3);
const EVERY_BEHIND: Duration = Duration::from_secs(12);
/// Looking for all games takes longer: that happens every so many looks.
const SEARCH: u32 = 5;
/// A game that isn't there after this long won't come.
const PATIENCE: Duration = Duration::from_secs(25);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Part {
    #[default]
    Console,
    Players,
    Backups,
}

#[derive(Default)]
pub(super) struct Minecraft {
    search: Option<GameSearch>,
    searching: bool,
    watching: bool,
    /// Root looks and acts, not the user.
    root: bool,
    /// Root was asked for to see one more: it is shown when it turns up.
    curious: bool,
    /// The folder of the game that is shown.
    chosen: Option<String>,
    games: HashMap<String, Game>,
    part: Part,
    pub(super) console: Logs,
    filtering: bool,
    input: Option<Entity<InputState>>,
    /// Commands typed before, and where the arrow keys are in them.
    typed: Vec<String>,
    at: usize,
}

/// What is known about one game, by its folder.
#[derive(Default)]
struct Game {
    wire: GameWire,
    look: GameLook,
    past: VecDeque<Past>,
    doing: Option<Doing>,
    lists: Option<GameLists>,
    backups: Option<Vec<WorldBackup>>,
    icon: Option<Arc<gpui::Image>>,
    /// Whether players get in from outside: asked once per start.
    reach: Option<Option<bool>>,
}

struct Past {
    tps: f32,
    players: f32,
    cpu: f32,
    memory: f32,
}

enum Doing {
    /// Told to start, then.
    Starting(Instant),
    Stopping,
    Restarting,
    /// How far, in percent, and what stops it.
    Packing(f32, Option<tokio::sync::oneshot::Sender<()>>),
    Restoring,
}

impl Doing {
    fn words(&self) -> String {
        match self {
            Doing::Starting(_) => "Starting…".into(),
            Doing::Stopping => "Saving the world and stopping…".into(),
            Doing::Restarting => "Restarting…".into(),
            Doing::Packing(..) => "Making a backup…".into(),
            Doing::Restoring => "Restoring the backup…".into(),
        }
    }
}

impl Minecraft {
    /// Whether there is anything for this tab.
    pub(super) fn is_here(&self) -> bool {
        let search = self.search.as_ref();
        search.is_some_and(|s| !s.servers.is_empty() || s.hidden.is_some())
    }

    fn server(&self, folder: &str) -> Option<&GameServer> {
        let all = &self.search.as_ref()?.servers;
        all.iter().find(|s| s.folder == folder)
    }

    /// The game on screen.
    fn current(&self) -> Option<&GameServer> {
        let chosen = self.chosen.as_ref().and_then(|f| self.server(f));
        chosen.or_else(|| self.search.as_ref()?.servers.first())
    }

    fn game(&mut self, folder: &str) -> &mut Game {
        self.games.entry(folder.to_string()).or_default()
    }
}

/// What a line of the user's own looks like among the game's.
fn own(text: String) -> LogLine {
    LogLine {
        time: None,
        level: LogLevel::Own,
        text,
    }
}

/// Writes only what is new: each time takes the whole file.
fn remember(key: &str, value: String) {
    if kv::get(key).as_ref() != Some(&value) {
        kv::set(key, value);
    }
}

/// `26 Dec, 01:20`
fn day(time: i64) -> String {
    use chrono::TimeZone;
    let at = chrono::Local.timestamp_opt(time, 0).single();
    at.map(|at| at.format("%-d %b, %H:%M").to_string())
        .unwrap_or_default()
}

fn names(all: &[String]) -> String {
    match all {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

impl AppState {
    /// Who does things for the panel: the user, or root on the same server.
    fn minecraft_sid(&self, sid: &str) -> String {
        let games = self.server_panel.servers.get(sid).map(|s| &s.minecraft);
        let host = self
            .server_host(sid)
            .filter(|_| games.is_some_and(|g| g.root));
        host.map_or(sid.to_string(), |host| api::files_session(&host, true))
    }

    /// Where something about a game is kept between starts of the app.
    fn minecraft_key(&self, sid: &str, what: &str, folder: &str) -> String {
        let host = self.server_host(sid).unwrap_or_default();
        format!("azalea-minecraft-{what}:{host}:{folder}")
    }

    /// Looks for games once, so that the tab shows up where there are any.
    pub(super) fn minecraft_look_for(&mut self, sid: &str, cx: &mut Context<Self>) {
        let games = &mut self.server(sid).minecraft;
        if games.search.is_none() && !std::mem::replace(&mut games.searching, true) {
            self.minecraft_search(sid, cx);
        }
    }

    fn minecraft_search(&mut self, sid: &str, cx: &mut Context<Self>) {
        let (core, whose, sid) = (bridge::core(cx), self.minecraft_sid(sid), sid.to_string());
        cx.spawn(async move |this, cx| {
            let found = bridge::run(async move { api::minecraft_find(&core, whose).await }).await;
            let _ = this.update(cx, |this, cx| this.minecraft_found(&sid, found, cx));
        })
        .detach();
    }

    fn minecraft_found(
        &mut self,
        sid: &str,
        found: Result<GameSearch, String>,
        cx: &mut Context<Self>,
    ) {
        // Not one that closed meanwhile.
        if !self.server_panel.servers.contains_key(sid) {
            return;
        }
        self.server(sid).minecraft.searching = false;
        let Ok(mut found) = found else {
            // Asked again with the next look. Without any it is no news.
            let search = &mut self.server(sid).minecraft.search;
            search.get_or_insert_default();
            return cx.notify();
        };
        for server in &mut found.servers {
            // How it ran last says how to start it again.
            let key = self.minecraft_key(sid, "ran", &server.folder);
            match (&server.running, &server.keeper) {
                (Some(_), Some(GameKeeper::Service(name))) => {
                    remember(&key, format!("service {name}"))
                }
                (Some(running), None) if !running.command.is_empty() => {
                    remember(&key, format!("command {}", running.command))
                }
                (None, None) => {
                    let ran = kv::get(&key).unwrap_or_default();
                    let service = ran.strip_prefix("service ").map(str::to_string);
                    server.keeper = service.map(GameKeeper::Service);
                }
                _ => {}
            }
        }
        let games = &mut self.server(sid).minecraft;
        let before = games.search.replace(found);
        let now = &games.search.as_ref().unwrap().servers;
        let known = |folder: &str| {
            let before = before.iter().flat_map(|b| &b.servers);
            before.clone().any(|s| s.folder == folder)
        };
        let new = now
            .iter()
            .find(|s| s.running.is_some() && !known(&s.folder));
        if let Some(new) = new.filter(|_| std::mem::take(&mut games.curious)) {
            games.chosen = Some(new.folder.clone());
        } else if games.chosen.is_none() {
            games.chosen = now.first().map(|s| s.folder.clone());
        }
        let same_run = |folder: &str| {
            let run = |search: Option<&GameSearch>| {
                let server = search?.servers.iter().find(|s| s.folder == folder)?;
                server.running.as_ref().map(|r| (r.pid, r.start))
            };
            run(before.as_ref()) == run(games.search.as_ref())
        };
        let mut failed = None;
        for (folder, game) in &mut games.games {
            if !same_run(folder) {
                game.look = GameLook::default();
                game.past.clear();
                game.reach = None;
            }
            let server = games.search.as_ref().unwrap().servers.iter();
            let server = server.clone().find(|s| s.folder == *folder);
            let runs = server.is_some_and(|s| s.running.is_some());
            if let (Some(Doing::Starting(at)), false) = (&game.doing, runs) {
                if at.elapsed() > PATIENCE {
                    game.doing = None;
                    failed = server.map(GameServer::name);
                }
            }
        }
        if let Some(name) = failed {
            games.part = Part::Console;
            self.tell(
                format!("{name} didn't start"),
                "It isn't running after half a minute. The last lines of its console may say why.",
                cx,
            );
        }
        cx.notify();
    }

    /// Keeps looking at the game while the tab is on screen.
    fn minecraft_watch(&mut self, sid: &str, cx: &mut Context<Self>) {
        let games = &mut self.server(sid).minecraft;
        if std::mem::replace(&mut games.watching, true) {
            return;
        }
        let (core, sid) = (bridge::core(cx), sid.to_string());
        cx.spawn(async move |this, cx| {
            for round in 0u32.. {
                let plan = this.update(cx, |this, _| {
                    let shown = this.server_shown(&sid, ServerTab::Minecraft);
                    let games = &mut this.server_panel.servers.get_mut(&sid)?.minecraft;
                    games.watching = shown;
                    if !shown {
                        return None;
                    }
                    let current = games
                        .current()
                        .map(|s| (s.folder.clone(), s.running.is_some()));
                    let anew = round % SEARCH == 0
                        || current.is_none_or(|(folder, runs)| {
                            let game = games.game(&folder);
                            game.doing.is_some() || (runs && game.look.usage.is_none())
                        });
                    Some((this.minecraft_sid(&sid), anew))
                });
                let Ok(Some((whose, anew))) = plan else { break };
                if anew {
                    let (c, w) = (core.clone(), whose.clone());
                    let find = async move { api::minecraft_find(&c, w).await };
                    let found = bridge::run(find).await;
                    let _ = this.update(cx, |this, cx| {
                        this.minecraft_found(&sid, found, cx);
                        this.minecraft_reload(&sid, cx);
                    });
                }
                let game = this.update(cx, |this, _| {
                    let games = &mut this.server_panel.servers.get_mut(&sid)?.minecraft;
                    let server = games.current()?.clone();
                    server.running.as_ref()?;
                    let game = games.game(&server.folder);
                    Some((server, game.wire.clone(), game.look.clone()))
                });
                if let Ok(Some((server, wire, before))) = game {
                    let (c, s) = (core.clone(), server.clone());
                    let look = async move { api::minecraft_look(&c, whose, s, wire, before).await };
                    let look = bridge::run(look).await;
                    let _ = this.update(cx, |this, cx| {
                        this.minecraft_looked(&sid, &server, look, cx)
                    });
                }
                let behind = this.update(cx, |this, _| !this.window_active);
                let pause = if behind.unwrap_or(true) {
                    EVERY_BEHIND
                } else {
                    EVERY
                };
                cx.background_executor().timer(pause).await;
            }
        })
        .detach();
    }

    fn minecraft_looked(
        &mut self,
        sid: &str,
        server: &GameServer,
        look: GameLook,
        cx: &mut Context<Self>,
    ) {
        let key = self.minecraft_key(sid, "save-off", &server.folder);
        let address = self.server_address(sid);
        let Some(all) = self.server_panel.servers.get_mut(sid) else {
            return;
        };
        let game = all.minecraft.game(&server.folder);
        let up = look.status.is_some();
        if let Some(usage) = &look.usage {
            let most = server.running.as_ref().and_then(|r| r.most_memory());
            game.past.push_back(Past {
                tps: look.pace.map_or(0., |p| p.tps),
                players: look.status.as_ref().map_or(0., |s| s.online as f32),
                cpu: usage.cpu.unwrap_or(0.),
                memory: usage.memory as f32 * 100. / most.unwrap_or(usage.memory).max(1) as f32,
            });
            while game.past.len() > chart::POINTS {
                game.past.pop_front();
            }
        }
        let icon = look.status.as_ref().and_then(|s| s.icon.as_ref());
        let before = game.look.status.as_ref().and_then(|s| s.icon.as_ref());
        if icon != before || (icon.is_some() && game.icon.is_none()) {
            let image = |png: &Vec<u8>| {
                Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png.clone()))
            };
            game.icon = icon.map(image);
        }
        game.look = look;
        self.minecraft_is_up(sid, server, cx);
        let game = self.server(sid).minecraft.game(&server.folder);
        if up && game.reach.is_none() {
            game.reach = Some(None);
            if let Some(address) = address {
                let (port, sid, folder) =
                    (server.settings.port, sid.to_string(), server.folder.clone());
                cx.spawn(async move |this, cx| {
                    let open = async move { api::server_port_open(address, port).await };
                    let open = bridge::run(open).await;
                    let _ = this.update(cx, |this, cx| {
                        this.server(&sid).minecraft.game(&folder).reach = Some(open);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        // Its first start makes the log.
        if self.server(sid).minecraft.console.has_ended() {
            self.logs_follow(sid, View::Game, cx);
        }
        // A backup was cut short, and the game still doesn't save by itself.
        let game = self.server(sid).minecraft.game(&server.folder);
        if up && game.doing.is_none() && kv::get(&key).is_some() {
            kv::remove(&key);
            let (core, whose, server) = (bridge::core(cx), self.minecraft_sid(sid), server.clone());
            let wire = self.server(sid).minecraft.game(&server.folder).wire.clone();
            bridge::spawn_detached(async move {
                if api::minecraft_let_it_save(&core, whose, server, wire)
                    .await
                    .is_err()
                {
                    kv::set(&key, "1");
                }
            });
        }
        cx.notify();
    }

    /// It was started, and answers now.
    fn minecraft_is_up(&mut self, sid: &str, server: &GameServer, cx: &mut Context<Self>) {
        let game = self.server(sid).minecraft.game(&server.folder);
        if game.look.status.is_some() && matches!(game.doing, Some(Doing::Starting(_))) {
            game.doing = None;
            self.set_status(format!("{} is up", server.name()), cx);
        }
    }

    /// Reads the lists or the backups again, whichever is on screen.
    fn minecraft_reload(&mut self, sid: &str, cx: &mut Context<Self>) {
        let games = &self.server(sid).minecraft;
        let part = games.part;
        let Some(folder) = games.current().map(|s| s.folder.clone()) else {
            return;
        };
        let (core, whose, sid) = (bridge::core(cx), self.minecraft_sid(sid), sid.to_string());
        let place = folder.clone();
        cx.spawn(async move |this, cx| {
            enum Read {
                Lists(GameLists),
                Backups(Vec<WorldBackup>),
            }
            let read = bridge::run(async move {
                match part {
                    Part::Console => None,
                    Part::Players => {
                        let lists = api::minecraft_lists(&core, whose, folder).await;
                        lists.ok().map(Read::Lists)
                    }
                    Part::Backups => {
                        let backups = api::minecraft_backups(&core, whose, folder).await;
                        backups.ok().map(Read::Backups)
                    }
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if !this.server_panel.servers.contains_key(&sid) {
                    return;
                }
                let game = this.server(&sid).minecraft.game(&place);
                match read {
                    Some(Read::Lists(lists)) => game.lists = Some(lists),
                    Some(Read::Backups(backups)) => game.backups = Some(backups),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---------- doing things ----------

    /// From here on root looks and acts.
    fn minecraft_as_root(
        &mut self,
        sid: &str,
        then: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let s = sid.to_string();
        self.server_as_root(
            sid,
            move |this, _, cx| {
                let games = &mut this.server(&s).minecraft;
                games.root = true;
                for game in games.games.values_mut() {
                    game.wire = GameWire::default();
                }
                then(this, cx);
            },
            cx,
        );
    }

    fn minecraft_ask(&mut self, sid: &str, act: GameAct, cx: &mut Context<Self>) {
        let games = &mut self.server(sid).minecraft;
        let Some(server) = games.current().cloned() else {
            return;
        };
        let look = &games.game(&server.folder).look;
        let players = look.players.clone();
        let players = players
            .or_else(|| look.status.as_ref().map(|s| s.sample.clone()))
            .unwrap_or_default();
        let (sid, folder) = (sid.to_string(), server.folder.clone());
        let go = move |this: &mut Self, cx: &mut Context<Self>| {
            this.minecraft_do(sid.clone(), folder.clone(), act, cx)
        };
        if server.running.is_none() && act != GameAct::TurnOnConsole {
            return go(self, cx);
        }
        let name = server.name();
        let out = match players.len() {
            0 => String::new(),
            1..=3 => format!(" {} will be disconnected.", names(&players)),
            n => format!(" {n} players will be disconnected."),
        };
        let confirm = match act {
            GameAct::Start => return go(self, cx),
            GameAct::Stop => Confirm::new(
                format!("Stop {name}?"),
                format!("It saves the world first.{out}"),
            )
            .confirm_label("Stop")
            .danger(),
            GameAct::Restart => Confirm::new(
                format!("Restart {name}?"),
                format!("It saves the world and is back in a moment.{out}"),
            )
            .confirm_label("Restart"),
            GameAct::TurnOnConsole => {
                let restart = if server.running.is_some() {
                    format!(" The game restarts for that.{out}")
                } else {
                    String::new()
                };
                Confirm::new(
                    "Turn on the remote console?",
                    format!("It is the game's own (RCON). With it you see everybody who plays and how fast the game runs. Azalea reaches it over SSH, so leave its port closed in your firewall.{restart}"),
                )
                .confirm_label("Turn it on")
            }
        };
        self.confirm(confirm, move |this, _, cx| go(this, cx), cx);
    }

    fn minecraft_do(&mut self, sid: String, folder: String, act: GameAct, cx: &mut Context<Self>) {
        let whose = self.minecraft_sid(&sid);
        let ran = kv::get(&self.minecraft_key(&sid, "ran", &folder)).unwrap_or_default();
        let before = ran.strip_prefix("command ").map(str::to_string);
        let games = &mut self.server(&sid).minecraft;
        let Some(server) = games.server(&folder).cloned() else {
            return;
        };
        let ran = server.running.is_some();
        games.game(&folder).doing = Some(match act {
            GameAct::Start => Doing::Starting(Instant::now()),
            GameAct::Stop => Doing::Stopping,
            GameAct::Restart | GameAct::TurnOnConsole => Doing::Restarting,
        });
        cx.notify();
        let (core, name, seen) = (bridge::core(cx), server.name(), server.clone());
        cx.spawn(async move |this, cx| {
            let (c, w) = (core.clone(), whose.clone());
            let work = async move { api::minecraft_act(&c, w, server, act, before).await };
            let done = bridge::run(work).await;
            let found = bridge::run(async move { api::minecraft_find(&core, whose).await }).await;
            let _ = this.update(cx, |this, cx| {
                let game = this.server(&sid).minecraft.game(&folder);
                game.doing = None;
                match done {
                    Ok(GameDone::Yes) => {
                        let starts = match act {
                            GameAct::Start | GameAct::Restart => true,
                            GameAct::Stop => false,
                            GameAct::TurnOnConsole => ran,
                        };
                        if starts {
                            game.doing = Some(Doing::Starting(Instant::now()));
                        } else if act == GameAct::Stop {
                            this.set_status(format!("{name} stopped"), cx);
                        }
                    }
                    Ok(GameDone::NeedsRoot) => {
                        let (s, folder) = (sid.clone(), folder.clone());
                        this.minecraft_as_root(
                            &sid,
                            move |this, cx| this.minecraft_do(s.clone(), folder.clone(), act, cx),
                            cx,
                        );
                    }
                    Err(why) => {
                        let title = match act {
                            GameAct::Stop => format!("{name} didn't stop"),
                            GameAct::TurnOnConsole => "The remote console is still off".into(),
                            _ => format!("{name} didn't start"),
                        };
                        this.tell(title, why, cx);
                    }
                }
                this.minecraft_found(&sid, found, cx);
                // The next look may have come first.
                this.minecraft_is_up(&sid, &seen, cx);
            });
        })
        .detach();
    }

    /// Runs a command in the console of the game on screen, which shows it
    /// and what it brought.
    fn minecraft_command(&mut self, sid: &str, command: String, cx: &mut Context<Self>) {
        let whose = self.minecraft_sid(sid);
        let games = &mut self.server(sid).minecraft;
        let Some(server) = games.current().cloned() else {
            return;
        };
        let command = command.trim().trim_start_matches('/').to_string();
        if command.is_empty() {
            return;
        }
        if command == "stop" {
            return self.minecraft_ask(sid, GameAct::Stop, cx);
        }
        let wire = games.game(&server.folder).wire.clone();
        games.console.take_in(vec![own(format!("› {command}"))]);
        cx.notify();
        let (core, sid) = (bridge::core(cx), sid.to_string());
        cx.spawn(async move |this, cx| {
            let run =
                async move { api::minecraft_command(&core, whose, server, wire, command).await };
            let answer = bridge::run(run).await;
            let _ = this.update(cx, |this, cx| {
                if !this.server_panel.servers.contains_key(&sid) {
                    return;
                }
                let text = match answer {
                    Ok(GameAnswer::Said(text)) => text,
                    // Its log says it.
                    Ok(GameAnswer::Typed) => String::new(),
                    Err(why) => why,
                };
                let games = &mut this.server(&sid).minecraft;
                let lines = text.lines().filter(|l| !l.trim().is_empty());
                games
                    .console
                    .take_in(lines.map(|l| own(format!("  {l}"))).collect());
                if games.part != Part::Console {
                    if let Some(first) = text.lines().next() {
                        this.set_status(first.to_string(), cx);
                    }
                }
                this.minecraft_reload(&sid, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for some words, and puts them after `command`.
    fn minecraft_prompt(
        &mut self,
        sid: &str,
        command: String,
        ask: PendingPrompt,
        cx: &mut Context<Self>,
    ) {
        let sid = sid.to_string();
        let ask = PendingPrompt {
            on_confirm: Box::new(move |text: String, this: &mut Self, _: &mut Window, cx| {
                this.minecraft_command(&sid, format!("{command} {}", text.trim()), cx)
            }),
            ..ask
        };
        self.prompt(ask, cx);
    }

    /// The same for a player's name.
    fn minecraft_prompt_player(
        &mut self,
        sid: &str,
        command: &'static str,
        title: &'static str,
        cx: &mut Context<Self>,
    ) {
        let sid = sid.to_string();
        let ask = PendingPrompt::new(title, move |name, this, _, cx| {
            let name = name.trim();
            if api::is_player(name) {
                this.minecraft_command(&sid, format!("{command} {name}"), cx);
            } else if !name.is_empty() {
                this.set_status("That isn't a player's name", cx);
            }
        });
        let ask = ask.placeholder("Name in the game").confirm_label("Add");
        self.prompt(ask, cx);
    }

    fn minecraft_back_up(&mut self, sid: String, what: WhatToPack, cx: &mut Context<Self>) {
        let whose = self.minecraft_sid(&sid);
        let games = &mut self.server(&sid).minecraft;
        let Some(server) = games.current().cloned() else {
            return;
        };
        let game = games.game(&server.folder);
        if game.doing.is_some() {
            return;
        }
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        game.doing = Some(Doing::Packing(0., Some(stop)));
        let wire = game.wire.clone();
        let key = self.minecraft_key(&sid, "save-off", &server.folder);
        if server.listens() {
            kv::set(&key, "1");
        }
        cx.notify();
        let (seen, mut far) = tokio::sync::mpsc::unbounded_channel::<f32>();
        let (s, folder) = (sid.clone(), server.folder.clone());
        cx.spawn(async move |this, cx| {
            while let Some(percent) = far.recv().await {
                let _ = this.update(cx, |this, cx| {
                    let game = this.server(&s).minecraft.game(&folder);
                    if let Some(Doing::Packing(done, _)) = &mut game.doing {
                        *done = percent;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        let (core, folder) = (bridge::core(cx), server.folder.clone());
        cx.spawn(async move |this, cx| {
            let work = async move {
                let progress = move |percent| {
                    let _ = seen.send(percent);
                };
                let stopped = async {
                    let _ = stopped.await;
                };
                api::minecraft_back_up(&core, whose, server, wire, what, progress, stopped).await
            };
            let done = bridge::run(work).await;
            let _ = this.update(cx, |this, cx| {
                // Its own saving may still be off: the next look sees to it.
                if done.is_ok() {
                    kv::remove(&key);
                }
                let game = this.server(&sid).minecraft.game(&folder);
                let given_up = matches!(game.doing, Some(Doing::Packing(_, None)));
                game.doing = None;
                match done {
                    _ if given_up => this.set_status("Backup cancelled", cx),
                    Ok(GameDone::Yes) => this.set_status("The backup is made", cx),
                    Ok(GameDone::NeedsRoot) => {
                        let s = sid.clone();
                        this.minecraft_as_root(
                            &sid,
                            move |this, cx| this.minecraft_back_up(s.clone(), what, cx),
                            cx,
                        );
                    }
                    Err(why) => this.tell("The backup wasn't made", why, cx),
                }
                this.minecraft_reload(&sid, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn minecraft_ask_restore(&mut self, sid: &str, backup: WorldBackup, cx: &mut Context<Self>) {
        let games = &self.server(sid).minecraft;
        let runs = games.current().is_some_and(|s| s.running.is_some());
        let what = if backup.name.starts_with("server-") {
            "The game's files"
        } else {
            "The world"
        };
        let stop = if runs {
            " The game stops meanwhile."
        } else {
            ""
        };
        let confirm = Confirm::new(
            format!("Restore the backup from {}?", day(backup.made)),
            format!("{what} from then takes the place of what is there now, which is kept in a folder beside the backups.{stop}"),
        );
        let sid = sid.to_string();
        self.confirm(
            confirm.confirm_label("Restore").danger(),
            move |this, _, cx| this.minecraft_restore(sid.clone(), backup.clone(), cx),
            cx,
        );
    }

    fn minecraft_restore(&mut self, sid: String, backup: WorldBackup, cx: &mut Context<Self>) {
        let whose = self.minecraft_sid(&sid);
        let games = &mut self.server(&sid).minecraft;
        let Some(server) = games.current().cloned() else {
            return;
        };
        let (folder, ran) = (server.folder.clone(), server.running.is_some());
        games.game(&folder).doing = Some(Doing::Restoring);
        cx.notify();
        let ran_with = kv::get(&self.minecraft_key(&sid, "ran", &folder)).unwrap_or_default();
        let before = ran_with.strip_prefix("command ").map(str::to_string);
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let b = backup.clone();
            let work = async move { api::minecraft_restore(&core, whose, server, before, b).await };
            let done = bridge::run(work).await;
            let _ = this.update(cx, |this, cx| {
                let game = this.server(&sid).minecraft.game(&folder);
                game.doing = None;
                match done {
                    Ok(GameDone::Yes) => {
                        if ran {
                            game.doing = Some(Doing::Starting(Instant::now()));
                        }
                        this.set_status(
                            format!("The backup from {} is restored", day(backup.made)),
                            cx,
                        );
                    }
                    Ok(GameDone::NeedsRoot) => {
                        let (s, backup) = (sid.clone(), backup.clone());
                        this.minecraft_as_root(
                            &sid,
                            move |this, cx| this.minecraft_restore(s.clone(), backup.clone(), cx),
                            cx,
                        );
                    }
                    Err(why) => this.tell("The backup wasn't restored", why, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn minecraft_ask_delete(&mut self, sid: &str, backup: WorldBackup, cx: &mut Context<Self>) {
        let sid = sid.to_string();
        self.confirm(
            Confirm::new(
                format!("Delete the backup from {}?", day(backup.made)),
                "It is gone for good then.",
            )
            .confirm_label("Delete")
            .danger(),
            move |this, _, cx| this.minecraft_delete(sid.clone(), backup.clone(), cx),
            cx,
        );
    }

    fn minecraft_delete(&mut self, sid: String, backup: WorldBackup, cx: &mut Context<Self>) {
        let (core, whose) = (bridge::core(cx), self.minecraft_sid(&sid));
        cx.spawn(async move |this, cx| {
            let b = backup.clone();
            let work = async move { api::minecraft_delete_backup(&core, whose, b).await };
            let done = bridge::run(work).await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(GameDone::Yes) => this.set_status("The backup is deleted", cx),
                    Ok(GameDone::NeedsRoot) => {
                        let (s, backup) = (sid.clone(), backup.clone());
                        this.minecraft_as_root(
                            &sid,
                            move |this, cx| this.minecraft_delete(s.clone(), backup.clone(), cx),
                            cx,
                        );
                    }
                    Err(why) => this.set_status(why, cx),
                }
                this.minecraft_reload(&sid, cx);
            });
        })
        .detach();
    }
}
