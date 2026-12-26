//! The page: the two panes and their rows.

use super::*;

pub fn render(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> AnyElement {
    state.fm_ensure(cx);
    state.fm_render(window, cx)
}

/// What a pane shows below its header.
enum Body {
    Choose,
    Connecting(String),
    /// The connection didn't work out; the id is the attempt's.
    Failed(String),
    Denied(String),
    Error(String),
    List,
}

const SIZE_W: f32 = 74.;
const TIME_W: f32 = 118.;
const MODE_W: f32 = 84.;

impl AppState {
    /// The path and filter fields of a pane, made on first use.
    fn fm_inputs(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Entity<InputState>) {
        if self.fm_pane(side).path_input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("/var/www"));
            cx.subscribe(&input, move |this, input, ev: &InputEvent, cx| match ev {
                InputEvent::PressEnter { .. } => {
                    let path = value(&input, cx).trim().to_string();
                    if !path.is_empty() {
                        this.fm_mut().refocus = true;
                        this.fm_load(side, Some(path), true, cx);
                    }
                }
                InputEvent::Blur => {
                    if let Some(fm) = this.pages.files.as_mut() {
                        fm.pane_mut(side).typing_path = false;
                    }
                    cx.notify();
                }
                _ => cx.notify(),
            })
            .detach();
            self.fm_pane_mut(side).path_input = Some(input);
        }
        if self.fm_pane(side).filter.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
            cx.subscribe(&input, |_, _, _: &InputEvent, cx| cx.notify())
                .detach();
            self.fm_pane_mut(side).filter = Some(input);
        }
        let pane = self.fm_pane_mut(side);
        let clear = std::mem::take(&mut pane.clear_filter);
        let (path, filter) = (
            pane.path_input.clone().unwrap(),
            pane.filter.clone().unwrap(),
        );
        if clear {
            set_value(&filter, "", window, cx);
        }
        (path, filter)
    }

    fn fm_type_path(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.fm_pane_mut(side);
        if pane.loc == Loc::None {
            return;
        }
        pane.typing_path = true;
        let (path, input) = (pane.path.clone(), pane.path_input.clone());
        if let Some(input) = input {
            set_value(&input, path, window, cx);
            crate::ui::field::focus(&input, window, cx);
            input.update(cx, |input, cx| input.select_all(window, cx));
        }
        cx.notify();
    }

    fn fm_focus_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.fm().focus.clone();
        window.focus(&focus, cx);
    }

    pub(super) fn fm_render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        self.docs_prepare(window, cx);
        self.fm_mut().width = window.viewport_size().width.into();
        let editing = self.fm().docs.visible();
        if !editing && std::mem::take(&mut self.fm_mut().refocus) {
            self.fm_focus_list(window, cx);
        }
        let page = div()
            .id("files-page")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(t.bg_base);
        let page = if editing {
            page.key_context("FileEditor")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        // The tabs and buttons leave the keyboard to the text.
                        if !window.default_prevented() {
                            this.docs_focus(window, cx);
                            window.prevent_default();
                        }
                    }),
                )
                .on_action(cx.listener(|this, _: &EditorSave, _, cx| this.doc_save_current(cx)))
                .on_action(cx.listener(|this, _: &EditorClose, _, cx| this.doc_close_current(cx)))
                .children(self.docs_render(cx))
        } else {
            let two = self.fm().two_panes;
            let active = self.fm().active;
            let mut panes = div().flex().flex_1().min_h_0().gap(px(6.)).p(px(8.));
            for side in [Side::Left, Side::Right] {
                if two || side == active {
                    panes = panes.child(self.fm_render_pane(side, window, cx));
                }
            }
            let panes = panes.children(self.fm_render_look(cx));
            let context = if self.fm_dialog() {
                "FileDialog"
            } else {
                "FileManager"
            };
            let page = page.key_context(context).on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    // Buttons don't take the keyboard away from the list.
                    if !window.default_prevented() {
                        this.fm_focus_list(window, cx);
                        window.prevent_default();
                    }
                }),
            );
            self.fm_actions(page, cx)
                .child(self.fm_render_toolbar(window, cx))
                .child(panes)
        };
        page.children(self.live_render(cx))
            .children(self.fm_render_opened(cx))
            .children(self.fm_render_queue(cx))
            .children(self.fm_render_props(cx))
            .children(self.fm_render_sync(cx))
            .children(self.fm_render_asking(cx))
            // Last, so that a dialog doesn't cover what went wrong with it.
            .children(self.fm_render_notice(cx))
            .into_any_element()
    }

    fn fm_actions(
        &self,
        page: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        page.on_action(cx.listener(|this, _: &FmCopy, _, cx| {
            let side = this.fm().active;
            this.fm_transfer(side, None, None, false, cx)
        }))
        .on_action(cx.listener(|this, _: &FmMove, _, cx| {
            let side = this.fm().active;
            this.fm_transfer(side, None, None, true, cx)
        }))
        .on_action(cx.listener(|this, _: &FmMkdir, _, cx| {
            let side = this.fm().active;
            this.fm_create(side, false, cx)
        }))
        .on_action(cx.listener(|this, _: &FmRename, _, cx| {
            let side = this.fm().active;
            this.fm_rename(side, cx)
        }))
        .on_action(cx.listener(|this, _: &FmDelete, _, cx| {
            let side = this.fm().active;
            this.fm_delete(side, cx)
        }))
        .on_action(cx.listener(|this, _: &FmDeleteForGood, _, cx| {
            let side = this.fm().active;
            this.fm_delete_now(side, cx)
        }))
        .on_action(cx.listener(|this, _: &FmProperties, window, cx| {
            let side = this.fm().active;
            this.fm_open_props(side, window, cx)
        }))
        .on_action(cx.listener(|this, _: &FmOpen, _, cx| {
            let side = this.fm().active;
            if let Some(entry) = this.fm_current(side) {
                this.fm_open(side, entry, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &FmEdit, _, cx| {
            let side = this.fm().active;
            this.fm_edit(side, cx)
        }))
        .on_action(cx.listener(|this, _: &FmQuickLook, _, cx| {
            let side = this.fm().active;
            if this.fm_mut().look.take().is_none() {
                if let Some(entry) = this.fm_current(side) {
                    this.fm_look(side, entry, cx);
                }
            }
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &FmUp, _, cx| {
            let side = this.fm().active;
            this.fm_up(side, cx)
        }))
        .on_action(cx.listener(|this, _: &FmBack, _, cx| {
            let side = this.fm().active;
            this.fm_back(side, cx)
        }))
        .on_action(cx.listener(|this, _: &FmForward, _, cx| {
            let side = this.fm().active;
            this.fm_forward(side, cx)
        }))
        .on_action(cx.listener(|this, _: &FmRefresh, _, cx| {
            this.fm_refresh(Side::Left, cx);
            this.fm_refresh(Side::Right, cx);
        }))
        .on_action(cx.listener(|this, _: &FmSelectAll, _, cx| {
            let side = this.fm().active;
            let pane = this.fm_pane_mut(side);
            pane.selected = pane.view.iter().map(|e| e.name.clone()).collect();
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &FmCursorUp, _, cx| this.fm_move_cursor(-1, false, cx)))
        .on_action(cx.listener(|this, _: &FmCursorDown, _, cx| this.fm_move_cursor(1, false, cx)))
        .on_action(cx.listener(|this, _: &FmSelectUp, _, cx| this.fm_move_cursor(-1, true, cx)))
        .on_action(cx.listener(|this, _: &FmSelectDown, _, cx| this.fm_move_cursor(1, true, cx)))
        .on_action(cx.listener(|this, _: &FmSwitch, _, cx| {
            if this.fm().two_panes {
                let other = this.fm().active.other();
                this.fm_mut().active = other;
                cx.notify();
            }
        }))
        .on_action(cx.listener(|this, _: &FmClipCopy, _, cx| {
            let side = this.fm().active;
            this.fm_clip(side, false, cx)
        }))
        .on_action(cx.listener(|this, _: &FmClipCut, _, cx| {
            let side = this.fm().active;
            this.fm_clip(side, true, cx)
        }))
        .on_action(cx.listener(|this, _: &FmClipPaste, _, cx| {
            let side = this.fm().active;
            this.fm_paste(side, cx)
        }))
        .on_action(cx.listener(|this, _: &FmTypePath, window, cx| {
            let side = this.fm().active;
            this.fm_type_path(side, window, cx)
        }))
        .on_action(cx.listener(|this, _: &FmFilter, window, cx| {
            let side = this.fm().active;
            if let Some(filter) = this.fm_pane(side).filter.clone() {
                crate::ui::field::focus(&filter, window, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &FmAccept, _, cx| {
            if this.fm().asking.is_some() {
                this.fm_accept_asking(cx)
            } else if this.fm().sync.is_some() {
                this.fm_accept_sync(cx)
            } else {
                this.fm_apply_props(cx)
            }
        }))
        .on_action(cx.listener(|this, _: &FmEscape, window, cx| {
            // One thing at a time, the last opened first.
            if this.fm().asking.is_some() {
                this.fm_answer(None, cx);
                return this.fm_focus_list(window, cx);
            }
            let side = this.fm().active;
            let fm = this.fm_mut();
            let closed =
                fm.sync.take().is_some() || fm.props.take().is_some() || fm.look.take().is_some();
            if !closed {
                let pane = fm.pane_mut(side);
                if std::mem::take(&mut pane.typing_path) {
                } else if pane.choosing && pane.loc != Loc::None {
                    pane.choosing = false;
                } else if pane.search.take().is_some() {
                    pane.news += 1;
                } else {
                    pane.clear_filter = true;
                    pane.selected.clear();
                }
            }
            this.fm_focus_list(window, cx);
            cx.notify();
        }))
    }

    pub(super) fn fm_icon_btn(
        &self,
        id: impl Into<SharedString>,
        name: IconName,
        tip: impl Into<SharedString>,
        enabled: bool,
        cx: &mut Context<Self>,
        act: impl Fn(&mut AppState, &gpui::ClickEvent, &mut Window, &mut Context<AppState>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let t = cx.az().clone();
        let tip: SharedString = tip.into();
        div()
            .id(id.into())
            .flex_none()
            .rounded_md_tw()
            .p(px(4.))
            .text_color(if enabled {
                t.text_muted
            } else {
                with_alpha(t.text_muted, 0.35)
            })
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(t.bg_card_hover).text_color(t.text))
                    .on_click(cx.listener(act))
            })
            .when(!self.fm_covered(), |d| {
                d.tooltip(crate::ui::tooltip::text(tip))
            })
            .child(icon(name).size(14.))
    }

    /// Whether a menu or a dialog is open, which a tooltip of the button that
    /// opened it would get in the way of.
    pub(super) fn fm_covered(&self) -> bool {
        self.context_menu.is_some()
            || self.pending_confirm.is_some()
            || self.pending_prompt.is_some()
            || self.fm().look.is_some()
            || self.fm_dialog()
    }

    /// One of the page's own dialogs is open.
    fn fm_dialog(&self) -> bool {
        let fm = self.fm();
        fm.asking.is_some() || fm.sync.is_some() || fm.props.is_some()
    }

    fn fm_body(&self, side: Side) -> Body {
        let pane = self.fm_pane(side);
        if pane.choosing || pane.loc == Loc::None {
            return Body::Choose;
        }
        if let Some(host_id) = pane.loc.host() {
            match self.fm().links.get(host_id).map(|link| &link.state) {
                Some(LinkState::Connecting) => return Body::Connecting(host_id.to_string()),
                Some(LinkState::Failed { .. }) => {
                    return Body::Failed(api::files_session(host_id, false))
                }
                _ => {}
            }
        }
        match &pane.error {
            Some(PaneError::Denied { path }) => Body::Denied(path.clone()),
            Some(PaneError::Other(why)) => Body::Error(why.clone()),
            None => Body::List,
        }
    }

    fn fm_render_pane(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let tag = side.tag();
        let (path_input, filter) = self.fm_inputs(side, window, cx);
        let words = value(&filter, cx);
        {
            let fm = self.fm_mut();
            let (hidden, compare) = (fm.hidden, fm.compare && fm.two_panes);
            let (pane, beside) = match side {
                Side::Left => (&mut fm.left, &fm.right),
                Side::Right => (&mut fm.right, &fm.left),
            };
            let beside = Some(beside).filter(|b| compare && b.ready());
            pane.arrange(&words, hidden, beside);
        }
        let active = self.fm().active == side;
        let body = self.fm_body(side);
        let accent = t.accent;
        let shell = div()
            .id(SharedString::from(format!("fm-pane-{tag}")))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .rounded_lg_tw()
            .border_1()
            .border_color(if active && self.fm().two_panes {
                with_alpha(t.accent, 0.55)
            } else {
                t.border_subtle
            })
            .bg(t.bg_panel)
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.fm_mut().active = side;
                    cx.notify();
                }),
            );
        if let Body::Choose = body {
            return shell
                .child(self.fm_render_chooser(side, window, cx))
                .into_any_element();
        }
        let shell = shell.child(self.fm_render_header(side, cx));
        let centered = || {
            div()
                .flex()
                .flex_1()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .p_5()
                .text_sm_tw()
                .text_center()
                .text_color(t.text_secondary)
        };
        let can_go_back = !self.fm_pane(side).path.is_empty();
        let go_back = |cx: &mut Context<Self>| {
            button(SharedString::from(format!("fm-error-back-{tag}")))
                .secondary()
                .label("Go back")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.fm_pane_mut(side).error = None;
                    cx.notify();
                }))
        };
        let content: AnyElement = match body {
            Body::Choose => unreachable!("shown above"),
            Body::Connecting(host_id) => self.fm_render_connecting(&host_id, cx),
            Body::Failed(id) => div()
                .relative()
                .flex_1()
                .min_h_0()
                .children(self.render_failure(&id, false, cx))
                .into_any_element(),
            Body::Denied(path) => {
                let loc = self.fm_pane(side).loc.clone();
                let who = loc.host().and_then(|host_id| {
                    let host = self.hosts.iter().find(|h| h.id == host_id)?;
                    Some(host.username.clone())
                });
                let root = loc.is_root();
                let ask = who.is_some() && !root;
                let folder = path.clone();
                centered()
                    .child(icon(IconName::Lock).size(26.).color(t.text_muted))
                    .child(match who {
                        Some(who) if !root => format!("{who} may not look into {path}"),
                        _ => format!("You may not look into {path}"),
                    })
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .when(ask, |d| {
                                d.child(
                                    button(SharedString::from(format!("fm-as-root-{tag}")))
                                        .primary()
                                        .label("Open as root")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.fm_become_root(side, Some(folder.clone()), cx)
                                        })),
                                )
                            })
                            .when(can_go_back, |d| d.child(go_back(cx))),
                    )
                    .into_any_element()
            }
            Body::Error(why) => centered()
                .child(why)
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button(SharedString::from(format!("fm-error-home-{tag}")))
                                .primary()
                                .label("Open the home folder")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.fm_load(side, None, true, cx)
                                })),
                        )
                        .when(can_go_back, |d| d.child(go_back(cx))),
                )
                .into_any_element(),
            Body::List => self.fm_render_list(side, &words, cx),
        };
        let path_bar = self.fm_render_path(side, &path_input, &filter, window, cx);
        let is_list = self.fm_pane(side).ready();
        let focus = self.fm().focus.clone();
        shell
            .child(path_bar)
            .child(
                div()
                    .id(SharedString::from(format!("fm-body-{tag}")))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .when(active, |d| {
                        d.track_focus(&focus)
                            .when(is_list && !self.fm_dialog(), |d| d.key_context("FileList"))
                    })
                    .when(is_list, |d| {
                        d.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.fm_mut().active = side;
                                this.fm_pane_mut(side).selected.clear();
                                this.fm_focus_list(window, cx);
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                // Empty space: what can be done with the folder.
                                this.fm_mut().active = side;
                                let pane = this.fm_pane_mut(side);
                                pane.selected.clear();
                                pane.cursor = None;
                                this.fm_row_menu(side, ev.position, cx);
                            }),
                        )
                        .drag_over::<DraggedFiles>(move |s, d, _, _| {
                            if d.side == side {
                                return s;
                            }
                            s.bg(with_alpha(accent, 0.07))
                        })
                        .drag_over::<ExternalPaths>(move |s, _, _, _| {
                            s.bg(with_alpha(accent, 0.07))
                        })
                        .on_drop(cx.listener(move |this, d: &DraggedFiles, _, cx| {
                            if d.side != side {
                                this.fm_transfer(d.side, Some(d.names.clone()), None, false, cx);
                            }
                        }))
                        .on_drop(cx.listener(
                            move |this, paths: &ExternalPaths, _, cx| {
                                this.fm_bring_in(side, paths.paths().to_vec(), None, cx);
                            },
                        ))
                    })
                    .child(content),
            )
            .when(is_list, |d| d.child(self.fm_render_footer(side, cx)))
            .into_any_element()
    }

    /// Whose files these are, and what else can be done with the place.
    fn fm_render_header(&self, side: Side, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let tag = side.tag();
        let pane = self.fm_pane(side);
        let loc = pane.loc.clone();
        let host = loc
            .host()
            .and_then(|id| self.hosts.iter().find(|h| h.id == id));
        let glyph = match &loc {
            Loc::Local => icon(IconName::Laptop)
                .size(15.)
                .color(t.accent)
                .into_any_element(),
            _ => crate::components::host_status::host_os_icon(
                host.and_then(|h| h.os_id.as_deref()),
                22.,
                6.,
                cx,
            ),
        };
        let ready = pane.ready();
        let has_place = loc != Loc::None;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .pl_2()
            .pr_1()
            .pt(px(6.))
            .child(
                div()
                    .id(SharedString::from(format!("fm-loc-{tag}")))
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .h(crate::ui::spx(30.))
                    .px_2()
                    .rounded_md_tw()
                    .cursor_pointer()
                    .hover(|s| s.bg(t.bg_card_hover))
                    .tooltip(crate::ui::tooltip::text("Show another place here"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.fm_mut().active = side;
                        let pane = this.fm_pane_mut(side);
                        pane.choosing = true;
                        pane.chooser_focus = true;
                        cx.notify();
                    }))
                    .child(glyph)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm_tw()
                            .semibold()
                            .text_color(t.text)
                            .child(self.fm_loc_label(&loc)),
                    )
                    .child(icon(IconName::ChevronDown).size(12.).color(t.text_muted)),
            )
            .when(loc.is_root(), |d| {
                d.child(
                    super::editor::root_badge(cx)
                        .id(SharedString::from(format!("fm-root-{tag}")))
                        .cursor_pointer()
                        .tooltip(crate::ui::tooltip::text(
                            "You can change everything here. Click to stop working as root",
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| this.fm_leave_root(side, cx))),
                )
            })
            .child(div().flex_1())
            .child(self.fm_icon_btn(
                format!("fm-find-{tag}"),
                IconName::Search,
                "Find files, or text inside them",
                ready,
                cx,
                move |this, ev, _, cx| this.fm_search_menu(side, ev.position(), cx),
            ))
            .child(self.fm_icon_btn(
                format!("fm-places-{tag}"),
                IconName::Star,
                "Folders to go to",
                has_place,
                cx,
                move |this, ev, _, cx| this.fm_places_menu(side, ev.position(), cx),
            ))
            .child(self.fm_icon_btn(
                format!("fm-more-{tag}"),
                IconName::More,
                "Terminal here, work as root, disconnect…",
                has_place,
                cx,
                move |this, ev, _, cx| this.fm_pane_menu(side, ev.position(), cx),
            ))
            .into_any_element()
    }

    /// Back, up, the folders of the path (or the path to type), the filter.
    fn fm_render_path(
        &self,
        side: Side,
        path_input: &Entity<InputState>,
        filter: &Entity<InputState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let tag = side.tag();
        let pane = self.fm_pane(side);
        let shown = !pane.path.is_empty();
        let bookmarked = shown && self.fm_is_bookmarked(side);
        let middle: AnyElement = if pane.typing_path {
            div()
                .flex_1()
                .min_w_0()
                .px_2()
                .h(crate::ui::spx(26.))
                .flex()
                .items_center()
                .rounded_md_tw()
                .border_1()
                .border_color(t.accent)
                .bg(t.bg_input)
                .child(crate::ui::field::input_slot(
                    bare_input(path_input, true).text_xs_tw(),
                ))
                .into_any_element()
        } else {
            let crumbs = pane.loc.crumbs(&pane.path);
            let count = crumbs.len();
            let mut row = div()
                .id(SharedString::from(format!("fm-crumbs-{tag}")))
                .flex()
                .flex_1()
                .min_w_0()
                .h(crate::ui::spx(26.))
                .items_center()
                .overflow_hidden()
                .rounded_md_tw()
                .text_sm_tw()
                .cursor_text()
                .tooltip(crate::ui::tooltip::text(
                    "Click beside the folders to type a path",
                ))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.fm_type_path(side, window, cx)),
                );
            // The start and the last ones; what is between hides behind "…".
            let from = if count > 5 { count - 3 } else { 1 };
            for (i, (name, path)) in crumbs.into_iter().enumerate() {
                if i > 0 && i < from {
                    if i == 1 {
                        row = row.child(
                            div()
                                .flex_none()
                                .px_1()
                                .text_color(t.text_muted)
                                .child("… ›"),
                        );
                    }
                    continue;
                }
                let last = i + 1 == count;
                let slash = name == "/";
                row = row.child(
                    div()
                        .id(SharedString::from(format!("fm-crumb-{tag}-{i}")))
                        .when(!last, |d| d.flex_none())
                        .min_w_0()
                        .max_w(px(180.))
                        .truncate()
                        .px(px(5.))
                        .py(px(2.))
                        .rounded_md_tw()
                        .cursor_pointer()
                        .text_color(if last { t.text } else { t.text_secondary })
                        .when(last, |d| d.medium())
                        .hover(|s| s.bg(t.bg_card_hover).text_color(t.text))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.fm_load(side, Some(path.clone()), true, cx)
                        }))
                        .child(name),
                );
                if !last && !slash {
                    row = row.child(div().flex_none().text_color(t.text_muted).child("›"));
                }
            }
            if bookmarked {
                row = row.child(icon(IconName::Star).size(11.).color(t.host_yellow));
            }
            row.into_any_element()
        };
        let filtering = !value(filter, cx).trim().is_empty();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .px_2()
            .pt(px(2.))
            .pb(px(6.))
            .border_b_1()
            .border_color(t.border_subtle)
            .child(self.fm_icon_btn(
                format!("fm-back-{tag}"),
                IconName::ArrowLeft,
                "Back (Alt+←)",
                !pane.back.is_empty(),
                cx,
                move |this, _, _, cx| this.fm_back(side, cx),
            ))
            .when(!pane.fwd.is_empty(), |d| {
                d.child(self.fm_icon_btn(
                    format!("fm-fwd-{tag}"),
                    IconName::ArrowRight,
                    "Forward (Alt+→)",
                    true,
                    cx,
                    move |this, _, _, cx| this.fm_forward(side, cx),
                ))
            })
            .child(self.fm_icon_btn(
                format!("fm-up-{tag}"),
                IconName::ArrowUp,
                "Up a folder (Backspace)",
                shown && pane.parent().is_some(),
                cx,
                move |this, _, _, cx| this.fm_up(side, cx),
            ))
            .child(middle)
            .when(shown, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .w(px(116.))
                        .h(crate::ui::spx(26.))
                        .items_center()
                        .gap_1()
                        .px_2()
                        .rounded_md_tw()
                        .border_1()
                        .border_color(
                            if filtering || crate::ui::field::is_focused(filter, window, cx) {
                                t.accent
                            } else {
                                t.border_subtle
                            },
                        )
                        .bg(t.bg_input)
                        .child(crate::ui::field::input_slot(
                            bare_input(filter, false).text_xs_tw(),
                        )),
                )
            })
            .into_any_element()
    }

    /// Room for the permissions beside the rest.
    fn fm_shows_modes(&self, side: Side) -> bool {
        let fm = self.fm();
        let room = !fm.two_panes || fm.width >= 1100.;
        room && matches!(self.fm_pane(side).loc, Loc::Remote(_))
    }

    fn fm_render_list(&self, side: Side, words: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let tag = side.tag();
        let pane = self.fm_pane(side);
        let count = pane.view.len();
        let search = pane
            .search
            .as_ref()
            .map(|s| (s.query.clone(), s.running, s.inside));
        let inside = search.as_ref().is_some_and(|s| s.2);
        let modes = self.fm_shows_modes(side) && search.is_none();
        let (sort, asc) = (pane.sort, pane.asc);
        let column = |label: &'static str, key: SortKey, width: Option<f32>| {
            let on = sort == key;
            div()
                .id(SharedString::from(format!("fm-col-{label}-{tag}")))
                .flex()
                .items_center()
                .gap(px(2.))
                .cursor_pointer()
                .text_color(if on { t.text_secondary } else { t.text_muted })
                .hover(|s| s.text_color(t.text))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let pane = this.fm_pane_mut(side);
                    if pane.sort == key {
                        pane.asc = !pane.asc;
                    } else {
                        pane.sort = key;
                        // The biggest and the newest first.
                        pane.asc = !matches!(key, SortKey::Modified | SortKey::Size);
                    }
                    cx.notify();
                }))
                .child(label)
                .when(on, |d| {
                    d.child(
                        icon(if asc {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(9.),
                    )
                })
                .map(|d| match width {
                    Some(width) => d.flex_none().w(px(width)),
                    None => d.flex_1().min_w_0(),
                })
        };
        let columns = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px(px(10.))
            .py(px(4.))
            .text_xs_tw()
            .child(column("Name", SortKey::Name, None))
            .child(column("Size", SortKey::Size, Some(SIZE_W)))
            .child(column("Changed", SortKey::Modified, Some(TIME_W)))
            .when(modes, |d| {
                d.child(
                    div()
                        .flex_none()
                        .w(px(MODE_W))
                        .text_color(t.text_muted)
                        .child("Permissions"),
                )
            });
        let found = search.map(|(query, running, inside)| {
            let what = if running {
                format!("Looking for “{query}”…")
            } else if inside {
                let lines = super::conflicts::count(count, "line");
                format!("{lines} with “{query}”")
            } else {
                format!("{count} found for “{query}”")
            };
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_3()
                .py(px(4.))
                .bg(t.accent_muted)
                .text_xs_tw()
                .text_color(t.accent)
                .when(running, |d| {
                    d.child(icon(IconName::Loader2).size(12.).color(t.accent).spin())
                })
                .child(div().flex_1().truncate().child(what))
                .child(
                    button(SharedString::from(format!("fm-found-close-{tag}")))
                        .ghost()
                        .bar()
                        .label("Back to the folder")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let pane = this.fm_pane_mut(side);
                            pane.search = None;
                            pane.news += 1;
                            pane.selected.clear();
                            cx.notify();
                        })),
                )
        });
        let list: AnyElement = if count == 0 {
            let running = pane.search.as_ref().is_some_and(|s| s.running);
            let mut only_hidden = false;
            let text = if pane.loading || running {
                "Loading…"
            } else if pane.search.is_some() {
                "Nothing found"
            } else if !words.trim().is_empty() {
                "Nothing here has that in its name"
            } else if pane.entries.is_empty() {
                "This folder is empty. Drop files here to add some."
            } else {
                only_hidden = true;
                "Only hidden files in here"
            };
            div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .p_5()
                .text_sm_tw()
                .text_color(t.text_muted)
                .child(text)
                .when(only_hidden, |d| {
                    d.child(
                        button(SharedString::from(format!("fm-show-hidden-{tag}")))
                            .secondary()
                            .bar()
                            .label("Show them")
                            .on_click(cx.listener(|this, _, _, cx| this.fm_toggle_hidden(cx))),
                    )
                })
                .into_any_element()
        } else {
            uniform_list(
                SharedString::from(format!("fm-list-{tag}")),
                count,
                cx.processor(
                    move |this: &mut AppState, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|ix| this.fm_render_row(side, ix, cx))
                            .collect::<Vec<_>>()
                    },
                ),
            )
            .track_scroll(&pane.scroll)
            .flex_1()
            .min_h_0()
            .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .children(found)
            .when(!inside, |d| d.child(columns))
            .child(list)
            .into_any_element()
    }

    /// How much is there, or what is selected and where it could go.
    fn fm_render_footer(&self, side: Side, cx: &mut Context<Self>) -> AnyElement {
        use super::conflicts::count;
        let t = cx.az().clone();
        let tag = side.tag();
        let pane = self.fm_pane(side);
        let picked: Vec<&Entry> = pane
            .view
            .iter()
            .filter(|e| pane.selected.contains(&e.name))
            .collect();
        let files = pane.view.iter().filter(|e| !e.is_dir).count();
        let text = if picked.is_empty() {
            let folders = pane.view.len() - files;
            match (folders, files) {
                (0, n) => count(n, "file"),
                (n, 0) => count(n, "folder"),
                (a, b) => format!("{}, {}", count(a, "folder"), count(b, "file")),
            }
        } else {
            let size: u64 = picked.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
            match (picked.len(), size) {
                (n, 0) => format!("{n} selected"),
                (n, size) => format!("{n} selected, {}", format_size(size)),
            }
        };
        let send = self.fm_send_label(side);
        let down = matches!(pane.loc, Loc::Remote(_));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(crate::ui::spx(38.))
            .px_3()
            .border_t_1()
            .border_color(t.border_subtle)
            .text_xs_tw()
            .text_color(t.text_muted)
            .child(div().flex_none().child(text))
            .when(pane.loading, |d| {
                d.child(icon(IconName::Loader2).size(12.).color(t.text_muted).spin())
            })
            .child(div().flex_1())
            .map(|d| match (send, pane.disk) {
                (Some(label), _) => d.child(
                    button(SharedString::from(format!("fm-send-{tag}")))
                        .primary()
                        .bar()
                        .icon(
                            if down {
                                IconName::Download
                            } else {
                                IconName::Upload
                            },
                            13.,
                        )
                        .label(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.fm_transfer(side, None, None, false, cx)
                        })),
                ),
                (None, Some((free, total))) => d.child(format!(
                    "{} free of {}",
                    format_size(free),
                    format_size(total)
                )),
                _ => d,
            })
            .into_any_element()
    }

    fn fm_render_row(&mut self, side: Side, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let pane = self.fm_pane(side);
        let Some(e) = pane.view.get(ix).cloned() else {
            return div().into_any_element();
        };
        let tag = side.tag();
        let selected = pane.selected.contains(&e.name);
        let cursor = pane.cursor == Some(ix) && self.fm().active == side;
        let searching = pane.search.is_some();
        let modes = self.fm_shows_modes(side) && !searching;
        let names = self.files_names(&pane.loc);
        let me = names
            .and_then(|n| n.me.as_ref())
            .filter(|_| !pane.loc.is_root());
        let locked = me.is_some_and(|me| !access(&e, me).0);
        let cut = self.fm_is_cut(&pane.loc, &pane.join(&e.name));
        let mark = match pane.diffs.get(&e.name) {
            Some(Diff::OnlyHere) => Some((t.host_green, "only here")),
            Some(Diff::NewerHere) => Some((t.host_blue, "newer here")),
            Some(Diff::OlderHere) => Some((t.host_orange, "older here")),
            Some(Diff::SizeDiffers) => Some((t.host_orange, "different")),
            _ => None,
        };
        let dragged: Vec<String> = if selected {
            pane.selected.iter().cloned().collect()
        } else {
            vec![e.name.clone()]
        };
        let label = match dragged.as_slice() {
            [one] => one.clone(),
            many => format!("{} items", many.len()),
        };
        let drag = DraggedFiles {
            side,
            names: dragged,
        };
        let accent = t.accent;
        let (glyph, color) = file_icon(&e, &t);
        let right_name = e.name.clone();
        let entry = e.clone();
        let dim = if e.name.starts_with('.') || cut {
            0.55
        } else {
            1.
        };
        let hit = e.hit.clone();
        let mut row = div()
            .id(SharedString::from(format!("fm-row-{tag}-{ix}")))
            .flex()
            .w_full()
            .items_center()
            .gap_2()
            .h(crate::ui::spx(ROW_H))
            .px(px(10.))
            .text_xs_tw()
            .border_1()
            .border_color(if cursor {
                with_alpha(t.accent, 0.5)
            } else {
                gpui::transparent_black()
            })
            .when(selected, |d| d.bg(with_alpha(t.accent, 0.16)))
            .when(!selected, |d| d.hover(|s| s.bg(t.bg_card_hover)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.fm_focus_list(window, cx);
                    let folder = this.fm_pane(side).search.is_some() && entry.is_dir;
                    if folder && ev.click_count >= 2 {
                        return this.fm_reveal(side, &entry, cx);
                    }
                    this.fm_click(side, ix, ev, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.fm_focus_list(window, cx);
                    this.fm_mut().active = side;
                    let pane = this.fm_pane_mut(side);
                    if !pane.selected.contains(&right_name) {
                        pane.selected = [right_name.clone()].into();
                    }
                    pane.cursor = Some(ix);
                    this.fm_row_menu(side, ev.position, cx);
                }),
            )
            .when(!searching, |d| {
                d.on_drag(drag, move |_, grabbed, _, cx| {
                    crate::ui::drag::drag_label(label.clone(), grabbed, cx)
                })
            })
            .child(icon(glyph).size(15.).color(with_alpha(color, dim)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .truncate()
                            .when(hit.is_some(), |d| d.flex_none().max_w(px(260.)))
                            .text_sm_tw()
                            .text_color(with_alpha(t.text, dim))
                            .child(match &hit {
                                Some((line, _)) => format!("{}:{line}", e.name),
                                None => e.name.clone(),
                            }),
                    )
                    .when(locked, |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("fm-locked-{tag}-{ix}")))
                                .flex_none()
                                .tooltip(crate::ui::tooltip::text(
                                    "You can't open this as the user you signed in with",
                                ))
                                .child(icon(IconName::Lock).size(10.).color(t.text_muted)),
                        )
                    })
                    .when(e.is_link, |d| {
                        d.child(div().flex_none().text_color(t.text_muted).child("link"))
                    })
                    .when_some(mark, |d, (color, words)| {
                        d.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .rounded_sm_tw()
                                .bg(with_alpha(color, 0.14))
                                .text_px(10.5)
                                .text_color(color)
                                .child(words),
                        )
                    })
                    .when_some(hit, |d, (_, text)| {
                        d.child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .mono()
                                .text_color(t.text_secondary)
                                .child(text),
                        )
                    }),
            );
        if e.hit.is_none() {
            row = row
                .child(
                    div()
                        .flex_none()
                        .w(px(SIZE_W))
                        .whitespace_nowrap()
                        .text_color(t.text_muted)
                        .child(if e.is_dir {
                            String::new()
                        } else {
                            format_size(e.size)
                        }),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("fm-time-{tag}-{ix}")))
                        .flex_none()
                        .w(px(TIME_W))
                        .whitespace_nowrap()
                        .text_color(t.text_muted)
                        .tooltip(crate::ui::tooltip::text(exact_time(e.mtime)))
                        .child(format_time(e.mtime)),
                );
        }
        if modes {
            let owner = e.owner.map(|(uid, _)| {
                names
                    .and_then(|n| n.users.get(&uid).cloned())
                    .unwrap_or_else(|| uid.to_string())
            });
            let words = e.mode.map(|mode| {
                format!(
                    "{} {}. Everybody else {}.",
                    owner.as_deref().unwrap_or("The owner"),
                    can(mode >> 6, e.is_dir),
                    can(mode, e.is_dir)
                )
            });
            row = row.child(
                div()
                    .id(SharedString::from(format!("fm-mode-{tag}-{ix}")))
                    .flex_none()
                    .w(px(MODE_W))
                    .mono()
                    .text_px(12.)
                    .text_color(t.text_muted)
                    .when_some(words, |d, words| d.tooltip(crate::ui::tooltip::text(words)))
                    .child(e.mode.map(|m| mode_string(m, e.is_dir)).unwrap_or_default()),
            );
        }
        // Folders take drops: from either pane, or the desktop.
        if e.is_dir && !searching {
            let (folder, desk) = (e.name.clone(), e.name.clone());
            row = row
                .drag_over::<DraggedFiles>(move |s, _, _, _| s.bg(with_alpha(accent, 0.24)))
                .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(with_alpha(accent, 0.24)))
                .on_drop(cx.listener(move |this, d: &DraggedFiles, _, cx| {
                    cx.stop_propagation();
                    if d.side != side {
                        let names = Some(d.names.clone());
                        return this.fm_transfer(d.side, names, Some(folder.clone()), false, cx);
                    }
                    if d.names.contains(&folder) {
                        return;
                    }
                    // Within one pane: into the folder.
                    let parcels = this.fm_parcels(side, Some(&d.names));
                    let pane = this.fm_pane(side);
                    let (loc, dir) = (pane.loc.clone(), pane.join(&folder));
                    this.fm_send(loc.clone(), parcels, loc, dir, true, cx);
                }))
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                    cx.stop_propagation();
                    this.fm_bring_in(side, paths.paths().to_vec(), Some(desk.clone()), cx);
                }));
        }
        row.into_any_element()
    }
}
