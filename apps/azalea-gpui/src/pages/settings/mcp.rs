//! McpSettingsSection.tsx.

use std::time::Duration;

use chrono::{Local, TimeZone};
use gpui::{
    div, prelude::*, AnyElement, ClipboardItem, Context, Entity, IntoElement, Task, Window,
};
use gpui_component::input::{InputEvent, InputState};

use crate::api::{self, McpPrefs, McpStatus};
use crate::app::AppState;
use crate::bridge;
use crate::theme::ActiveAz;
use crate::ui::controls::{button, setting_toggle};
use crate::ui::field::{bare_input, input_slot, set_value, value};
use crate::ui::overlay::Confirm;
use crate::ui::style::{r, Tw};

const REFRESH: Duration = Duration::from_millis(3000);

#[derive(Default)]
pub struct McpUi {
    status: Option<McpStatus>,
    error: Option<String>,
    saving: bool,
    show_token: bool,
    copied: Option<(&'static str, u64)>,
    copy_seq: u64,
    port: Option<Entity<InputState>>,
    port_draft: Option<String>,
    connecting: bool,
    connect_note: Option<String>,
    poll: Option<Task<()>>,
}

fn clean(err: String) -> String {
    err.strip_prefix("Error:")
        .map(|s| s.trim_start().to_string())
        .unwrap_or(err)
}

fn clock(seconds: i64) -> String {
    Local
        .timestamp_opt(seconds, 0)
        .single()
        .map(|d| d.format("%I:%M:%S %p").to_string())
        .unwrap_or_default()
}

fn claude_code_command(url: &str, token: &str) -> String {
    format!(
        "claude mcp add --transport http azalea {url} --header \"Authorization: Bearer {token}\""
    )
}

fn json_config(url: &str, token: &str) -> String {
    let v = serde_json::json!({
        "mcpServers": { "azalea": { "type": "http", "url": url, "headers": { "Authorization": format!("Bearer {token}") } } }
    });
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

impl AppState {
    /// The mount effect: load now, then every 3s while the tab shows.
    pub(super) fn mcp_section_shown(&mut self, cx: &mut Context<Self>) {
        if self.pages.settings.mcp.poll.is_some() {
            return;
        }
        self.mcp_load(cx);
        self.pages.settings.mcp.poll = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(REFRESH).await;
            if this.update(cx, |this, cx| this.mcp_load(cx)).is_err() {
                break;
            }
        }));
    }

    pub(super) fn mcp_stop_poll(&mut self) {
        self.pages.settings.mcp.poll = None;
    }

    fn mcp_load(&mut self, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        self.pages.settings.mcp.status = Some(api::mcp_status(&core));
        cx.notify();
    }

    fn mcp_apply(&mut self, result: Result<McpStatus, String>, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.mcp;
        match result {
            Ok(s) => ui.status = Some(s),
            Err(e) => ui.error = Some(clean(e)),
        }
        ui.saving = false;
        cx.notify();
    }

    fn mcp_patch(&mut self, f: impl FnOnce(&mut McpPrefs), cx: &mut Context<Self>) {
        let Some(status) = &self.pages.settings.mcp.status else {
            return;
        };
        let mut prefs = status.prefs.clone();
        f(&mut prefs);
        let ui = &mut self.pages.settings.mcp;
        ui.saving = true;
        ui.error = None;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move { api::mcp_set_prefs(&core, prefs) }).await;
            let _ = this.update(cx, |this, cx| this.mcp_apply(result, cx));
        })
        .detach();
    }

    fn mcp_copy(&mut self, label: &'static str, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let ui = &mut self.pages.settings.mcp;
        ui.copy_seq += 1;
        let seq = ui.copy_seq;
        ui.copied = Some((label, seq));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1800))
                .await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.settings.mcp;
                if ui.copied.is_some_and(|(_, s)| s == seq) {
                    ui.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn mcp_commit_port(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.pages.settings.mcp.port_draft.take() else {
            return;
        };
        let current = self
            .pages
            .settings
            .mcp
            .status
            .as_ref()
            .map(|s| s.prefs.port);
        match draft.parse::<u32>() {
            Ok(port) if (1024..=65535).contains(&port) => {
                if Some(port as u16) != current {
                    self.mcp_patch(|p| p.port = port as u16, cx);
                } else {
                    cx.notify();
                }
            }
            _ => {
                self.pages.settings.mcp.error = Some("Pick a port between 1024 and 65535.".into());
                cx.notify();
            }
        }
    }

    fn mcp_connect(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.mcp;
        ui.connecting = true;
        ui.connect_note = None;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result =
                bridge::run(async move { api::mcp_connect_claude_code(&core).await }).await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.settings.mcp;
                match result {
                    Ok(note) => ui.connect_note = Some(note),
                    Err(e) => ui.error = Some(clean(e)),
                }
                ui.connecting = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn mcp_regenerate(&mut self, cx: &mut Context<Self>) {
        self.confirm(
            Confirm::new(
                "Create a new token?",
                "Every connected AI tool stops working until you give it the new token.",
            )
            .confirm_label("Create token")
            .danger(),
            |this, _, cx| {
                this.pages.settings.mcp.saving = true;
                cx.notify();
                let core = bridge::core(cx);
                cx.spawn(async move |this, cx| {
                    let result = bridge::run(async move { api::mcp_regenerate_token(&core) }).await;
                    let _ = this.update(cx, |this, cx| this.mcp_apply(result, cx));
                })
                .detach();
            },
            cx,
        );
    }
}

pub(super) fn render(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    state.mcp_section_shown(cx);
    let ui = &state.pages.settings.mcp;
    let Some(status) = ui.status.clone() else {
        return match &ui.error {
            Some(e) => div()
                .text_xs_tw()
                .text_color(t.danger)
                .child(format!("Could not read the AI tools setting: {e}"))
                .into_any_element(),
            None => div().into_any_element(),
        };
    };
    let prefs = status.prefs.clone();
    let saving = ui.saving;
    let problem = ui.error.clone().or(status.last_error.clone());

    let entity = cx.entity();
    let toggle = |id: &'static str,
                  label: &'static str,
                  desc: &'static str,
                  on: bool,
                  set: fn(&mut McpPrefs, bool)| {
        let view = entity.clone();
        setting_toggle(id, label, on)
            .description(desc)
            .disabled(saving)
            .on_change(move |v, _, cx| {
                view.update(cx, |this, cx| this.mcp_patch(|p| set(p, v), cx));
            })
    };

    let mut out = div().flex().flex_col().gap_4().child(toggle(
        "mcp-enabled",
        "Let AI tools use Azalea",
        "Starts a server on this computer that Claude Code, Codex, Cursor and other MCP clients can connect to. Nothing outside this machine can reach it, and every client needs the access token.",
        prefs.enabled,
        |p, v| p.enabled = v,
    ));
    if let Some(p) = problem {
        out = out.child(div().text_xs_tw().text_color(t.danger).child(p));
    }
    if !prefs.enabled {
        return out.into_any_element();
    }

    let mut card = div()
        .flex()
        .flex_col()
        .gap_3()
        .rounded_xl_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_card)
        .p_4()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_sm_tw()
                .medium()
                .text_color(t.text)
                .child(div().size_2().rounded_full().bg(if status.running {
                    t.accent
                } else {
                    t.danger
                }))
                .child(if status.running {
                    "Running"
                } else {
                    "Not running"
                }),
        );
    if let (Some(url), Some(token)) = (status.url.clone(), status.token.clone()) {
        let field = |label: &'static str, v: String| {
            div()
                .min_w_0()
                .child(div().text_xs_tw().text_color(t.text_muted).child(label))
                .child(
                    div()
                        .mt(r(0.125))
                        .font_family("JetBrains Mono")
                        .text_xs_tw()
                        .text_color(t.text)
                        .child(v),
                )
        };
        let copied = ui.copied.map(|(l, _)| l);
        let (u1, t1, u2, t2) = (url.clone(), token.clone(), url.clone(), token.clone());
        card = card
            .child(field("Address", url.clone()))
            .child(field(
                "Access token",
                if ui.show_token {
                    token.clone()
                } else {
                    "•".repeat(24)
                },
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button("mcp-connect")
                            .sm()
                            .disabled(ui.connecting)
                            .label(if ui.connecting {
                                "Connecting…"
                            } else {
                                "Connect to Claude Code"
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.mcp_connect(cx))),
                    )
                    .child(
                        button("mcp-copy-claude")
                            .sm()
                            .secondary()
                            .label(if copied == Some("claude") {
                                "Copied"
                            } else {
                                "Copy Claude Code command"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.mcp_copy("claude", claude_code_command(&u1, &t1), cx)
                            })),
                    )
                    .child(
                        button("mcp-copy-json")
                            .sm()
                            .secondary()
                            .label(if copied == Some("json") {
                                "Copied"
                            } else {
                                "Copy JSON config"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.mcp_copy("json", json_config(&u2, &t2), cx)
                            })),
                    )
                    .child(
                        button("mcp-show-token")
                            .sm()
                            .ghost()
                            .label(if ui.show_token {
                                "Hide token"
                            } else {
                                "Show token"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pages.settings.mcp.show_token =
                                    !this.pages.settings.mcp.show_token;
                                cx.notify();
                            })),
                    )
                    .child(
                        button("mcp-new-token")
                            .sm()
                            .ghost()
                            .label("New token")
                            .on_click(cx.listener(|this, _, _, cx| this.mcp_regenerate(cx))),
                    ),
            );
    }
    if let Some(note) = ui.connect_note.clone() {
        card = card.child(div().text_xs_tw().text_color(t.text_secondary).child(note));
    }

    // Port: a draft while typing, committed on blur or Enter.
    let port_text = ui
        .port_draft
        .clone()
        .unwrap_or_else(|| prefs.port.to_string());
    let port = state
        .pages
        .settings
        .mcp
        .port
        .get_or_insert_with(|| {
            let s = cx.new(|cx| InputState::new(window, cx).default_value(prefs.port.to_string()));
            cx.subscribe(
                &s,
                |this: &mut AppState, state, ev: &InputEvent, cx| match ev {
                    InputEvent::Change => {
                        let raw = state.read(cx).value().to_string();
                        let digits: String =
                            raw.chars().filter(|c| c.is_ascii_digit()).take(5).collect();
                        this.pages.settings.mcp.port_draft = Some(digits);
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => this.mcp_commit_port(cx),
                    _ => {}
                },
            )
            .detach();
            s
        })
        .clone();
    if value(&port, cx) != port_text {
        set_value(&port, port_text, window, cx);
    }
    card = card.child(
        div()
            .flex()
            .items_center()
            .gap_3()
            .text_xs_tw()
            .text_color(t.text_muted)
            .child("Port")
            .child(
                div()
                    .w_24()
                    .rounded_lg_tw()
                    .border_1()
                    .bg(t.bg_input)
                    .border_color(t.border_subtle)
                    .text_color(t.text)
                    .text_sm_tw()
                    .px_3()
                    .py(r(0.375))
                    .child(input_slot(bare_input(&port, false))),
            ),
    );
    out = out.child(card);

    out = out
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_sm_tw().medium().text_color(t.text).child("What they can do"))
                .child(div().text_xs_tw().line_height(r(0.75 * 1.625)).text_color(t.text_muted).child(
                    "Reading is always allowed: hosts, groups, snippets, and the public half of your keys. Private keys and passwords are never sent. Everything below is off until you turn it on.",
                )),
        )
        .child(toggle(
            "mcp-keys",
            "SSH keys",
            "Create keys, delete keys, and add a key to a server's authorized_keys.",
            prefs.allow_keys,
            |p, v| p.allow_keys = v,
        ))
        .child(toggle("mcp-hosts", "Hosts", "Add, edit and remove saved hosts.", prefs.allow_hosts, |p, v| {
            p.allow_hosts = v
        }))
        .child(toggle(
            "mcp-exec",
            "Run commands",
            "Run shell commands on a host. Only works for hosts whose server key you already trusted.",
            prefs.allow_exec,
            |p, v| p.allow_exec = v,
        ))
        .child(toggle("mcp-files", "Files", "List, read and write files on a host over SFTP.", prefs.allow_files, |p, v| {
            p.allow_files = v
        }))
        .child(toggle(
            "mcp-confirm",
            "Ask me before changes",
            "A dialog in Azalea shows each command, file write and key install, and waits for you. Deleting a key or host always asks.",
            prefs.confirm_actions,
            |p, v| p.confirm_actions = v,
        ));
    if !prefs.confirm_actions && (prefs.allow_exec || prefs.allow_files) {
        out = out.child(div().text_xs_tw().line_height(r(0.75 * 1.625)).text_color(t.danger).child(
            "With the dialog off, a connected AI tool can run commands and overwrite files on your servers without asking you first.",
        ));
    }

    let mut activity = div().flex().flex_col().gap_2().child(
        div()
            .text_sm_tw()
            .medium()
            .text_color(t.text)
            .child("Recent activity"),
    );
    if status.activity.is_empty() {
        activity = activity.child(
            div()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child("Nothing yet."),
        );
    } else {
        let mut list = div().flex().flex_col().gap_1();
        for item in status.activity.iter().take(8) {
            let label = match item.outcome.as_str() {
                "ok" => "Done",
                "error" => "Failed",
                "blocked" => "Switch off",
                _ => "Declined",
            };
            let mut row = div()
                .flex()
                .flex_wrap()
                .items_baseline()
                .gap_x_3()
                .text_xs_tw()
                .text_color(t.text_secondary)
                .child(div().text_color(t.text_muted).child(clock(item.at)))
                .child(div().font_family("JetBrains Mono").child(item.tool.clone()));
            if let Some(target) = &item.target {
                row = row.child(div().child(target.clone()));
            }
            row = row.child(
                div()
                    .text_color(if item.outcome == "ok" {
                        t.text_muted
                    } else {
                        t.danger
                    })
                    .child(label),
            );
            list = list.child(row);
        }
        activity = activity.child(list);
    }
    out.child(activity).into_any_element()
}
