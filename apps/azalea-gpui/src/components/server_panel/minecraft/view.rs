//! What the "Minecraft" tab looks like.

use gpui::{img, ClipboardItem, KeyDownEvent};
use gpui_component::input::InputEvent;

use super::*;
use crate::components::context_menu::{item, MenuSection};
use crate::pages::files::format_size;
use crate::theme::Tokens;
use crate::ui::controls::{button, tick_box};
use crate::ui::field::{set_value, text_field, value};
use crate::ui::select::{opt, select};
use crate::ui::style::r;

const TERMS: &str = "https://aka.ms/MinecraftEULA";

/// The games to pick from with what to call them: those that run first, then by
/// name. Names that come twice get their folder.
fn choices(servers: &[GameServer]) -> Vec<(&GameServer, String)> {
    let mut all: Vec<_> = servers.iter().map(|s| (s, s.name())).collect();
    all.sort_by_key(|(s, name)| (s.running.is_none(), name.to_lowercase()));
    let names: Vec<String> = all.iter().map(|(_, name)| name.clone()).collect();
    for (server, name) in &mut all {
        if names.iter().filter(|n| *n == name).count() > 1 {
            *name = format!("{name} ({})", server.folder);
        }
    }
    all
}

impl AppState {
    pub(in crate::components::server_panel) fn render_minecraft(
        &mut self,
        sid: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.minecraft_watch(sid, cx);
        let t = cx.az().clone();
        let games = &self.server(sid).minecraft;
        let hidden = games.search.as_ref().and_then(|s| s.hidden.clone());
        let hidden = hidden.filter(|_| !games.root);
        let Some(server) = games.current().cloned() else {
            let Some(user) = hidden else {
                return self.server_note("There is no Minecraft server here.", cx);
            };
            return self
                .render_hidden_game(sid, format!("A Minecraft server of the user {user} runs here. Only root can look into it."), cx)
                .p_3()
                .into_any_element();
        };
        let several = games.search.as_ref().map_or(0, |s| s.servers.len()) > 1;
        let (root, part) = (games.root, games.part);

        // Its console is followed from the start: the other parts say little
        // when something goes wrong.
        let log = LogSource::File(server.log());
        if self.server(sid).minecraft.console.source() != Some(&log) {
            self.logs_open(sid, View::Game, log, root, cx);
        }
        self.logs_ready(sid, View::Game, window, cx);
        self.minecraft_input(sid, window, cx);

        let head = self.render_game_head(sid, &server, cx);
        let numbers = self.render_game_numbers(sid, &server, cx);
        let place = self.render_game_place(sid, &server, cx);
        let parts = self.render_game_parts(sid, cx);
        let body = match part {
            Part::Console => self.render_game_console(sid, &server, cx),
            Part::Players => self.render_game_players(sid, &server, window, cx),
            Part::Backups => self.render_game_backups(sid, &server, window, cx),
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .when(several, |d| d.child(self.render_game_choice(sid, cx)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_2()
                    .px_3()
                    .pt_2()
                    .pb_2()
                    .child(head)
                    .children(numbers)
                    .children(place)
                    .children(hidden.map(|user| {
                        let text = format!("Another one runs as {user}.");
                        self.render_hidden_game(sid, text, cx)
                    }))
                    .when(!server.eula && server.running.is_none(), |d| {
                        d.child(self.render_game_terms(sid, &server, &t, cx))
                    }),
            )
            .child(parts)
            .child(body)
            .into_any_element()
    }

    /// The field for commands, made on first use.
    fn minecraft_input(&mut self, sid: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.server(sid).minecraft.input.is_some() {
            return;
        }
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Command, like: say Hello"));
        let s = sid.to_string();
        cx.subscribe_in(
            &input,
            window,
            move |this, input, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let command = value(input, cx).trim().to_string();
                    if command.is_empty() {
                        return;
                    }
                    set_value(input, "", window, cx);
                    let games = &mut this.server(&s).minecraft;
                    games.typed.retain(|c| *c != command);
                    games.typed.push(command.clone());
                    games.at = games.typed.len();
                    this.minecraft_command(&s, command, cx);
                }
            },
        )
        .detach();
        self.server(sid).minecraft.input = Some(input);
    }

    fn render_hidden_game(&self, sid: &str, text: String, cx: &Context<Self>) -> gpui::Div {
        let t = cx.az();
        let s = sid.to_string();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .text_xs_tw()
            .text_color(t.text_secondary)
            .child(div().min_w_0().flex_1().child(text))
            .child(
                button("game-root")
                    .secondary()
                    .bar()
                    .icon(IconName::Shield, 14.)
                    .label("Look as root")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let s2 = s.clone();
                        this.minecraft_as_root(
                            &s,
                            move |this, cx| {
                                this.server(&s2).minecraft.curious = true;
                                this.minecraft_search(&s2, cx);
                            },
                            cx,
                        )
                    })),
            )
    }

    /// Several games on one server: a list that opens, as there can be dozens.
    fn render_game_choice(&mut self, sid: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let games = &self.server(sid).minecraft;
        let chosen = games.current().map(|s| s.folder.clone());
        let servers = games.search.as_ref().map_or(&[][..], |s| &s.servers);
        let options = choices(servers).into_iter().map(|(server, label)| {
            let mut option = opt(server.folder.clone(), label);
            option.swatch = Some(if server.running.is_some() {
                t.host_green
            } else {
                t.text_muted
            });
            option
        });
        let list = select(
            "game-choice",
            chosen.unwrap_or_default(),
            options.collect::<Vec<_>>(),
        );
        let (view, s) = (cx.entity(), sid.to_string());
        let list = list.on_change(move |folder, _, cx| {
            view.update(cx, |this, cx| {
                this.server(&s).minecraft.chosen = Some(folder.to_string());
                this.minecraft_reload(&s, cx);
                cx.notify();
            })
        });
        div()
            .flex_none()
            .px_3()
            .pt_1()
            .child(list)
            .into_any_element()
    }

    /// Its picture and name, how it is, and the buttons.
    fn render_game_head(
        &mut self,
        sid: &str,
        server: &GameServer,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let game = self.server(sid).minecraft.game(&server.folder);
        let picture = match &game.icon {
            Some(icon) => img(icon.clone())
                .size(px(40.))
                .flex_none()
                .rounded(px(6.))
                .into_any_element(),
            None => div()
                .flex()
                .flex_none()
                .size(px(40.))
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(t.bg_card)
                .border_1()
                .border_color(t.border_subtle)
                .child(icon(IconName::Cube).size(20.).color(t.host_green))
                .into_any_element(),
        };
        let look = &game.look;
        let up = server.running.as_ref().zip(look.usage);
        let up = up.map(|(running, usage)| usage.up(running));
        let (dot, words) = match (&game.doing, &server.running) {
            (Some(doing), _) => (t.host_yellow, doing.words()),
            (None, None) => (t.text_muted, "Stopped".to_string()),
            (None, Some(_)) => match (&look.status, up) {
                (Some(status), _) => (t.host_green, status.version.clone()),
                // Just opened, or it is loading.
                (None, None) => (t.text_muted, "Looking…".into()),
                (None, Some(_)) => (t.host_yellow, "It runs, and doesn't answer yet".into()),
            },
        };
        let busy = game.doing.is_some();
        let since = up.filter(|_| look.status.is_some());
        let act = |id: &'static str, act: GameAct| {
            let s = sid.to_string();
            let button = button(id).bar().disabled(busy);
            button.on_click(cx.listener(move |this, _, _, cx| this.minecraft_ask(&s, act, cx)))
        };
        let buttons = if server.running.is_some() {
            let restart = sid.to_string();
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .id("game-restart")
                        .flex_none()
                        .rounded_md_tw()
                        .p_1()
                        .text_color(t.text_muted)
                        .tooltip(crate::ui::tooltip::text("Restart"))
                        .when(!busy, |d| {
                            d.cursor_pointer()
                                .hover(|d| d.bg(t.bg_card_hover).text_color(t.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.minecraft_ask(&restart, GameAct::Restart, cx)
                                }))
                        })
                        .child(icon(IconName::RefreshCw).size(15.)),
                )
                .child(act("game-stop", GameAct::Stop).danger().label("Stop"))
        } else {
            let start = act("game-start", GameAct::Start).primary();
            let start = start.disabled(busy || !server.eula);
            div().child(start.icon(IconName::Play, 13.).label("Start"))
        };
        let s = sid.to_string();
        let more = div()
            .id("game-more")
            .flex_none()
            .rounded_md_tw()
            .p_1p5()
            .cursor_pointer()
            .text_color(t.text_muted)
            .hover(|d| d.bg(t.bg_card_hover).text_color(t.text))
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                this.minecraft_menu(&s, ev.position(), cx)
            }))
            .child(icon(IconName::More).size(15.));
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(picture)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_sm_tw()
                            .semibold()
                            .text_color(t.text)
                            .child(server.name()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_xs_tw()
                            .text_color(t.text_secondary)
                            .child(div().flex_none().size(px(6.)).rounded_full().bg(dot))
                            .child(div().min_w_0().truncate().child(words)),
                    )
                    .children(since.map(|up| {
                        div()
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .child(format!("Up {}", lasting(up)))
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .child(buttons)
                    .child(more),
            )
            .into_any_element()
    }

    /// Everything that doesn't need a button.
    fn minecraft_menu(
        &mut self,
        sid: &str,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let games = &self.server(sid).minecraft;
        let Some(server) = games.current().cloned() else {
            return;
        };
        let command =
            |id: &'static str, label: &'static str, glyph: IconName, line: &'static str| {
                let s = sid.to_string();
                item(id, label, glyph, move |this, _, cx| {
                    this.minecraft_command(&s, line.into(), cx)
                })
                .disabled(!server.listens())
            };
        let s = sid.to_string();
        let say = item(
            "game-say",
            "Say something to everybody…",
            IconName::Message,
            move |this, _, cx| {
                let ask = PendingPrompt::new("Say to everybody", |_, _, _, _| {});
                let ask = ask.placeholder("The server restarts in 5 minutes");
                this.minecraft_prompt(&s, "say".into(), ask.confirm_label("Say it"), cx)
            },
        )
        .disabled(!server.listens());
        let game = vec![
            say,
            command("game-day", "Make it day", IconName::Sun, "time set day"),
            command("game-sun", "Stop the rain", IconName::Rain, "weather clear"),
            command(
                "game-save",
                "Save the world now",
                IconName::Save,
                "save-all",
            ),
        ];
        let (s, folder) = (sid.to_string(), server.folder.clone());
        let files = item(
            "game-files",
            "Open its folder in Files",
            IconName::Folder,
            move |this, window, cx| {
                this.open_files_for(Some(s.clone()), Some(folder.clone()), window, cx)
            },
        );
        let (s, path) = (
            sid.to_string(),
            format!("{}/server.properties", server.folder),
        );
        let settings = item(
            "game-settings",
            "Edit server.properties",
            IconName::Settings,
            move |this, window, cx| this.edit_server_file(&s, path.clone(), window, cx),
        );
        let mut sections = vec![MenuSection(game), MenuSection(vec![files, settings])];
        if server.settings.rcon.is_none() {
            let s = sid.to_string();
            sections.push(MenuSection(vec![item(
                "game-console-on",
                "Turn on the remote console…",
                IconName::Zap,
                move |this, _, cx| this.minecraft_ask(&s, GameAct::TurnOnConsole, cx),
            )]));
        }
        sections.push(MenuSection(vec![item(
            "game-tab-off",
            "Turn off the Minecraft tab…",
            IconName::EyeOff,
            |this, _, cx| {
                let confirm = Confirm::new(
                    "Turn off the Minecraft tab?",
                    "It goes away on all servers, and Azalea stops looking for games. The games keep running. Settings → Terminal turns it back on.",
                );
                this.confirm(
                    confirm.confirm_label("Turn off"),
                    |_, _, cx| prefs::set_show_minecraft(false, cx),
                    cx,
                );
            },
        )]));
        self.open_menu(position, sections, cx);
    }

    /// Speed, players, processor and memory, with their last minutes.
    fn render_game_numbers(
        &mut self,
        sid: &str,
        server: &GameServer,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = cx.az().clone();
        let running = server.running.as_ref()?;
        let game = self.server(sid).minecraft.game(&server.folder);
        let look = &game.look;
        let past = |of: fn(&Past) -> f32| game.past.iter().map(of).collect::<Vec<f32>>();
        let status = look.status.as_ref();

        let speed = match look.pace {
            Some(pace) => {
                let color = match pace.tps {
                    tps if tps >= 18. => t.host_green,
                    tps if tps >= 14. => t.host_orange,
                    _ => t.host_red,
                };
                let detail = pace.ms.map_or("of 20".into(), |ms| format!("{ms:.0} ms"));
                small_card("TPS", format!("{:.1}", pace.tps), detail, &t)
                    .child(small_chart(past(|p| p.tps), 20., color))
                    .id("game-tps")
                    .tooltip(crate::ui::tooltip::text(
                        "Steps of the game per second. 20 is right, below 15 it lags.",
                    ))
            }
            None if server.settings.rcon.is_none() => {
                let s = sid.to_string();
                small_card("TPS", "?".into(), String::new(), &t)
                    .child(
                        div()
                            .text_xs_tw()
                            .text_color(t.host_blue)
                            .child("Turn it on"),
                    )
                    .id("game-tps")
                    .cursor_pointer()
                    .hover(|d| d.bg(t.bg_card_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.minecraft_ask(&s, GameAct::TurnOnConsole, cx)
                    }))
            }
            None => small_card("TPS", "–".into(), String::new(), &t).id("game-tps"),
        };
        let online = status.map_or("–".into(), |s| s.online.to_string());
        let most = status.map(|s| s.most);
        let players = small_card(
            "Players",
            online,
            most.map_or(String::new(), |most| format!("of {most}")),
            &t,
        )
        .child(small_chart(
            past(|p| p.players),
            // A few players on a big server are still worth seeing.
            game.past.iter().map(|p| p.players).fold(4., f32::max),
            t.host_blue,
        ));
        let cpu = look.usage.and_then(|u| u.cpu);
        let processor = small_card(
            "CPU",
            cpu.map_or("–".into(), |cpu| format!("{cpu:.0}%")),
            "of a core".into(),
            &t,
        )
        .child(small_chart(
            past(|p| p.cpu),
            game.past.iter().map(|p| p.cpu).fold(100., f32::max),
            t.host_green,
        ));
        let most = running.most_memory();
        let memory = small_card(
            "Memory",
            look.usage.map_or("–".into(), |u| format_size(u.memory)),
            most.map_or(String::new(), |most| format!("of {}", format_size(most))),
            &t,
        )
        .child(small_chart(past(|p| p.memory), 100., t.host_purple));
        let trouble = look.trouble.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .grid()
                        .grid_cols(4)
                        .gap_1p5()
                        .child(speed)
                        .child(players)
                        .child(processor)
                        .child(memory),
                )
                .children(trouble.map(|why| {
                    div()
                        .text_xs_tw()
                        .text_color(t.host_orange)
                        .child(format!("The remote console doesn't work: {why}"))
                }))
                .into_any_element(),
        )
    }

    /// Where players join, and whether they get in.
    fn render_game_place(
        &mut self,
        sid: &str,
        server: &GameServer,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = cx.az().clone();
        server.running.as_ref()?;
        let address = self.server_address(sid)?;
        let port = server.settings.port;
        let address = if port == 25565 {
            address
        } else {
            format!("{address}:{port}")
        };
        let reach = self
            .server(sid)
            .minecraft
            .game(&server.folder)
            .reach
            .flatten();
        let copied = address.clone();
        let line = div()
            .id("game-address")
            .flex()
            .items_center()
            .gap_1p5()
            .cursor_pointer()
            .text_xs_tw()
            .text_color(t.text_muted)
            .hover(|d| d.text_color(t.text))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                this.set_status(format!("Copied: {copied}"), cx);
            }))
            .child("Players join at")
            .child(div().text_color(t.text_secondary).child(address))
            .child(div().text_color(t.host_blue).child("Copy"));
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(line)
                .when(reach == Some(false), |d| {
                    d.child(div().text_xs_tw().text_color(t.host_orange).child(format!(
                        "Nobody gets in from outside: open port {port} (TCP) in the firewall."
                    )))
                })
                .into_any_element(),
        )
    }

    /// Mojang's terms, which only the owner can accept.
    fn render_game_terms(
        &self,
        sid: &str,
        server: &GameServer,
        t: &Tokens,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (s, path) = (sid.to_string(), format!("{}/eula.txt", server.folder));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .rounded_lg_tw()
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.bg_card)
            .p_3()
            .text_xs_tw()
            .text_color(t.text_secondary)
            .child("The game only starts once you accept Mojang's terms (the EULA): read them, then write eula=true in eula.txt.")
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        button("game-terms")
                            .secondary()
                            .bar()
                            .label("Read the terms")
                            .on_click(|_, _, cx| cx.open_url(TERMS)),
                    )
                    .child(
                        button("game-eula")
                            .secondary()
                            .bar()
                            .label("Open eula.txt")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit_server_file(&s, path.clone(), window, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_game_parts(&mut self, sid: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let games = &mut self.server(sid).minecraft;
        let folder = games.current().map(|s| s.folder.clone());
        let status = folder.and_then(|f| games.game(&f).look.status.clone());
        let online = status.map_or(0, |s| s.online);
        let (part, filtering) = (games.part, games.filtering);
        let mut row = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(crate::ui::spx(36.))
            .px_3()
            .pb_1();
        for (each, label) in [
            (Part::Console, "Console".to_string()),
            (
                Part::Players,
                match online {
                    0 => "Players".into(),
                    n => format!("Players {n}"),
                },
            ),
            (Part::Backups, "Backups".into()),
        ] {
            let on = each == part;
            let s = sid.to_string();
            row = row.child(
                div()
                    .id(SharedString::from(format!("game-{each:?}")))
                    .rounded_md_tw()
                    .px_2()
                    .py(px(3.))
                    .cursor_pointer()
                    .text_xs_tw()
                    .bg(if on {
                        t.accent_muted
                    } else {
                        gpui::transparent_black()
                    })
                    .text_color(if on { t.text } else { t.text_muted })
                    .hover(|d| d.text_color(t.text))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.server(&s).minecraft.part = each;
                        this.minecraft_reload(&s, cx);
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        let s = sid.to_string();
        row.child(div().flex_1())
            .when(part == Part::Console, |d| {
                d.child(
                    div()
                        .id("game-filter")
                        .rounded_md_tw()
                        .p_1()
                        .cursor_pointer()
                        .when(filtering, |d| d.bg(t.accent_muted))
                        .text_color(if filtering { t.text } else { t.text_muted })
                        .hover(|d| d.bg(t.bg_card_hover).text_color(t.text))
                        .tooltip(crate::ui::tooltip::text("Show only some lines"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let games = &mut this.server(&s).minecraft;
                            games.filtering = !games.filtering;
                            if !games.filtering {
                                games.console.show_all();
                            }
                            cx.notify();
                        }))
                        .child(icon(IconName::Filter).size(14.)),
                )
            })
            .into_any_element()
    }

    fn render_game_console(
        &mut self,
        sid: &str,
        server: &GameServer,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let games = &self.server(sid).minecraft;
        let (filtering, input) = (games.filtering, games.input.clone());
        let bar = filtering.then(|| self.render_log_bar(sid, View::Game, cx));
        let nothing = if server.running.is_some() {
            "What the game says shows up here."
        } else {
            "It hasn't said anything yet."
        };
        let lines = self.render_log_lines(sid, View::Game, nothing, cx);
        let newest = self.render_newest(sid, View::Game, cx);
        let foot = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(t.border_subtle)
            .px_3()
            .py_2()
            .text_xs_tw()
            .text_color(t.text_muted);
        let foot = if server.listens() {
            let s = sid.to_string();
            foot.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        let step: isize = match ev.keystroke.key.as_str() {
                            "up" => -1,
                            "down" => 1,
                            _ => return,
                        };
                        cx.stop_propagation();
                        let games = &mut this.server(&s).minecraft;
                        let last = games.typed.len();
                        games.at = games.at.saturating_add_signed(step).min(last);
                        let text = games.typed.get(games.at).cloned().unwrap_or_default();
                        if let Some(input) = games.input.clone() {
                            set_value(&input, text, window, cx);
                        }
                    }))
                    .children(
                        input.map(|input| {
                            text_field(&input).icon(IconName::ArrowRight).mono().small()
                        }),
                    ),
            )
        } else if server.running.is_some() {
            let s = sid.to_string();
            foot.justify_between()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child("To run commands from here, turn on its remote console."),
                )
                .child(
                    button("game-turn-on")
                        .primary()
                        .bar()
                        .label("Turn it on")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.minecraft_ask(&s, GameAct::TurnOnConsole, cx)
                        })),
                )
        } else {
            foot.child("It is stopped. Start it to run commands.")
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .children(bar)
            .child(lines)
            .child(foot.children(newest))
            .into_any_element()
    }

    fn render_game_players(
        &mut self,
        sid: &str,
        server: &GameServer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let game = self.server(sid).minecraft.game(&server.folder);
        let look = game.look.clone();
        let lists = game.lists.clone().unwrap_or_default();
        let listens = server.listens();
        let online = look.status.as_ref().map_or(0, |s| s.online as usize);
        let players = look.players.clone();
        let players = players
            .or_else(|| look.status.as_ref().map(|s| s.sample.clone()))
            .unwrap_or_default();
        let more = online.saturating_sub(players.len());
        let title = |text: &'static str| {
            div()
                .text_xs_tw()
                .medium()
                .text_color(t.text_muted)
                .child(text)
        };
        let add = |id: &'static str, command: &'static str, ask: &'static str| {
            let s = sid.to_string();
            button(id)
                .secondary()
                .bar()
                .icon(IconName::Plus, 13.)
                .label("Add")
                .disabled(!listens)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.minecraft_prompt_player(&s, command, ask, cx)
                }))
        };
        // A name with a button that takes it off its list.
        let chip = |command: &'static str, about: &'static str, name: &String| {
            let (s, line) = (sid.to_string(), format!("{command} {name}"));
            div()
                .flex()
                .items_center()
                .gap_1()
                .rounded_md_tw()
                .bg(t.bg_card)
                .border_1()
                .border_color(t.border_subtle)
                .pl_2()
                .pr_1()
                .py(px(2.))
                .text_xs_tw()
                .text_color(t.text_secondary)
                .child(name.clone())
                .when(listens, |d| {
                    d.child(
                        div()
                            .id(SharedString::from(line.clone()))
                            .rounded(px(4.))
                            .p(px(2.))
                            .cursor_pointer()
                            .text_color(t.text_muted)
                            .hover(|d| d.bg(t.bg_card_hover).text_color(t.danger))
                            .tooltip(crate::ui::tooltip::text(about))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.minecraft_command(&s, line.clone(), cx)
                            }))
                            .child(icon(IconName::X).size(11.)),
                    )
                })
        };
        let chips = |all: Vec<gpui::Div>| div().flex().flex_wrap().gap_1().children(all);
        let heading = |text: &'static str, button: gpui::AnyElement| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(title(text))
                .child(button)
        };

        let mut here = div().flex().flex_col();
        for (i, name) in players.iter().enumerate() {
            here = here.child(self.render_game_player(sid, i, name, &lists, listens, cx));
        }
        let nobody = match (players.is_empty(), &server.running) {
            (false, _) => None,
            (_, None) => Some("The game is stopped."),
            (_, Some(_)) if more > 0 => None,
            _ => Some("Nobody is playing right now."),
        };
        let only = lists.only_allowed;
        let s = sid.to_string();
        let guard = div()
            .id("game-whitelist")
            .flex()
            .items_center()
            .gap_2()
            .text_sm_tw()
            .text_color(t.text)
            .when(!listens, |d| d.opacity(0.6))
            .when(listens, |d| {
                d.cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let line = if only {
                            "whitelist off"
                        } else {
                            "whitelist on"
                        };
                        this.minecraft_command(&s, line.into(), cx)
                    }))
            })
            .child(tick_box(only, true, cx))
            .child("Only players on the list may join");
        let allowed = lists.allowed.iter();
        let allowed = allowed.map(|n| chip("whitelist remove", "Take off the list", n));
        let ops = lists
            .ops
            .iter()
            .map(|n| chip("deop", "No longer an operator", n));
        let banned = lists.banned.iter().enumerate().map(|(i, (name, reason))| {
            let (s, line) = (sid.to_string(), format!("pardon {name}"));
            let reason = match reason.as_str() {
                "" | "Banned by an operator." => String::new(),
                why => why.to_string(),
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(crate::ui::spx(32.))
                .text_sm_tw()
                .child(div().flex_none().text_color(t.text).child(name.clone()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs_tw()
                        .text_color(t.text_muted)
                        .child(reason),
                )
                .child(
                    button(("game-pardon", i))
                        .secondary()
                        .bar()
                        .label("Let back in")
                        .disabled(!listens)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.minecraft_command(&s, line.clone(), cx)
                        })),
                )
        });
        let (allowed, ops, banned): (Vec<_>, Vec<_>, Vec<_>) =
            (allowed.collect(), ops.collect(), banned.collect());
        let content = div()
            .id("game-players")
            .flex()
            .flex_col()
            .gap_4()
            .px_3()
            .pt_1()
            .pb_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(title("Playing now"))
                    .child(here)
                    .children(nobody.map(|text| {
                        div()
                            .py_1()
                            .text_sm_tw()
                            .text_color(t.text_secondary)
                            .child(text)
                    }))
                    .when(more > 0, |d| {
                        d.child(div().text_xs_tw().text_color(t.text_muted).child(format!(
                            "{more} more. The game only names all of them in its remote console."
                        )))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(heading(
                        "Who may join",
                        add("game-allow", "whitelist add", "Who may join?").into_any_element(),
                    ))
                    .child(guard)
                    .when(!allowed.is_empty(), |d| d.child(chips(allowed))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(heading(
                        "Operators, who may do everything",
                        add("game-op", "op", "Who becomes an operator?").into_any_element(),
                    ))
                    .when(!ops.is_empty(), |d| d.child(chips(ops))),
            )
            .when(!banned.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(title("Banned"))
                        .children(banned),
                )
            });
        crate::ui::scroll::vscroll("game-players-scroll", content, window, cx)
            .flex_1()
            .into_any_element()
    }

    fn render_game_player(
        &self,
        sid: &str,
        i: usize,
        name: &str,
        lists: &GameLists,
        listens: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let op = lists.ops.iter().any(|o| o == name);
        let colors = [t.host_blue, t.host_green, t.host_orange, t.host_purple];
        let color = colors[name.bytes().map(usize::from).sum::<usize>() % colors.len()];
        let letter = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
        let (s, who) = (sid.to_string(), name.to_string());
        div()
            .flex()
            .items_center()
            .gap_2()
            .h(crate::ui::spx(34.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .size(px(22.))
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .bg(color.opacity(0.2))
                    .text_xs_tw()
                    .semibold()
                    .text_color(color)
                    .child(letter.to_uppercase().to_string()),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_sm_tw()
                    .text_color(t.text)
                    .child(name.to_string()),
            )
            .when(op, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_xs_tw()
                        .text_color(t.host_orange)
                        .child("operator"),
                )
            })
            .child(div().flex_1())
            .when(listens, |d| {
                d.child(
                    div()
                        .id(("game-player", i))
                        .flex_none()
                        .rounded_md_tw()
                        .p_1p5()
                        .cursor_pointer()
                        .text_color(t.text_muted)
                        .hover(|d| d.bg(t.bg_card_hover).text_color(t.text))
                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                            this.minecraft_player_menu(&s, &who, op, ev.position(), cx)
                        }))
                        .child(icon(IconName::More).size(15.)),
                )
            })
            .into_any_element()
    }

    fn minecraft_player_menu(
        &mut self,
        sid: &str,
        name: &str,
        op: bool,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        // Asks for words, and what goes before them.
        let ask = |id: &'static str,
                   label: &'static str,
                   glyph: IconName,
                   command: &'static str,
                   title: String,
                   hint: &'static str,
                   yes: &'static str| {
            let (s, line) = (sid.to_string(), format!("{command} {name}"));
            item(id, label, glyph, move |this, _, cx| {
                let ask = PendingPrompt::new(title.clone(), |_, _, _, _| {});
                let ask = ask.placeholder(hint).confirm_label(yes);
                this.minecraft_prompt(&s, line.clone(), ask, cx)
            })
        };
        let (s, line) = (
            sid.to_string(),
            format!("{} {name}", if op { "deop" } else { "op" }),
        );
        let operator = item(
            "player-op",
            if op {
                "No longer an operator"
            } else {
                "Make an operator"
            },
            IconName::Star,
            move |this, _, cx| this.minecraft_command(&s, line.clone(), cx),
        );
        let friendly = vec![
            ask(
                "player-tell",
                "Send a message…",
                IconName::Message,
                "msg",
                format!("Message to {name}"),
                "Only they see it",
                "Send",
            ),
            operator,
        ];
        let out = vec![
            ask(
                "player-kick",
                "Kick…",
                IconName::LogOut,
                "kick",
                format!("Kick {name}?"),
                "Why (they see it). They can come back.",
                "Kick",
            ),
            ask(
                "player-ban",
                "Ban…",
                IconName::X,
                "ban",
                format!("Ban {name}?"),
                "Why (they see it). They can't come back.",
                "Ban",
            )
            .danger(),
        ];
        self.open_menu(position, vec![MenuSection(friendly), MenuSection(out)], cx);
    }

    fn render_game_backups(
        &mut self,
        sid: &str,
        server: &GameServer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let game = self.server(sid).minecraft.game(&server.folder);
        let packing = match &game.doing {
            Some(Doing::Packing(percent, stop)) => Some((*percent, stop.is_some())),
            _ => None,
        };
        let busy = game.doing.is_some();
        let backups = game.backups.clone();
        let make = |id: &'static str, what: WhatToPack| {
            let s = sid.to_string();
            let button = button(id).bar().disabled(busy);
            button.on_click(
                cx.listener(move |this, _, _, cx| this.minecraft_back_up(s.clone(), what, cx)),
            )
        };
        let (s, folder) = (sid.to_string(), server.folder.clone());
        let top = match packing {
            Some((percent, can_stop)) => div()
                .flex()
                .items_center()
                .gap_3()
                .text_xs_tw()
                .text_color(t.text_secondary)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .gap_1p5()
                        .child(format!("Packing the files… {percent:.0}%"))
                        .child(chart::bar(percent, t.host_green, t.bg_card_hover)),
                )
                .child(
                    button("backup-stop")
                        .secondary()
                        .bar()
                        .label("Cancel")
                        .disabled(!can_stop)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let game = this.server(&s).minecraft.game(&folder);
                            if let Some(Doing::Packing(_, stop)) = &mut game.doing {
                                stop.take().map(|stop| stop.send(()));
                            }
                            cx.notify();
                        })),
                ),
            None => div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    make("backup-world", WhatToPack::World)
                        .primary()
                        .icon(IconName::Archive, 14.)
                        .label("Back up the world"),
                )
                .child(
                    make("backup-all", WhatToPack::All)
                        .secondary()
                        .label("Everything"),
                ),
        };
        let rows = backups.iter().flatten().enumerate().map(|(i, backup)| {
            let what = match &backup.name {
                name if name.starts_with("world-") => "World",
                name if name.starts_with("server-") => "Everything",
                name => name.as_str(),
            };
            let (s, b) = (sid.to_string(), backup.clone());
            let back =
                button(("backup-back", i))
                    .secondary()
                    .bar()
                    .icon(IconName::Undo, 13.)
                    .label("Restore")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.minecraft_ask_restore(&s, b.clone(), cx)
                    }));
            let (s, b) = (sid.to_string(), backup.clone());
            let more = div()
                .id(("backup-more", i))
                .flex_none()
                .rounded_md_tw()
                .p_1p5()
                .cursor_pointer()
                .text_color(t.text_muted)
                .hover(|d| d.bg(t.bg_card_hover).text_color(t.text))
                .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                    this.minecraft_backup_menu(&s, b.clone(), ev.position(), cx)
                }))
                .child(icon(IconName::More).size(15.));
            div()
                .flex()
                .items_center()
                .gap_2()
                .rounded_lg_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_card)
                .pl_3()
                .pr_1p5()
                .py_1p5()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm_tw()
                                .text_color(t.text)
                                .child(day(backup.made)),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_xs_tw()
                                .text_color(t.text_muted)
                                .child(format!("{what} · {}", format_size(backup.size))),
                        ),
                )
                .child(back)
                .child(more)
        });
        let rows: Vec<_> = rows.collect();
        let note = match &backups {
            None => Some("Looking for backups…"),
            Some(all) if all.is_empty() => {
                Some("No backups yet. Make one of the world, or of everything: plugins and settings too. The game can go on meanwhile.")
            }
            _ => None,
        };
        let content = div()
            .id("game-backups")
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pt_1()
            .pb_4()
            .child(div().pb_1().child(top))
            .children(rows)
            .children(note.map(|text| {
                div()
                    .py_1()
                    .text_sm_tw()
                    .text_color(t.text_secondary)
                    .child(text)
            }))
            .child(
                div()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child(format!("They are kept on the server, in {}/backups. Download one now and then: a broken disk takes them along.", server.folder)),
            );
        crate::ui::scroll::vscroll("game-backups-scroll", content, window, cx)
            .flex_1()
            .into_any_element()
    }

    fn minecraft_backup_menu(
        &mut self,
        sid: &str,
        backup: WorldBackup,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let (s, b) = (sid.to_string(), backup.clone());
        let download = item(
            "backup-download",
            "Download…",
            IconName::Download,
            move |this, window, cx| {
                this.download_server_file(&s, b.path.clone(), b.size, window, cx)
            },
        );
        let (s, folder) = (sid.to_string(), backup.path.clone());
        let show = item(
            "backup-show",
            "Show in Files",
            IconName::Folder,
            move |this, window, cx| {
                let folder = folder
                    .rsplit_once('/')
                    .map(|(folder, _)| folder.to_string());
                this.open_files_for(Some(s.clone()), folder, window, cx)
            },
        );
        let s = sid.to_string();
        let delete = item(
            "backup-delete",
            "Delete…",
            IconName::Trash2,
            move |this, _, cx| this.minecraft_ask_delete(&s, backup.clone(), cx),
        );
        let sections = vec![
            MenuSection(vec![download, show]),
            MenuSection(vec![delete.danger()]),
        ];
        self.open_menu(position, sections, cx);
    }
}

fn small_card(label: &'static str, value: String, detail: String, t: &Tokens) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .rounded_lg_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_card)
        .px_2()
        .pt_1p5()
        .pb_1()
        .child(
            div()
                .truncate()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(label),
        )
        .child(
            div()
                .truncate()
                .text_base_tw()
                .semibold()
                .text_color(t.text)
                .child(value),
        )
        .when(!detail.is_empty(), |d| {
            d.child(
                div()
                    .truncate()
                    .text_xs_tw()
                    .text_color(t.text_secondary)
                    .child(detail),
            )
        })
}

fn small_chart(values: Vec<f32>, top: f32, color: gpui::Hsla) -> gpui::Div {
    div()
        .mt_auto()
        .h(r(1.1))
        .child(chart::lines(vec![(values, color)], top))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_games_come_first_and_names_differ() {
        let game = |folder: &str, runs: bool| GameServer {
            folder: folder.into(),
            running: runs.then(|| azalea_core::sessions::minecraft::Running {
                pid: 1,
                start: 1,
                user: "mc".into(),
                command: String::new(),
                terminal: None,
                scripts: Vec::new(),
            }),
            ..Default::default()
        };
        let all = [
            game("/srv/Beta", false),
            game("/srv/alpha", false),
            game("/srv/zoo", true),
            game("/old/alpha", false),
        ];
        let labels: Vec<String> = choices(&all).into_iter().map(|(_, l)| l).collect();
        assert_eq!(
            labels,
            ["zoo", "alpha (/srv/alpha)", "alpha (/old/alpha)", "Beta"]
        );
    }
}
