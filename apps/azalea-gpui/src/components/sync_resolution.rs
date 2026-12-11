//! SyncResolutionDialog.tsx and RecoveryKeyDisplay.tsx.

use gpui::{div, prelude::*, AnyElement, App, IntoElement, SharedString, Window};
use serde_json::Value;

use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::icon::{icon, IconName};
use crate::ui::overlay::backdrop;
use crate::ui::scroll::vscroll;
use crate::ui::style::{r, Tw};

type Handler = std::rc::Rc<dyn Fn(Option<&'static str>, &mut Window, &mut App)>;

fn items(diff: &Value, section: &str, kind: &str) -> Vec<String> {
    diff[section][kind]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// `DiffList` over `onlyAddedModified` (removed = false) or `onlyRemoved` (removed = true).
fn diff_sections(diff: &Value, removed: bool) -> Vec<(&'static str, Vec<String>)> {
    let mut out = Vec::new();
    for (section, noun) in [("hosts", "Hosts"), ("keys", "Keys"), ("groups", "Groups")] {
        let rows: [(&str, &'static str); 3] = match noun {
            "Hosts" => [
                ("added", "Hosts added"),
                ("removed", "Hosts removed"),
                ("modified", "Hosts changed"),
            ],
            "Keys" => [
                ("added", "Keys added"),
                ("removed", "Keys removed"),
                ("modified", "Keys changed"),
            ],
            _ => [
                ("added", "Groups added"),
                ("removed", "Groups removed"),
                ("modified", "Groups changed"),
            ],
        };
        for (kind, label) in rows {
            if (kind == "removed") != removed {
                continue;
            }
            let list = items(diff, section, kind);
            if !list.is_empty() {
                out.push((label, list));
            }
        }
    }
    out
}

fn diff_list(
    id: &str,
    title: &str,
    diff: &Value,
    removed: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let sections = diff_sections(diff, removed);
    if sections.is_empty() {
        return None;
    }
    let t = cx.az().clone();
    let mut inner = div()
        .id(SharedString::from(format!("{id}-inner")))
        .flex()
        .flex_col()
        .gap_2()
        .p_2();
    for (label, list) in sections {
        let mut ul = div().flex().flex_col().gap(r(0.125));
        for item in list {
            ul = ul.child(
                div()
                    .flex()
                    .gap_2()
                    .pl_1()
                    .child(div().flex_none().child("•"))
                    .child(div().min_w_0().child(item)),
            );
        }
        inner = inner.child(
            div()
                .child(div().mb_1().medium().text_color(t.text).child(label))
                .child(ul),
        );
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_xs_tw()
                    .medium()
                    .text_color(t.text)
                    .child(title.to_string()),
            )
            .child(
                div()
                    .rounded_lg_tw()
                    .border_1()
                    .border_color(t.border_subtle)
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child(
                        vscroll(SharedString::from(id.to_string()), inner, window, cx)
                            .max_h(r(10.)),
                    ),
            )
            .into_any_element(),
    )
}

/// `<SyncResolutionDialog>`; `None` for previews that need no dialog.
pub fn render(
    id: &'static str,
    preview: &Value,
    busy: bool,
    on_apply: impl Fn(Option<&'static str>, &mut Window, &mut App) + 'static,
    on_skip: impl Fn(&mut Window, &mut App) + Clone + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let status = preview["status"].as_str().unwrap_or("");
    let (title, description, primary, primary_res, secondary): (&str, &str, &str, Option<&'static str>, Option<(&str, &'static str)>) =
        match status {
            "push" => (
                "Upload local changes?",
                "This device has changes that are not in the cloud yet. Review them, then upload.",
                "Upload to cloud",
                None,
                None,
            ),
            "pull" => (
                "Download cloud changes?",
                "The cloud vault is newer than this device's last sync. Review what would change here, then download.",
                "Use cloud vault",
                Some("keep_cloud"),
                None,
            ),
            "conflict" => (
                "Sync conflict",
                "This device and the cloud both changed since the last sync. Keep one version; the other side is overwritten.",
                "Keep this device",
                Some("keep_local"),
                Some(("Use cloud vault", "keep_cloud")),
            ),
            _ => return None,
        };
    let t = cx.az().clone();
    let apply: Handler = std::rc::Rc::new(on_apply);

    let mut body = div().flex().flex_col().gap_3();
    match status {
        "push" => {
            if let Some(el) = diff_list(
                &format!("{id}-local"),
                "New on this device",
                &preview["local"],
                false,
                window,
                cx,
            ) {
                body = body.child(el);
            }
            if let Some(el) = diff_list(
                &format!("{id}-removed"),
                "Only in cloud (removed if you upload)",
                &preview["local"],
                true,
                window,
                cx,
            ) {
                body = body.child(el);
            }
        }
        "pull" => {
            if let Some(el) = diff_list(
                &format!("{id}-remote"),
                "In the cloud",
                &preview["remote"],
                false,
                window,
                cx,
            ) {
                body = body.child(el);
            }
        }
        _ => {
            if let Some(el) = diff_list(
                &format!("{id}-local"),
                "Only on this device",
                &preview["local"],
                false,
                window,
                cx,
            ) {
                body = body.child(el);
            }
            if let Some(el) = diff_list(
                &format!("{id}-remote"),
                "Only in the cloud",
                &preview["remote"],
                false,
                window,
                cx,
            ) {
                body = body.child(el);
            }
        }
    }

    let a1 = apply.clone();
    let mut primary_btn = button(SharedString::from(format!("{id}-primary")))
        .w_full()
        .disabled(busy);
    primary_btn = if busy {
        primary_btn.child(icon(IconName::Loader2).size(14.).spin())
    } else {
        primary_btn.label(primary)
    };
    let mut actions = div().mt_4().flex().gap_2().child(
        div()
            .flex_1()
            .min_w_0()
            .child(primary_btn.on_click(move |_, w, cx| a1(primary_res, w, cx))),
    );
    if let Some((label, res)) = secondary {
        let a2 = apply.clone();
        actions = actions.child(
            div().flex_1().min_w_0().child(
                button(SharedString::from(format!("{id}-secondary")))
                    .danger()
                    .w_full()
                    .disabled(busy)
                    .label(label)
                    .on_click(move |_, w, cx| a2(Some(res), w, cx)),
            ),
        );
    }
    let skip_a = on_skip.clone();
    let skip_b = on_skip.clone();
    let mut skip = div()
        .id(SharedString::from(format!("{id}-skip")))
        .mt_4()
        .w_full()
        .flex()
        .justify_center()
        .text_xs_tw()
        .text_color(t.text_muted)
        .child("Skip for now - keep working locally");
    if !busy {
        skip = skip
            .cursor_pointer()
            .hover(|s| s.underline())
            .on_click(move |_, w, cx| skip_a(w, cx));
    }
    let panel = div()
        .id(SharedString::from(format!("{id}-panel")))
        .relative()
        .w_full()
        .max_w(r(32.))
        .rounded_xl_tw()
        .border_1()
        .p_5()
        .bg(t.bg_panel)
        .border_color(t.border_subtle)
        .occlude()
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .mb_4()
                .flex()
                .items_start()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .child(
                            div()
                                .text_sm_tw()
                                .semibold()
                                .text_color(t.text)
                                .child(title),
                        )
                        .child(
                            div()
                                .mt_1()
                                .text_xs_tw()
                                .text_color(t.text_muted)
                                .child(description),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id}-close")))
                        .flex_none()
                        .rounded_md_tw()
                        .p_1()
                        .text_color(t.text_muted)
                        .cursor_pointer()
                        .child(icon(IconName::X).size(16.))
                        .on_click(move |_, w, cx| skip_b(w, cx)),
                ),
        )
        .child(body)
        .child(actions)
        .child(skip);
    Some(backdrop(
        SharedString::from(format!("{id}-backdrop")),
        0.65,
        None,
        panel,
    ))
}

/// `<RecoveryKeyDisplay>`: the key masked until revealed.
pub fn recovery_key_display(
    id: &'static str,
    value: &str,
    revealed: bool,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let t = cx.az();
    let shown: String = if revealed {
        value.to_string()
    } else {
        value
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { '•' } else { c })
            .collect()
    };
    let mut text = div()
        .font_family("JetBrains Mono")
        .text_xs_tw()
        .child(shown);
    if !revealed {
        // The web blurs the dots; GPUI has no blur filter, so they are dimmed.
        text = text.opacity(0.6);
    }
    div()
        .mb_3()
        .rounded_lg_tw()
        .border_1()
        .p_3()
        .bg(t.bg_base)
        .border_color(t.border_subtle)
        .text_color(t.text)
        .child(text)
        .child(
            div().mt_2().flex().child(
                button(id)
                    .ghost()
                    .xs()
                    .label(if revealed {
                        "Hide recovery key"
                    } else {
                        "Show recovery key"
                    })
                    .on_click(move |_, w, cx| on_toggle(w, cx)),
            ),
        )
        .into_any_element()
}
