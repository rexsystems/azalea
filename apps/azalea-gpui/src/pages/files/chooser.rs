//! Choosing what a pane shows: this computer, or any saved server. No
//! terminal is needed for a server's files.

use super::*;

use crate::components::host_status::host_os_icon;

impl AppState {
    /// Servers for the chooser: the ones used last come first.
    fn fm_servers(&self, query: &str) -> Vec<api::Host> {
        let query = query.trim().to_lowercase();
        let mut hosts: Vec<api::Host> = self
            .hosts
            .iter()
            .filter(|h| Self::fm_has_files(h))
            .filter(|h| {
                query.is_empty()
                    || h.name.to_lowercase().contains(&query)
                    || h.hostname.to_lowercase().contains(&query)
                    || h.username.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();
        hosts.sort_by(|a, b| {
            b.last_connected_at
                .cmp(&a.last_connected_at)
                .then_with(|| natural_lt(&a.name, &b.name))
        });
        hosts
    }

    fn fm_choose(&mut self, side: Side, host_id: Option<&str>, cx: &mut Context<Self>) {
        match host_id {
            Some(host_id) => self.fm_open_server(side, host_id, None, cx),
            None => self.fm_set_loc(side, Loc::Local, None, cx),
        }
    }

    pub(super) fn fm_render_chooser(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let tag = side.tag();
        if self.fm_pane(side).chooser.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search your servers"));
            cx.subscribe(&input, move |this, input, ev: &InputEvent, cx| match ev {
                InputEvent::PressEnter { .. } => {
                    let query = value(&input, cx);
                    if let Some(first) = this.fm_servers(&query).first() {
                        let id = first.id.clone();
                        this.fm_choose(side, Some(&id), cx);
                    }
                }
                _ => cx.notify(),
            })
            .detach();
            self.fm_pane_mut(side).chooser = Some(input);
        }
        let input = self.fm_pane(side).chooser.clone().unwrap();
        if std::mem::take(&mut self.fm_pane_mut(side).chooser_focus) {
            set_value(&input, "", window, cx);
            crate::ui::field::focus(&input, window, cx);
        }
        let query = value(&input, cx);
        let servers = self.fm_servers(&query);
        let current = self.fm_pane(side).loc.clone();
        let row = |id: String, on: bool| {
            div()
                .id(SharedString::from(id))
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .py(px(8.))
                .rounded_lg_tw()
                .cursor_pointer()
                .when(on, |d| d.bg(t.accent_muted))
                .hover(|s| s.bg(t.bg_card_hover))
        };
        let words = |title: String, detail: String| {
            div()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .truncate()
                        .text_sm_tw()
                        .medium()
                        .text_color(t.text)
                        .child(title),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs_tw()
                        .text_color(t.text_muted)
                        .child(detail),
                )
        };
        let here = row(format!("fm-choose-local-{tag}"), current == Loc::Local)
            .on_click(cx.listener(move |this, _, _, cx| this.fm_choose(side, None, cx)))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(34.))
                    .child(icon(IconName::Laptop).size(18.).color(t.accent)),
            )
            .child(words("This computer".into(), local_home()));
        let hide = crate::prefs::hide_host_addresses();
        let mut list = div()
            .id(SharedString::from(format!("fm-choose-list-{tag}")))
            .flex()
            .flex_col()
            .gap(px(2.));
        if query.trim().is_empty() {
            list = list.child(here);
        }
        for host in &servers {
            let id = host.id.clone();
            let detail = crate::util::format_host_endpoint(&host.username, &host.hostname, hide);
            list = list.child(
                row(
                    format!("fm-choose-{tag}-{id}"),
                    current.host() == Some(host.id.as_str()),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.fm_choose(side, Some(&id), cx)))
                .child(host_os_icon(host.os_id.as_deref(), 34., 9., cx))
                .child(words(host.name.clone(), detail)),
            );
        }
        if servers.is_empty() {
            list = list.child(
                div()
                    .px_3()
                    .py_3()
                    .text_sm_tw()
                    .text_color(t.text_muted)
                    .child(if query.trim().is_empty() {
                        "Servers you save under Hosts show up here."
                    } else {
                        "No server matches."
                    }),
            );
        }
        let back = current != Loc::None;
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .p_3()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_1()
                    .child(
                        div()
                            .text_sm_tw()
                            .semibold()
                            .text_color(t.text)
                            .child("Whose files do you want to see?"),
                    )
                    .when(back, |d| {
                        d.child(
                            button(SharedString::from(format!("fm-choose-back-{tag}")))
                                .ghost()
                                .bar()
                                .label("Back")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.fm_pane_mut(side).choosing = false;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                crate::ui::field::text_field(&input)
                    .icon(IconName::Search)
                    .small(),
            )
            .child(
                crate::ui::scroll::vscroll(
                    SharedString::from(format!("fm-choose-scroll-{tag}")),
                    list,
                    window,
                    cx,
                )
                .flex_1(),
            )
            .into_any_element()
    }

    /// While a server is being reached: what is happening, and a way out.
    pub(super) fn fm_render_connecting(&self, host_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let host = self.hosts.iter().find(|h| h.id == host_id);
        let name = host.map(|h| h.name.clone()).unwrap_or_default();
        let line = self
            .fm()
            .links
            .get(host_id)
            .and_then(|l| l.logs.last().cloned())
            .unwrap_or_default();
        let id = host_id.to_string();
        div()
            .flex()
            .flex_1()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .p_5()
            .child(host_os_icon(
                host.and_then(|h| h.os_id.as_deref()),
                52.,
                14.,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_base_tw()
                    .semibold()
                    .text_color(t.text)
                    .child(icon(IconName::Loader2).size(16.).color(t.accent).spin())
                    .child(format!("Opening the files on {name}")),
            )
            .child(
                div()
                    .max_w_full()
                    .truncate()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child(line),
            )
            .child(
                button(SharedString::from(format!("fm-connect-cancel-{id}")))
                    .secondary()
                    .bar()
                    .label("Cancel")
                    .on_click(cx.listener(move |this, _, _, cx| this.files_leave(&id, cx))),
            )
            .into_any_element()
    }
}
