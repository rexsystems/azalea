//! KeysPage.tsx: the Keychain.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    div, prelude::*, px, AnyElement, ClipboardItem, Context, ElementId, IntoElement, SharedString,
    Window,
};

use crate::api::{self, Host, SshKeyRecord};
use crate::app::AppState;
use crate::bridge;
use crate::theme::{css, ActiveAz};
use crate::ui::controls::button;
use crate::ui::field::{keyed_input, text_field, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::overlay::{confirm_dialog, Confirm};
use crate::ui::scroll::vscroll;
use crate::ui::select::{opt, select};
use crate::ui::select_host::{select_host_dialog, SelectHostProps};
use crate::ui::style::{r, Tw};

#[derive(Default)]
pub struct KeysUi {
    algorithm: Option<String>,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
    pending_import: Option<(String, String)>,
    copied_id: Option<String>,
    install_key_id: Option<String>,
    install_busy: bool,
    install_result: Option<(bool, String)>,
    export_private_target: Option<SshKeyRecord>,
    export_menu_id: Option<String>,
    export_menu_up: bool,
}

const ALGORITHMS: &[(&str, &str)] = &[
    ("ed25519", "Ed25519 (recommended)"),
    ("rsa", "RSA 4096"),
    ("rsa-3072", "RSA 3072"),
    ("rsa-2048", "RSA 2048"),
    ("ecdsa-p256", "ECDSA P-256"),
    ("ecdsa-p384", "ECDSA P-384"),
    ("ecdsa-p521", "ECDSA P-521"),
];

pub fn format_key_type(t: &str) -> String {
    match t {
        "ed25519" => "Ed25519".into(),
        "rsa" => "RSA".into(),
        "ecdsa-nistp256" => "ECDSA P-256".into(),
        "ecdsa-nistp384" => "ECDSA P-384".into(),
        "ecdsa-nistp521" => "ECDSA P-521".into(),
        "dsa" => "DSA".into(),
        other => other.into(),
    }
}

fn short_fingerprint(fp: &str) -> String {
    let lower = fp.to_lowercase();
    let clean = if lower.starts_with("sha256:") {
        &fp[7..]
    } else {
        fp
    }
    .trim();
    let chars: Vec<char> = clean.chars().collect();
    if chars.len() <= 20 {
        return fp.to_string();
    }
    format!(
        "{}…{}",
        chars[..10].iter().collect::<String>(),
        chars[chars.len() - 8..].iter().collect::<String>()
    )
}

fn format_public_key_export(key: &SshKeyRecord) -> String {
    let name = key.name.trim();
    let comment = format!(
        "{} through Azalea",
        if name.is_empty() { "key" } else { name }
    );
    let line = key
        .public_key
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .unwrap_or(key.public_key.trim())
        .to_string();
    let parts: Vec<&str> = line.split_whitespace().collect();
    let keyed = if parts.len() >= 2 {
        format!("{} {} {comment}", parts[0], parts[1])
    } else {
        format!("{line} {comment}")
    };
    format!("# {comment}\n{keyed}\n")
}

fn safe_file_name(name: &str) -> String {
    let mut out = String::new();
    let mut in_bad = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-' {
            out.push(c);
            in_bad = false;
        } else if !in_bad {
            out.push('_');
            in_bad = true;
        }
    }
    out
}

impl AppState {
    fn keys_generate(&mut self, name_input: String, cx: &mut Context<Self>) {
        let name = if name_input.trim().is_empty() {
            "My Key".to_string()
        } else {
            name_input.trim().to_string()
        };
        let algorithm = self
            .pages
            .keys
            .algorithm
            .clone()
            .unwrap_or_else(|| "ed25519".into());
        let ui = &mut self.pages.keys;
        ui.busy = true;
        ui.error = None;
        ui.notice = None;
        let core = bridge::core(cx);
        match api::generate_key(&core, name, Some(algorithm.clone())) {
            Ok(_) => {
                self.pages.keys_clear_name = true;
                let label = ALGORITHMS
                    .iter()
                    .find(|(v, _)| *v == algorithm)
                    .map(|(_, l)| *l)
                    .unwrap_or(&algorithm);
                self.pages.keys.notice = Some(format!("Generated {label} key."));
                self.refresh_keys(cx);
            }
            Err(e) => self.pages.keys.error = Some(e),
        }
        self.pages.keys.busy = false;
        cx.notify();
    }

    fn keys_finish_import(
        &mut self,
        name: String,
        pem: String,
        phrase: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let ui = &mut self.pages.keys;
        ui.busy = true;
        ui.error = None;
        ui.notice = None;
        let core = bridge::core(cx);
        match api::import_key(&core, name.clone(), pem.clone(), phrase) {
            Ok(_) => {
                self.pages.keys_clear_name = true;
                self.pages.keys.pending_import = None;
                self.pages.keys_clear_passphrase = true;
                self.pages.keys.notice = Some("Key imported.".into());
                self.refresh_keys(cx);
            }
            Err(e) => {
                if e.contains("KEY_NEEDS_PASSPHRASE") {
                    self.pages.keys.pending_import = Some((name, pem));
                    self.pages.keys.error = None;
                    self.pages.keys_focus_passphrase = true;
                } else {
                    self.pages.keys.error = Some(e);
                }
            }
        }
        self.pages.keys.busy = false;
        cx.notify();
    }

    fn keys_import_file(&mut self, name_input: String, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let picked =
                bridge::run({
                    let core = core.clone();
                    async move {
                        api::pick_text_file(&core, vec![api::filter("Private key", &["*"])]).await
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| match picked {
                Err(e) => {
                    this.pages.keys.error = Some(e);
                    cx.notify();
                }
                Ok(None) => {}
                Ok(Some(file)) => {
                    let name = if name_input.trim().is_empty() {
                        crate::util::filename_to_key_name(&file.path)
                    } else {
                        name_input.trim().to_string()
                    };
                    this.keys_finish_import(name, file.contents, None, cx);
                }
            });
        })
        .detach();
    }

    fn keys_copy_public(&mut self, key: &SshKeyRecord, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(format!(
            "{}\n",
            key.public_key.trim()
        )));
        self.pages.keys.copied_id = Some(key.id.clone());
        let id = key.id.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.pages.keys.copied_id.as_deref() == Some(id.as_str()) {
                    this.pages.keys.copied_id = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn keys_export_public(&mut self, key: SshKeyRecord, cx: &mut Context<Self>) {
        self.pages.keys.busy = true;
        self.pages.keys.error = None;
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let name = format!("{}.pub", safe_file_name(&key.name));
            let contents = format_public_key_export(&key);
            let res = bridge::run(async move {
                api::save_text_file(
                    &core,
                    name,
                    vec![api::filter("Public key", &["pub"])],
                    contents,
                )
                .await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(Some(path)) => {
                        this.pages.keys.notice = Some(format!("Saved public key to {path}"))
                    }
                    Ok(None) => {}
                    Err(e) => this.pages.keys.error = Some(e),
                }
                this.pages.keys.busy = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn keys_export_private(&mut self, key: SshKeyRecord, cx: &mut Context<Self>) {
        self.pages.keys.busy = true;
        self.pages.keys.error = None;
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let id = key.id.clone();
            let name = safe_file_name(&key.name);
            let res = bridge::run(async move {
                let pem = api::export_private_key(&core, id).await?;
                let pem = if pem.ends_with('\n') {
                    pem
                } else {
                    format!("{pem}\n")
                };
                api::save_text_file(
                    &core,
                    name,
                    vec![api::filter("Private key", &["pem", "key", ""])],
                    pem,
                )
                .await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(Some(path)) => {
                        this.pages.keys.notice = Some(format!("Saved private key to {path}"))
                    }
                    Ok(None) => {}
                    Err(e) => this.pages.keys.error = Some(e),
                }
                this.pages.keys.busy = false;
                this.pages.keys.export_private_target = None;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn keys_install_to_host(&mut self, host: Host, cx: &mut Context<Self>) {
        let ui = &mut self.pages.keys;
        let Some(key_id) = ui.install_key_id.clone() else {
            return;
        };
        if ui.install_busy {
            return;
        }
        ui.install_busy = true;
        ui.install_result = None;
        ui.error = None;
        ui.notice = None;
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let res =
                bridge::run(async move { api::install_public_key(&core, key_id, host.id).await })
                    .await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.keys;
                match res {
                    Ok(r) => {
                        ui.install_result = Some((true, r.message.clone()));
                        ui.notice = Some(r.message);
                    }
                    Err(e) => {
                        let msg = e.strip_prefix("Error: ").unwrap_or(&e).to_string();
                        ui.install_result = Some((false, msg.clone()));
                        ui.error = Some(msg);
                    }
                }
                ui.install_busy = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn keys_delete(&mut self, id: String, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        if let Err(e) = api::delete_key(&core, id) {
            self.pages.keys.error = Some(e);
        }
        self.refresh_keys(cx);
        self.refresh_hosts(cx);
        cx.notify();
    }
}

pub fn render(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let keys = state.keys.clone();
    let name_input = keyed_input("keys-name", window, cx, |s| {
        s.placeholder("My Laptop, or leave empty to use the filename")
    });
    let pass_input = keyed_input("keys-passphrase", window, cx, |s| {
        s.placeholder("Passphrase").masked(true)
    });
    if std::mem::take(&mut state.pages.keys_clear_name) {
        name_input.update(cx, |s, cx| s.set_value("", window, cx));
    }
    if std::mem::take(&mut state.pages.keys_clear_passphrase) {
        pass_input.update(cx, |s, cx| s.set_value("", window, cx));
    }
    if std::mem::take(&mut state.pages.keys_focus_passphrase) {
        crate::ui::field::focus(&pass_input, window, cx);
    }
    let ui = &state.pages.keys;
    let busy = ui.busy;
    let has_hosts = !state.hosts.is_empty();
    let algorithm = ui.algorithm.clone().unwrap_or_else(|| "ed25519".into());

    // Key rows.
    let list: AnyElement = if keys.is_empty() {
        div()
            .rounded_xl_tw()
            .border_1()
            .border_dashed()
            .border_color(t.border_subtle)
            .px_4()
            .py_8()
            .text_center()
            .text_sm_tw()
            .text_color(t.text_muted)
            .child("Generate a key below, or import OpenSSH, PEM, SEC1, or PuTTY (.ppk).")
            .into_any_element()
    } else {
        let rows = keys.iter().enumerate().map(|(index, key)| {
            let copied = ui.copied_id.as_deref() == Some(key.id.as_str());
            let menu_open = ui.export_menu_id.as_deref() == Some(key.id.as_str());
            let action = |id: String, danger: bool| {
                let mut d = div()
                    .id(ElementId::Name(id.into()))
                    .flex()
                    .min_w_0()
                    .items_center()
                    .justify_center()
                    .gap(r(0.35))
                    .px(r(0.6))
                    .py(r(0.4))
                    .rounded(r(0.4375))
                    .text_size(r(0.8125))
                    .line_height(r(0.8125 * 1.2))
                    .medium()
                    .text_color(if danger {
                        t.text_muted
                    } else {
                        t.text_secondary
                    });
                if busy {
                    d = d.opacity(0.45);
                } else if danger {
                    d = d
                        .cursor_pointer()
                        .hover(|s| s.bg(css("rgba(248, 113, 113, 0.1)")).text_color(t.danger));
                } else {
                    d = d
                        .cursor_pointer()
                        .hover(move |s| s.bg(t.bg_card_hover).text_color(t.text));
                }
                d
            };
            let k1 = key.clone();
            let k2 = key.clone();
            let k3 = key.clone();
            let kid = key.id.clone();
            let kid_install = key.id.clone();
            let kid_del = key.id.clone();

            let mut export = div().relative().min_w_0().child(
                action(format!("key-export-{}", key.id), false)
                    .child(icon(IconName::FileKey2).size(14.))
                    .child(div().truncate().child("Export"))
                    .child(icon(IconName::ChevronDown).size(12.))
                    .when(!busy, |d| {
                        d.on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                            let ui = &mut this.pages.keys;
                            if ui.export_menu_id.as_deref() == Some(kid.as_str()) {
                                ui.export_menu_id = None;
                            } else {
                                let y = ev.position().y;
                                let below = window.viewport_size().height - y - px(8.);
                                let above = y - px(8.);
                                ui.export_menu_up = !(below >= px(96.) || below >= above);
                                ui.export_menu_id = Some(kid.clone());
                            }
                            cx.notify();
                        }))
                    }),
            );
            if menu_open {
                let item = |id: &str, danger: bool| {
                    div()
                        .id(ElementId::Name(id.to_string().into()))
                        .flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .px(r(0.65))
                        .py_2()
                        .rounded(r(0.4375))
                        .text_size(r(0.8125))
                        .medium()
                        .cursor_pointer()
                        .text_color(if danger { t.danger } else { t.text_secondary })
                        .when(danger, |d| {
                            d.hover(|s| s.bg(css("rgba(248, 113, 113, 0.1)")))
                        })
                        .when(!danger, |d| {
                            d.hover(move |s| s.bg(t.bg_card_hover).text_color(t.text))
                        })
                };
                let mut dd = div()
                    .id("key-export-dropdown")
                    .occlude()
                    .absolute()
                    .right_0()
                    .min_w(r(11.5))
                    .overflow_hidden()
                    .rounded(r(0.5))
                    .border_1()
                    .border_color(t.border_subtle)
                    .bg(t.bg_panel)
                    .shadow(crate::ui::overlay::shadow_xl(cx))
                    .p_1()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.pages.keys.export_menu_id = None;
                        cx.notify();
                    }))
                    .child(
                        item("key-export-pub", false)
                            .child(icon(IconName::FileKey2).size(14.))
                            .child("Public key (.pub)")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pages.keys.export_menu_id = None;
                                this.keys_export_public(k2.clone(), cx);
                            })),
                    )
                    .child(
                        item("key-export-priv", true)
                            .child(icon(IconName::KeyRound).size(14.))
                            .child("Private key")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pages.keys.export_menu_id = None;
                                this.pages.keys.export_private_target = Some(k3.clone());
                                cx.notify();
                            })),
                    );
                dd = if ui.export_menu_up {
                    dd.bottom(r(2.125))
                } else {
                    dd.top(r(2.125))
                };
                export = export.child(gpui::deferred(dd).with_priority(1));
            }

            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_4()
                .gap_y_2()
                .px_3p5()
                .py_3()
                .when(index > 0, |d| d.border_t_1().border_color(t.border_subtle))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size_8()
                        .rounded_lg_tw()
                        .bg(t.bg_card)
                        .text_color(t.text_secondary)
                        .child(icon(IconName::KeyRound).size(16.)),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex_basis(r(12.))
                        .child(
                            div()
                                .truncate()
                                .text_sm_tw()
                                .medium()
                                .text_color(t.text)
                                .child(key.name.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .mono()
                                .text_xs_tw()
                                .text_color(t.text_muted)
                                .child(format!(
                                    "{} · {}",
                                    format_key_type(&key.key_type),
                                    short_fingerprint(&key.fingerprint)
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(r(0.125))
                        .child(
                            action(format!("key-copy-{}", key.id), false)
                                .child(
                                    icon(if copied {
                                        IconName::Check
                                    } else {
                                        IconName::Copy
                                    })
                                    .size(14.),
                                )
                                .child(div().truncate().child(if copied {
                                    "Copied"
                                } else {
                                    "Copy"
                                }))
                                .when(!busy, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        this.keys_copy_public(&k1, cx)
                                    }))
                                }),
                        )
                        .child(export)
                        .child({
                            let disabled = busy || !has_hosts;
                            let mut b = action(format!("key-install-{}", key.id), false)
                                .child(icon(IconName::HardDriveUpload).size(14.))
                                .child(div().truncate().child("Install"));
                            if disabled {
                                b = b.opacity(0.45);
                            } else {
                                b = b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.pages.keys.install_result = None;
                                    this.pages.keys.install_key_id = Some(kid_install.clone());
                                    cx.notify();
                                }));
                            }
                            b
                        })
                        .child(
                            action(format!("key-delete-{}", key.id), true)
                                .tooltip(crate::ui::tooltip::text("Delete key"))
                                .child(icon(IconName::Trash2).size(14.))
                                .when(!busy, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        this.keys_delete(kid_del.clone(), cx)
                                    }))
                                }),
                        ),
                )
        });
        div()
            .overflow_hidden()
            .rounded_xl_tw()
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.bg_panel)
            .children(rows)
            .into_any_element()
    };

    let n = keys.len();
    let summary = if n == 0 {
        "No SSH keys on this device yet.".to_string()
    } else {
        format!(
            "{n} SSH key{} on this device",
            if n == 1 { "" } else { "s" }
        )
    };

    let ni = name_input.clone();
    let ni2 = name_input.clone();
    let mut add =
        div()
            .mt_10()
            .child(
                div()
                    .mb_1()
                    .text_sm_tw()
                    .medium()
                    .text_color(t.text_secondary)
                    .child("Add a key"),
            )
            .child(div().mb_4().text_sm_tw().text_color(t.text_muted).child(
                "Generate Ed25519, RSA, or ECDSA, or import OpenSSH, PEM, SEC1, or PuTTY (.ppk).",
            ))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_4()
                    .child(
                        div()
                            .flex_1()
                            .flex_basis(px(0.))
                            .child(text_field(&name_input).label("Name")),
                    )
                    .child(
                        div().flex_1().flex_basis(px(0.)).child(
                            select(
                                "keys-algorithm",
                                algorithm.clone(),
                                ALGORITHMS.iter().map(|(v, l)| opt(*v, *l)).collect(),
                            )
                            .label("Algorithm")
                            .on_change({
                                let view = cx.entity();
                                move |v, _, cx| {
                                    view.update(cx, |this, cx| {
                                        this.pages.keys.algorithm = Some(v.to_string());
                                        cx.notify();
                                    })
                                }
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .mt_4()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button("keys-generate")
                            .disabled(busy)
                            .icon(IconName::Fingerprint, 16.)
                            .label("Generate")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let n = value(&ni, cx);
                                this.keys_generate(n, cx)
                            })),
                    )
                    .child(
                        button("keys-import")
                            .secondary()
                            .disabled(busy)
                            .icon(IconName::FileKey, 16.)
                            .label("Import file")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let n = value(&ni2, cx);
                                this.keys_import_file(n, cx)
                            })),
                    )
                    .child(
                        button("keys-import-from")
                            .secondary()
                            .disabled(busy)
                            .icon(IconName::Folder, 16.)
                            .label("Import from…")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_import_from_ssh(window, cx)
                            })),
                    ),
            );
    if let Some(msg) = ui.error.clone().or(ui.notice.clone()) {
        add = add.child(
            div()
                .mt_4()
                .text_sm_tw()
                .text_color(if ui.error.is_some() {
                    t.danger
                } else {
                    t.text_secondary
                })
                .child(msg),
        );
    }
    if let Some((name, pem)) = ui.pending_import.clone() {
        let pi = pass_input.clone();
        let pi2 = pass_input.clone();
        let (n1, p1) = (name.clone(), pem.clone());
        let (n2, p2) = (name.clone(), pem.clone());
        let phrase_empty = value(&pass_input, cx).is_empty();
        add = add.child(
            div()
                .mt_5()
                .flex()
                .flex_col()
                .gap_3()
                .rounded_xl_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_panel)
                .p_4()
                .child(
                    div().text_sm_tw().text_color(t.text).child(
                        gpui::StyledText::new(format!("{name} is protected by a passphrase."))
                            .with_highlights([(
                                0..name.len(),
                                gpui::HighlightStyle {
                                    font_weight: Some(gpui::FontWeight::MEDIUM),
                                    ..Default::default()
                                },
                            )]),
                    ),
                )
                .child(
                    div()
                        .capture_key_down(cx.listener(
                            move |this, ev: &gpui::KeyDownEvent, _, cx| {
                                if ev.keystroke.key == "enter" {
                                    let phrase = value(&pi, cx);
                                    if !phrase.is_empty() {
                                        cx.stop_propagation();
                                        this.keys_finish_import(
                                            n1.clone(),
                                            p1.clone(),
                                            Some(phrase),
                                            cx,
                                        );
                                    }
                                }
                            },
                        ))
                        .child(text_field(&pass_input)),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button("keys-unlock")
                                .disabled(busy || phrase_empty)
                                .label("Unlock & import")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let phrase = value(&pi2, cx);
                                    this.keys_finish_import(
                                        n2.clone(),
                                        p2.clone(),
                                        Some(phrase),
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            button("keys-unlock-cancel")
                                .secondary()
                                .disabled(busy)
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pages.keys.pending_import = None;
                                    this.pages.keys_clear_passphrase = true;
                                    cx.notify();
                                })),
                        ),
                ),
        );
    }

    let inner = div()
        .id("keys-shell")
        .flex()
        .flex_col()
        .pt_6()
        .px_6()
        .pb_6()
        .child(
            div()
                .mx_auto()
                .w_full()
                .max_w(r(56.))
                .child(
                    div()
                        .mb_6()
                        .child(
                            div()
                                .text_3xl_tw()
                                .semibold()
                                .text_color(t.text)
                                .child("Keychain"),
                        )
                        .child(
                            div()
                                .mt(r(0.375))
                                .text_sm_tw()
                                .text_color(t.text_muted)
                                .child(summary),
                        ),
                )
                .child(list)
                .child(add),
        );

    let root = div()
        .relative()
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .overflow_hidden()
        .bg(t.bg_base)
        .child(vscroll("keys-scroll", inner, window, cx).flex_1());

    root.into_any_element()
}

/// The Keychain's dialogs, drawn over the whole window like `fixed inset-0`.
pub fn dialogs(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    // Export private key confirmation.
    if let Some(target) = state.pages.keys.export_private_target.clone() {
        let weak = cx.entity().downgrade();
        let weak2 = weak.clone();
        out.push(confirm_dialog(
            &Confirm::new(
                "Export private key?",
                format!(
                    "Writes the private key for \"{}\" to disk unencrypted. Anyone with that file can reach servers that trust it.",
                    target.name
                ),
            )
            .confirm_label("Export private key")
            .danger(),
            move |_, cx| {
                let t = target.clone();
                let _ = weak.update(cx, |this, cx| this.keys_export_private(t, cx));
            },
            move |_, cx| {
                let _ = weak2.update(cx, |this, cx| {
                    this.pages.keys.export_private_target = None;
                    cx.notify();
                });
            },
            cx,
        ));
    }

    // Install public key on a host.
    if state.pages.keys.install_key_id.is_some() {
        let view = cx.entity();
        let view2 = view.clone();
        out.push(select_host_dialog(
            SelectHostProps {
                id: "keys-install",
                title: "Install public key on host".into(),
                message: Some(SharedString::from(
                    "Connects with the host's saved password or key, then appends this public key to ~/.ssh/authorized_keys if it is not already there.",
                )),
                hosts: state.hosts.clone(),
                sessions: Vec::new(),
                busy: state.pages.keys.install_busy,
                result: state.pages.keys.install_result.clone(),
                on_select: Rc::new(move |host, _, cx| view.update(cx, |this, cx| this.keys_install_to_host(host, cx))),
                on_select_session: None,
                on_cancel: Rc::new(move |_, cx| {
                    view2.update(cx, |this, cx| {
                        if this.pages.keys.install_busy {
                            return;
                        }
                        this.pages.keys.install_key_id = None;
                        this.pages.keys.install_result = None;
                        cx.notify();
                    })
                }),
            },
            window,
            cx,
        ));
    }

    out
}
