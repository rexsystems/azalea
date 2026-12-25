//! "Now": processor, memory, disks and network as they are this second, and
//! the programs that use them. A click on one shows more and can stop it.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use super::chart;
use super::*;
use crate::api::{Monitor, Origin, Program, Reading, Stopped};
use crate::pages::files::format_size;
use crate::ui::controls::button;
use crate::ui::style::r;

/// Between two looks while somebody watches, and while the window is behind
/// others.
const EVERY: Duration = Duration::from_secs(2);
const EVERY_BEHIND: Duration = Duration::from_secs(10);
/// A program that still runs after this doesn't listen.
const PATIENCE: Duration = Duration::from_secs(5);
/// Rows before "and 40 more".
const SHOWN: usize = 14;

/// A process by its number and its start: the number alone gets used again.
type Key = (u32, u64);

#[derive(Default)]
pub(super) struct Now {
    monitor: Option<Monitor>,
    reading: Option<Reading>,
    error: Option<String>,
    polling: bool,
    last: Option<Instant>,
    history: VecDeque<Past>,
    /// Processor use per program, evened out: it jumps from look to look.
    smooth: HashMap<String, f32>,
    by_memory: bool,
    all: bool,
    /// The rows stay where they are while the pointer is over them.
    order: Vec<String>,
    hovered: bool,
    /// The program whose details are shown.
    opened: Option<String>,
    origins: HashMap<Key, Origin>,
    /// Told to stop, and when.
    stopping: HashMap<Key, Instant>,
}

struct Past {
    cpu: f32,
    memory: f32,
    down: f32,
    up: f32,
}

impl Now {
    fn take_in(&mut self, reading: Reading) {
        let gap = self.last.replace(Instant::now());
        if gap.is_some_and(|then| then.elapsed() > EVERY_BEHIND * 3) {
            // Nobody watched for a while: that would look like a jump.
            self.history.clear();
        }
        if let Some(cpu) = reading.cpu {
            let memory = reading
                .memory
                .map_or(0., |m| m.used as f32 * 100. / m.total.max(1) as f32);
            self.history.push_back(Past {
                cpu,
                memory,
                down: reading.down.unwrap_or(0.) as f32,
                up: reading.up.unwrap_or(0.) as f32,
            });
            while self.history.len() > chart::POINTS {
                self.history.pop_front();
            }
        }
        let mut smooth = HashMap::new();
        for app in &reading.apps {
            let before = self.smooth.get(&app.title).copied().unwrap_or(app.cpu);
            smooth.insert(app.title.clone(), (before + app.cpu) / 2.);
        }
        self.smooth = smooth;
        let runs = |key: &Key| {
            let mut all = reading.apps.iter().flat_map(|a| &a.processes);
            all.any(|p| (p.pid, p.start) == *key)
        };
        self.stopping.retain(|key, _| runs(key));
        self.origins.retain(|key, _| runs(key));
        self.reading = Some(reading);
        self.error = None;
        if !self.hovered {
            self.sort();
        }
    }

    fn sort(&mut self) {
        let Some(reading) = &self.reading else { return };
        let mut apps: Vec<(&Program, f32)> = reading
            .apps
            .iter()
            .map(|a| (a, self.smooth.get(&a.title).copied().unwrap_or(0.)))
            .collect();
        let by_memory = self.by_memory;
        apps.sort_by(|(a, a_cpu), (b, b_cpu)| {
            let memory = b.memory.cmp(&a.memory);
            if by_memory {
                memory
            } else {
                // Tenths of a percent are noise.
                let tenths = |cpu: &f32| (cpu * 10.).round() as i32;
                tenths(b_cpu).cmp(&tenths(a_cpu)).then(memory)
            }
        });
        self.order = apps.into_iter().map(|(a, _)| a.title.clone()).collect();
    }
}

/// `3 days`, `2 h`, `5 min`: how long something has been running.
fn lasting(seconds: f64) -> String {
    let count = |n: u64, one: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    };
    match seconds as u64 {
        s @ 0..=59 => format!("{s} s"),
        s @ 60..=3599 => format!("{} min", s / 60),
        s @ 3600..=172_799 => format!("{} h", s / 3600),
        s => count(s / 86_400, "day"),
    }
}

fn speed(bytes: Option<f64>) -> String {
    bytes.map_or("–".into(), |b| format!("{}/s", format_size(b as u64)))
}

fn percent(p: f32) -> String {
    if (0.05..10.).contains(&p) {
        format!("{p:.1}%")
    } else {
        format!("{p:.0}%")
    }
}

impl AppState {
    /// Keeps looking at the server while this tab is on screen.
    fn now_watch(&mut self, sid: &str, cx: &mut Context<Self>) {
        let now = &mut self.server(sid).now;
        if std::mem::replace(&mut now.polling, true) {
            return;
        }
        let sid = sid.to_string();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| loop {
            let monitor = this.update(cx, |this, _| {
                let shown = this.server_shown(&sid, ServerTab::Now);
                let now = &mut this.server_panel.servers.get_mut(&sid)?.now;
                now.polling = shown;
                shown.then(|| now.monitor.take().unwrap_or_default())
            });
            let Ok(Some(monitor)) = monitor else { break };
            let (c, s) = (core.clone(), sid.clone());
            let look = async move { api::server_look(&c, s, monitor).await };
            let (monitor, reading) = bridge::run(look).await;
            let pause = this.update(cx, |this, cx| {
                let behind = !this.window_active;
                let now = &mut this.server_panel.servers.get_mut(&sid)?.now;
                now.monitor = Some(monitor);
                match reading {
                    Ok(reading) => now.take_in(reading),
                    Err(why) => now.error = Some(why),
                }
                cx.notify();
                Some(match &now.reading {
                    // The first look can't say how busy it is yet.
                    Some(r) if r.cpu.is_none() => Duration::from_millis(600),
                    _ if behind => EVERY_BEHIND,
                    _ => EVERY,
                })
            });
            let Ok(Some(pause)) = pause else { break };
            cx.background_executor().timer(pause).await;
        })
        .detach();
    }

    fn now_open(&mut self, sid: &str, title: String, cx: &mut Context<Self>) {
        let now = &mut self.server(sid).now;
        cx.notify();
        if now.opened.as_ref() == Some(&title) {
            now.opened = None;
            return;
        }
        let reading = now.reading.as_ref();
        let app = reading.and_then(|r| r.apps.iter().find(|a| a.title == title));
        // Where the oldest one comes from says it for all of them.
        let first = app.and_then(|a| a.processes.iter().min_by_key(|p| p.start));
        let key = first.map(|p| (p.pid, p.start));
        now.opened = Some(title);
        let Some(key) = key.filter(|key| !now.origins.contains_key(key)) else {
            return;
        };
        let (core, s) = (bridge::core(cx), sid.to_string());
        cx.spawn(async move |this, cx| {
            let sid = s.clone();
            let origin =
                bridge::run(async move { api::server_origin(&core, s, key.0).await }).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(origin) = origin {
                    this.server(&sid).now.origins.insert(key, origin);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn now_ask_stop(
        &mut self,
        sid: &str,
        title: String,
        processes: Vec<Key>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let now = &self.server(sid).now;
        let service = processes
            .iter()
            .find_map(|key| now.origins.get(key)?.service.clone());
        let mut what = if title == "sshd" {
            "This is how you are connected to the server. Without it nobody can sign in until it is started from its console.".to_string()
        } else if force {
            "It ends at once and can't save anything.".to_string()
        } else {
            "It is asked to end, and may save its work first.".to_string()
        };
        if let Some(service) = service.filter(|_| title != "sshd") {
            what.push_str(&format!(
                " The service {service} started it and may start it again: to keep it off, stop the service."
            ));
        }
        let name = match processes.len() {
            1 => title,
            n => format!("{title} ({n} processes)"),
        };
        let sid = sid.to_string();
        self.confirm(
            Confirm::new(format!("Stop {name}?"), what)
                .confirm_label(if force { "Stop it by force" } else { "Stop" })
                .danger(),
            move |this, _, cx| {
                this.now_stop(sid.clone(), sid.clone(), processes.clone(), force, cx)
            },
            cx,
        );
    }

    /// `as_sid` is who does it: the user, or root on the same server.
    fn now_stop(
        &mut self,
        sid: String,
        as_sid: String,
        processes: Vec<Key>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let list = processes.clone();
            let done =
                bridge::run(async move { api::server_stop(&core, as_sid, list, force).await })
                    .await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(Stopped::Asked) => {
                        let stopping = &mut this.server(&sid).now.stopping;
                        for key in processes {
                            stopping.insert(key, Instant::now());
                        }
                        this.set_status("It was asked to stop", cx);
                    }
                    Ok(Stopped::Gone) => this.set_status("It had ended already", cx),
                    Ok(Stopped::NotAllowed) => {
                        let s = sid.clone();
                        this.server_as_root(
                            &sid,
                            move |this, root, cx| {
                                this.now_stop(s.clone(), root, processes.clone(), force, cx)
                            },
                            cx,
                        );
                    }
                    Err(why) => this.confirm(
                        Confirm::new("It wasn't stopped", why).confirm_label("OK"),
                        |_, _, _| {},
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_now(
        &mut self,
        sid: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.now_watch(sid, cx);
        let t = cx.az().clone();
        let now = &self.server(sid).now;
        let Some(reading) = &now.reading else {
            let text = match &now.error {
                Some(why) => why.clone(),
                None => "Looking at the server…".into(),
            };
            return self.server_note(text, cx);
        };
        let past = |of: fn(&Past) -> f32| now.history.iter().map(of).collect::<Vec<f32>>();

        let cpu = reading.cpu.unwrap_or(0.);
        let cores = match reading.cores {
            1 => "1 core".to_string(),
            n => format!("{n} cores"),
        };
        let processor = card(
            "Processor",
            reading.cpu.map_or("…".into(), percent),
            if reading.stolen >= 10. {
                format!("the host takes {}", percent(reading.stolen))
            } else {
                cores
            },
            &t,
        )
        .child(
            div()
                .h(r(1.6))
                .child(chart::lines(vec![(past(|p| p.cpu), level(cpu, &t))], 100.)),
        );
        let memory = reading.memory.map(|m| {
            let used = m.used as f32 * 100. / m.total.max(1) as f32;
            let mut detail = format!("{} of {}", format_size(m.used), format_size(m.total));
            if m.swap_used * 5 > m.total {
                detail.push_str(&format!(", {} swapped", format_size(m.swap_used)));
            }
            card("Memory", percent(used), detail, &t).child(div().h(r(1.6)).child(chart::lines(
                vec![(past(|p| p.memory), level(used, &t))],
                100.,
            )))
        });
        // The main one, unless another gets full. Tiny ones, like /boot, are
        // in the list below.
        let fullest = reading
            .disks
            .iter()
            .filter(|d| d.total > 2 << 30)
            .max_by(|a, b| a.percent().total_cmp(&b.percent()))
            .filter(|d| d.percent() >= 85.)
            .or(reading.disks.first());
        let disk =
            fullest.map(|d| {
                let name = if d.mount == "/" { "Disk" } else { &d.mount };
                card(
                    name,
                    percent(d.percent()),
                    format!("{} free", format_size(d.free)),
                    &t,
                )
                .child(div().h(r(1.6)).flex().items_end().pb_1().child(
                    chart::bar(d.percent(), level(d.percent(), &t), t.bg_card_hover),
                ))
            });
        let network = reading.down.map(|_| {
            let (down, up) = (past(|p| p.down), past(|p| p.up));
            // A quiet line stays flat instead of showing its noise.
            let top = down.iter().chain(&up).copied().fold(20_000., f32::max);
            card(
                "Network",
                format!("↓ {}", speed(reading.down)),
                format!("↑ {}", speed(reading.up)),
                &t,
            )
            .child(div().h(r(1.6)).child(chart::lines(
                vec![(up, t.host_orange), (down, t.host_blue)],
                top,
            )))
        });

        let mut facts = Vec::new();
        if let Some(up) = reading.uptime {
            facts.push(format!("Up {}", lasting(up)));
        }
        if let Some([one, ..]) = reading.load {
            facts.push(format!("load {one:.2}"));
        }
        if let Some(heat) = reading.heat {
            facts.push(format!("{heat:.0} °C"));
        }
        if let (Some(read), Some(written)) = (reading.read, reading.written) {
            if read + written > 200_000. {
                let (read, written) = (speed(Some(read)), speed(Some(written)));
                facts.push(format!("disk reads {read}, writes {written}"));
            }
        }
        let more_disks = (reading.disks.len() > 1).then(|| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .children(reading.disks.iter().map(|d| {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs_tw()
                        .child(
                            div()
                                .w(r(6.))
                                .flex_none()
                                .truncate()
                                .text_color(t.text_secondary)
                                .child(d.mount.clone()),
                        )
                        .child(div().flex_1().child(chart::bar(
                            d.percent(),
                            level(d.percent(), &t),
                            t.bg_card_hover,
                        )))
                        .child(
                            div()
                                .w(r(5.))
                                .flex_none()
                                .text_right()
                                .text_color(t.text_muted)
                                .child(format!("{} free", format_size(d.free))),
                        )
                }))
        });

        let list = self.render_programs(sid, cx);
        let failed = self.server(sid).now.error.clone();
        let content = div()
            .id("server-now")
            .flex()
            .flex_col()
            .gap_3()
            .px_3()
            .pt_2()
            .pb_4()
            .child(
                div()
                    .grid()
                    .grid_cols(2)
                    .gap_2()
                    .child(processor)
                    .children(memory)
                    .children(disk)
                    .children(network),
            )
            .child(
                div()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child(facts.join(" · ")),
            )
            .children(failed.map(|_| {
                div()
                    .text_xs_tw()
                    .text_color(t.host_orange)
                    .child("The server isn't answering. These are the last numbers.")
            }))
            .children(more_disks)
            .child(list);
        crate::ui::scroll::vscroll("server-now-scroll", content, window, cx)
            .flex_1()
            .into_any_element()
    }

    fn render_programs(&self, sid: &str, cx: &Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let now = self.server_panel.servers.get(sid).map(|s| &s.now);
        let Some((now, reading)) = now.and_then(|n| Some((n, n.reading.as_ref()?))) else {
            return div().into_any_element();
        };
        let by_memory = now.by_memory;
        let most = reading.apps.iter().map(|a| a.memory).max().unwrap_or(1);
        let sort = |id: &'static str, label: &'static str, memory: bool| {
            let s = sid.to_string();
            let on = by_memory == memory;
            div()
                .id(id)
                .rounded_md_tw()
                .px_1p5()
                .py(px(2.))
                .cursor_pointer()
                .bg(if on {
                    t.accent_muted
                } else {
                    gpui::transparent_black()
                })
                .text_color(if on { t.text } else { t.text_muted })
                .hover(|d| d.text_color(t.text))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let now = &mut this.server(&s).now;
                    now.by_memory = memory;
                    now.sort();
                    cx.notify();
                }))
                .child(label)
        };
        let head = div()
            .flex()
            .items_center()
            .justify_between()
            .text_xs_tw()
            .child(
                div()
                    .text_sm_tw()
                    .medium()
                    .text_color(t.text)
                    .child("What runs"),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(sort("now-by-cpu", "Processor", false))
                    .child(sort("now-by-memory", "Memory", true)),
            );

        let mut titles = now.order.clone();
        // New ones wait at the end while the pointer holds the list still.
        for app in &reading.apps {
            if !titles.contains(&app.title) {
                titles.push(app.title.clone());
            }
        }
        let total = titles.len();
        let shown = if now.all { total } else { SHOWN };
        let mut rows = div().id("server-programs").flex().flex_col();
        for (i, title) in titles.iter().take(shown).enumerate() {
            let Some(app) = reading.apps.iter().find(|a| a.title == *title) else {
                continue;
            };
            let cpu = now.smooth.get(title).copied().unwrap_or(app.cpu);
            let open = now.opened.as_ref() == Some(title);
            let ending = app
                .processes
                .iter()
                .all(|p| now.stopping.contains_key(&(p.pid, p.start)));
            let share = if by_memory {
                app.memory as f32 * 100. / most as f32
            } else {
                cpu
            };
            let (s, name) = (sid.to_string(), title.clone());
            let row = div()
                .id(("now-app", i))
                .flex()
                .items_center()
                .gap_2()
                .rounded_md_tw()
                .px_2()
                .h(px(30.))
                .cursor_pointer()
                .text_xs_tw()
                .when(open, |d| d.bg(t.bg_card))
                .hover(|d| d.bg(t.bg_card_hover))
                .on_click(cx.listener(move |this, _, _, cx| this.now_open(&s, name.clone(), cx)))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .child(
                            div()
                                .truncate()
                                .text_color(if ending { t.text_muted } else { t.text })
                                .child(title.clone()),
                        )
                        .when(app.processes.len() > 1, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_color(t.text_muted)
                                    .child(format!("×{}", app.processes.len())),
                            )
                        })
                        .when(ending, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_color(t.host_orange)
                                    .child("stopping…"),
                            )
                        }),
                )
                .child(div().w(px(44.)).flex_none().child(chart::bar(
                    share,
                    t.host_blue,
                    t.bg_card_hover,
                )))
                .child(number(percent(cpu), 38., !by_memory, &t))
                .child(number(format_size(app.memory), 58., by_memory, &t));
            rows = rows.child(row);
            if open {
                rows = rows.child(self.render_program(sid, app, cx));
            }
        }
        let s = sid.to_string();
        let rows = rows.on_hover(cx.listener(move |this, over: &bool, _, _| {
            let now = &mut this.server(&s).now;
            now.hovered = *over;
            if !over {
                now.sort();
            }
        }));
        let s = sid.to_string();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(head)
            .child(rows)
            .when(total > SHOWN, |d| {
                let label = if shown < total {
                    format!("and {} more", total - SHOWN)
                } else {
                    "Show fewer".into()
                };
                d.child(
                    div()
                        .id("now-more")
                        .px_2()
                        .py_1()
                        .cursor_pointer()
                        .text_xs_tw()
                        .text_color(t.text_muted)
                        .hover(|d| d.text_color(t.text))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let now = &mut this.server(&s).now;
                            now.all = !now.all;
                            cx.notify();
                        }))
                        .child(label),
                )
            })
            .into_any_element()
    }

    /// The details of a program, and what can be done about it.
    fn render_program(&self, sid: &str, app: &Program, cx: &Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let Some(now) = self.server_panel.servers.get(sid).map(|s| &s.now) else {
            return div().into_any_element();
        };
        let keys: Vec<Key> = app.processes.iter().map(|p| (p.pid, p.start)).collect();
        let oldest = app.processes.iter().min_by_key(|p| p.start);
        let origin = oldest.and_then(|p| now.origins.get(&(p.pid, p.start)));
        let service = origin.and_then(|o| o.service.clone());
        let itself = keys.iter().any(|(pid, _)| *pid == 1);
        // Some don't react to being asked.
        let stubborn: Vec<Key> = keys
            .iter()
            .filter(|key| {
                now.stopping
                    .get(key)
                    .is_some_and(|at| at.elapsed() > PATIENCE)
            })
            .copied()
            .collect();

        let mut facts = Vec::new();
        if let Some(p) = oldest {
            let whose = Some(&p.user).filter(|user| !user.is_empty());
            facts.extend(whose.map(|user| format!("Runs as {user}")));
            facts.extend(p.age.map(|age| format!("started {} ago", lasting(age))));
        }
        let mut place = Vec::new();
        if let Some(service) = &service {
            place.push(format!("Started by the service {service}"));
        }
        if let Some(origin) = origin {
            if origin.in_container {
                place.push("In a container".into());
            }
            place.extend(origin.folder.iter().map(|f| format!("in {f}")));
        }
        let muted = |text: String| div().text_color(t.text_muted).child(text);

        let mut body = div()
            .id("now-details")
            .flex()
            .flex_col()
            .gap_2()
            .rounded_md_tw()
            .bg(t.bg_card)
            .mb_1()
            .px_2()
            .pt_1()
            .pb_2()
            .text_xs_tw();
        if let [one] = app.processes.as_slice() {
            body = body.child(
                div()
                    .mono()
                    .max_h(px(72.))
                    .overflow_hidden()
                    .text_color(t.text_secondary)
                    .child(one.command.clone()),
            );
            facts.push(format!("number {}", one.pid));
        }
        body = body.child(muted(facts.join(" · ")));
        if !place.is_empty() {
            body = body.child(muted(place.join(" ")));
        }
        if app.processes.len() > 1 {
            let mut list = div().flex().flex_col();
            let same = same_words(app.processes.iter().map(|p| p.command.as_str()));
            for p in app.processes.iter().take(8) {
                let own: Vec<&str> = p.command.split_whitespace().skip(same).collect();
                let own = if own.is_empty() {
                    p.user.clone()
                } else {
                    own.join(" ")
                };
                let key = (p.pid, p.start);
                let (s, title) = (sid.to_string(), app.title.clone());
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(px(24.))
                        .child(
                            div()
                                .w(px(56.))
                                .flex_none()
                                .text_color(t.text_muted)
                                .child(p.pid.to_string()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(t.text_secondary)
                                .child(own),
                        )
                        .child(number(percent(p.cpu), 38., false, &t))
                        .child(number(format_size(p.memory), 58., false, &t))
                        .when(!itself, |d| {
                            d.child(
                                div()
                                    .id(("now-stop-one", p.pid as usize))
                                    .flex_none()
                                    .rounded_md_tw()
                                    .p(px(2.))
                                    .cursor_pointer()
                                    .text_color(t.text_muted)
                                    .hover(|d| d.bg(t.bg_card_hover).text_color(t.danger))
                                    .tooltip(crate::ui::tooltip::text("Stop this one"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.now_ask_stop(&s, title.clone(), vec![key], false, cx)
                                    }))
                                    .child(icon(IconName::X).size(13.)),
                            )
                        }),
                );
            }
            if app.processes.len() > 8 {
                list = list.child(muted(format!("and {} more", app.processes.len() - 8)));
            }
            body = body.child(list);
        }
        if itself {
            return body
                .child(muted("This is the system itself.".into()))
                .into_any_element();
        }

        let mut buttons = div().flex().flex_wrap().gap_2();
        let (s, title) = (sid.to_string(), app.title.clone());
        if stubborn.is_empty() {
            let label = match keys.len() {
                1 => "Stop".to_string(),
                n => format!("Stop all {n}"),
            };
            buttons = buttons.child(button("now-stop").danger().bar().label(label).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.now_ask_stop(&s, title.clone(), keys.clone(), false, cx)
                }),
            ));
        } else {
            body = body.child(
                div()
                    .text_color(t.host_orange)
                    .child("It was asked to stop and still runs."),
            );
            buttons = buttons.child(
                button("now-force")
                    .danger()
                    .bar()
                    .label("Stop by force")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.now_ask_stop(&s, title.clone(), stubborn.clone(), true, cx)
                    })),
            );
        }
        if let Some(service) = service {
            let (s, name) = (sid.to_string(), service.clone());
            buttons = buttons.child(
                button("now-restart")
                    .secondary()
                    .bar()
                    .label(format!("Restart {service}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.server_ask_service(&s, name.clone(), ServiceAction::Restart, cx)
                    })),
            );
        }
        body.child(buttons).into_any_element()
    }
}

/// How many words all the commands start with, so that rows can show what
/// is different about them.
fn same_words<'a>(commands: impl Iterator<Item = &'a str>) -> usize {
    let commands: Vec<Vec<&str>> = commands.map(|c| c.split_whitespace().collect()).collect();
    let Some(first) = commands.first() else {
        return 0;
    };
    let same = |i: &usize| commands.iter().all(|c| c.get(*i) == first.get(*i));
    (0..first.len()).take_while(same).count()
}

/// Green while there is room, orange when it gets tight, red when it is.
fn level(percent: f32, t: &crate::theme::Tokens) -> gpui::Hsla {
    match percent {
        p if p >= 92. => t.host_red,
        p if p >= 80. => t.host_orange,
        _ => t.host_green,
    }
}

fn card(label: &str, value: String, detail: String, t: &crate::theme::Tokens) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .rounded_lg_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_card)
        .px_3()
        .pt_2()
        .pb_1()
        .child(
            div()
                .truncate()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(label.to_string()),
        )
        .child(
            div()
                .truncate()
                .text_lg_tw()
                .semibold()
                .text_color(t.text)
                .child(value),
        )
        .child(
            div()
                .truncate()
                .text_xs_tw()
                .text_color(t.text_secondary)
                .child(detail),
        )
}

/// A number in a column of them.
fn number(text: String, width: f32, strong: bool, t: &crate::theme::Tokens) -> gpui::Div {
    div()
        .w(px(width))
        .flex_none()
        .text_right()
        .text_color(if strong { t.text } else { t.text_muted })
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_how_long_in_words() {
        assert_eq!(lasting(12.9), "12 s");
        assert_eq!(lasting(600.), "10 min");
        assert_eq!(lasting(26. * 3600.), "26 h");
        assert_eq!(lasting(3. * 86_400. + 5.), "3 days");
    }

    #[test]
    fn rows_show_what_is_different() {
        let of = |commands: &[&str]| same_words(commands.iter().copied());
        assert_eq!(
            of(&["python3 -m http.server 80", "python3 -m http.server 81"]),
            3
        );
        assert_eq!(of(&["nginx: master", "nginx: worker"]), 1);
        assert_eq!(of(&["sleep 5", "sleep 5"]), 2);
        assert_eq!(of(&["sleep", "sleep 5"]), 1);
    }

    #[test]
    fn small_shares_keep_a_decimal() {
        assert_eq!(percent(0.), "0%");
        assert_eq!(percent(0.4), "0.4%");
        assert_eq!(percent(42.3), "42%");
    }
}
