//! The buttons above the panes, with words on them. They act on what is
//! selected in the active pane.

use super::*;

/// Window width from which the less used buttons have words too.
const WIDE: f32 = 1240.;

struct Tool {
    id: &'static str,
    icon: IconName,
    label: &'static str,
    tip: &'static str,
    enabled: bool,
    on: bool,
    /// Shows its word also when there is little room.
    main: bool,
}

impl AppState {
    fn fm_tool(
        &self,
        tool: Tool,
        wide: bool,
        cx: &mut Context<Self>,
        act: impl Fn(&mut AppState, gpui::Point<gpui::Pixels>, &mut Window, &mut Context<AppState>)
            + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let t = cx.az().clone();
        let words = tool.main || wide;
        div()
            .id(tool.id)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.))
            .h(crate::ui::spx(30.))
            .px(px(if words { 9. } else { 6. }))
            .rounded_md_tw()
            .text_sm_tw()
            .bg(if tool.on {
                t.accent_muted
            } else {
                gpui::transparent_black()
            })
            .text_color(match (tool.enabled, tool.on) {
                (false, _) => with_alpha(t.text_muted, 0.45),
                (true, true) => t.accent,
                (true, false) => t.text_secondary,
            })
            .when(tool.enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(t.bg_card_hover).text_color(t.text))
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                        act(this, ev.position(), window, cx)
                    }))
            })
            .when(!self.fm_covered(), |d| {
                d.tooltip(crate::ui::tooltip::text(tool.tip))
            })
            .child(icon(tool.icon).size(15.))
            .when(words, |d| d.child(tool.label))
    }

    pub(super) fn fm_render_toolbar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let wide = window.viewport_size().width >= crate::ui::spx(WIDE);
        let side = self.fm().active;
        let pane = self.fm_pane(side);
        let ready = pane.ready();
        let picked = if ready { pane.targets() } else { Vec::new() };
        let (some, one) = (!picked.is_empty(), picked.len() == 1);
        let file = one && !picked[0].is_dir;
        let server = self.fm_server_side();
        let from_server = server.is_some_and(|s| !self.fm_pane(s).targets().is_empty());
        let pair = self.fm_pair().is_some();
        let open_docs = self.fm().docs.count();
        let two = self.fm().two_panes;
        let gap = || {
            div()
                .flex_none()
                .w(px(1.))
                .h(px(18.))
                .mx(px(4.))
                .bg(t.border_subtle)
        };
        let tool = |id, icon, label, tip, enabled| Tool {
            id,
            icon,
            label,
            tip,
            enabled,
            on: false,
            main: false,
        };
        let main = |tool: Tool| Tool { main: true, ..tool };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .px(px(10.))
            .pt(px(8.))
            .child(self.fm_tool(
                main(tool(
                    "fm-t-upload",
                    IconName::Upload,
                    "Upload",
                    "Send the files picked on this computer to the server, or choose some",
                    server.is_some(),
                )),
                wide,
                cx,
                |this, _, _, cx| this.fm_upload(cx),
            ))
            .child(self.fm_tool(
                main(tool(
                    "fm-t-download",
                    IconName::Download,
                    "Download",
                    "Bring the files picked on the server to this computer",
                    from_server,
                )),
                wide,
                cx,
                |this, _, _, cx| this.fm_download(cx),
            ))
            .child(gap())
            .child(self.fm_tool(
                main(tool(
                    "fm-t-new",
                    IconName::Plus,
                    "New",
                    "New folder or file here",
                    ready,
                )),
                wide,
                cx,
                move |this, at, _, cx| this.fm_new_menu(side, at, cx),
            ))
            .child(self.fm_tool(
                tool(
                    "fm-t-edit",
                    IconName::FileCode,
                    "Edit",
                    "Open the file in the editor (F4)",
                    file,
                ),
                wide,
                cx,
                move |this, _, _, cx| this.fm_edit(side, cx),
            ))
            .child(self.fm_tool(
                tool(
                    "fm-t-rename",
                    IconName::Pencil,
                    "Rename",
                    "Rename (F2)",
                    one,
                ),
                wide,
                cx,
                move |this, _, _, cx| this.fm_rename(side, cx),
            ))
            .child(self.fm_tool(
                tool(
                    "fm-t-props",
                    IconName::Lock,
                    "Permissions",
                    "Who may read and change it, whose it is, how big it is",
                    some,
                ),
                wide,
                cx,
                move |this, _, window, cx| this.fm_open_props(side, window, cx),
            ))
            .child(self.fm_tool(
                tool(
                    "fm-t-delete",
                    IconName::Trash2,
                    "Delete",
                    "Move it to the trash (Delete)",
                    some,
                ),
                wide,
                cx,
                move |this, _, _, cx| this.fm_delete(side, cx),
            ))
            .child(gap())
            .child(self.fm_tool(
                main(tool(
                    "fm-t-sync",
                    IconName::FolderSync,
                    "Sync",
                    "Make the two folders the same. Shows what would change first",
                    pair,
                )),
                wide,
                cx,
                |this, _, _, cx| this.fm_open_sync(cx),
            ))
            .child(self.fm_tool(
                Tool {
                    on: self.live_on(),
                    ..tool(
                        "fm-t-live",
                        IconName::Zap,
                        "Live",
                        "Upload files by themselves whenever you save them here",
                        self.live_ready(),
                    )
                },
                wide,
                cx,
                |this, _, _, cx| this.live_toggle(cx),
            ))
            .child(self.fm_tool(
                Tool {
                    on: self.fm().compare,
                    ..tool(
                        "fm-t-compare",
                        IconName::NotEqual,
                        "Compare",
                        "Mark what is only on one side, and what is newer",
                        two && self.fm().left.ready() && self.fm().right.ready(),
                    )
                },
                wide,
                cx,
                |this, _, _, cx| {
                    let on = !this.fm().compare;
                    this.fm_mut().compare = on;
                    cx.notify();
                },
            ))
            .child(div().flex_1())
            .when(open_docs > 0, |d| {
                d.child(
                    button("fm-t-docs")
                        .secondary()
                        .bar()
                        .label(if open_docs == 1 {
                            "1 file in the editor".to_string()
                        } else {
                            format!("{open_docs} files in the editor")
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.docs_show(cx))),
                )
            })
            .child(self.fm_tool(
                Tool {
                    on: self.fm().hidden,
                    ..tool(
                        "fm-t-hidden",
                        if self.fm().hidden {
                            IconName::Eye
                        } else {
                            IconName::EyeOff
                        },
                        "Hidden files",
                        "Show files whose name starts with a dot",
                        true,
                    )
                },
                false,
                cx,
                |this, _, _, cx| this.fm_toggle_hidden(cx),
            ))
            .child(self.fm_tool(
                Tool {
                    on: two,
                    ..tool(
                        "fm-t-panes",
                        IconName::Columns2,
                        "Two panes",
                        if two {
                            "Show only one side"
                        } else {
                            "Show both sides"
                        },
                        true,
                    )
                },
                false,
                cx,
                |this, _, _, cx| this.fm_toggle_panes(cx),
            ))
            .into_any_element()
    }

    pub(super) fn fm_toggle_hidden(&mut self, cx: &mut Context<Self>) {
        let on = !self.fm().hidden;
        self.fm_mut().hidden = on;
        crate::kv::set(HIDDEN_KEY, if on { "1" } else { "0" });
        cx.notify();
    }

    pub(super) fn fm_toggle_panes(&mut self, cx: &mut Context<Self>) {
        let two = !self.fm().two_panes;
        // Alone, it is the server one is here for.
        if !two {
            if let Some(server) = self.fm_server_side() {
                self.fm_mut().active = server;
            }
        }
        self.fm_mut().two_panes = two;
        crate::kv::set(PANES_KEY, if two { "1" } else { "0" });
        cx.notify();
    }

    /// F4 and the Edit button: the editor, whatever the file is.
    pub(super) fn fm_edit(&mut self, side: Side, cx: &mut Context<Self>) {
        if let Some(entry) = self.fm_current(side).filter(|e| !e.is_dir) {
            let pane = self.fm_pane(side);
            let line = entry.hit.as_ref().map(|(line, _)| *line);
            self.doc_open(pane.loc.clone(), pane.join(&entry.name), line, cx);
        }
    }
}
