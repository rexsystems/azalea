//! The page: toolbar, the two panes and their rows.

use super::*;

pub fn render(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> AnyElement {
    state.fm_ensure(cx);
    state.fm_render(window, cx)
}

impl AppState {
    pub(super) fn fm_inputs(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Entity<InputState>) {
        let make = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            let e = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            cx.subscribe(&e, |_, _, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            })
            .detach();
            e
        };
        if self.fm_pane(side).path_input.is_none() {
            let e = make("Path", window, cx);
            cx.subscribe(&e, move |this, e, ev: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let v = e.read(cx).value().trim().to_string();
                    if !v.is_empty() {
                        this.fm_load(side, Some(v), true, cx);
                    }
                }
            })
            .detach();
            self.fm_pane_mut(side).path_input = Some(e);
        }
        if self.fm_pane(side).filter.is_none() {
            let e = make("Filter", window, cx);
            self.fm_pane_mut(side).filter = Some(e);
        }
        let pane = self.fm_pane_mut(side);
        let (path_input, filter) = (
            pane.path_input.clone().unwrap(),
            pane.filter.clone().unwrap(),
        );
        if std::mem::take(&mut pane.sync_path) {
            let p = pane.path.clone();
            set_value(&path_input, p, window, cx);
        }
        if std::mem::take(&mut pane.clear_filter) {
            set_value(&filter, "", window, cx);
        }
        (path_input, filter)
    }

    pub(super) fn fm_render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        // A disconnected server pane says so instead of showing stale files.
        for side in [Side::Left, Side::Right] {
            if let Loc::Remote(sid) = &self.fm_pane(side).loc {
                if !self.fm_sessions().iter().any(|(s, _)| s == sid) {
                    let pane = self.fm_pane_mut(side);
                    pane.error =
                        Some("This server's connection closed. Pick it again to reconnect.".into());
                    pane.entries.clear();
                }
            }
        }
        if let Some(text) = self.fm_mut().pending_preview_text.take() {
            let state = cx.new(|cx| TextareaState::new(window, cx).default_value(text));
            cx.subscribe(&state, |this, _, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    if let Some(pv) = this.pages.files.as_mut().and_then(|f| f.preview.as_mut()) {
                        pv.dirty = true;
                    }
                    cx.notify();
                }
            })
            .detach();
            if let Some(pv) = self.fm_mut().preview.as_mut() {
                pv.editor = Some(state);
            }
        }
        let left = self.fm_render_pane(Side::Left, window, cx);
        let right = self.fm_render_pane(Side::Right, window, cx);
        let center = self.fm_render_center(cx);
        let queue = self.fm_render_queue(cx);
        let props = self.fm_render_props(cx);
        let preview = self.fm_render_preview(cx);
        let focus = self.fm().focus.clone();

        div()
            .id("files-page")
            .track_focus(&focus)
            .key_context("FileManager")
            .on_action(cx.listener(|this, _: &FmCopy, _, cx| {
                let s = this.fm().active;
                this.fm_transfer(s, None, None, false, cx)
            }))
            .on_action(cx.listener(|this, _: &FmMove, _, cx| {
                let s = this.fm().active;
                this.fm_transfer(s, None, None, true, cx)
            }))
            .on_action(cx.listener(|this, _: &FmMkdir, _, cx| {
                let s = this.fm().active;
                this.fm_mkdir(s, false, cx)
            }))
            .on_action(cx.listener(|this, _: &FmRename, _, cx| {
                let s = this.fm().active;
                this.fm_rename(s, cx)
            }))
            .on_action(cx.listener(|this, _: &FmDelete, _, cx| {
                let s = this.fm().active;
                this.fm_delete(s, cx)
            }))
            .on_action(cx.listener(|this, _: &FmProperties, _, cx| {
                let s = this.fm().active;
                this.fm_open_props(s, cx)
            }))
            .on_action(cx.listener(|this, _: &FmOpen, _, cx| {
                let s = this.fm().active;
                let pane = this.fm_pane(s);
                if let Some(e) = pane.cursor.and_then(|c| pane.view.get(c).cloned()) {
                    this.fm_open(s, e, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FmPreview, _, cx| {
                let s = this.fm().active;
                let pane = this.fm_pane(s);
                if let Some(e) = pane.cursor.and_then(|c| pane.view.get(c).cloned()) {
                    this.fm_preview(s, e, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FmUp, _, cx| {
                let s = this.fm().active;
                this.fm_up(s, cx)
            }))
            .on_action(cx.listener(|this, _: &FmRefresh, _, cx| {
                this.fm_refresh(Side::Left, cx);
                this.fm_refresh(Side::Right, cx);
            }))
            .on_action(cx.listener(|this, _: &FmSelectAll, _, cx| {
                let s = this.fm().active;
                let pane = this.fm_pane_mut(s);
                pane.selected = pane.view.iter().map(|e| e.name.clone()).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FmCursorUp, _, cx| this.fm_move_cursor(-1, cx)))
            .on_action(cx.listener(|this, _: &FmCursorDown, _, cx| this.fm_move_cursor(1, cx)))
            .on_action(cx.listener(|this, _: &FmEscape, _, cx| {
                let fm = this.fm_mut();
                if fm.props.take().is_none() && fm.preview.take().is_none() {
                    let s = fm.active;
                    let pane = this.fm_pane_mut(s);
                    pane.selected.clear();
                    pane.search = None;
                }
                cx.notify();
            }))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(t.bg_base)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(6.))
                    .p(px(8.))
                    .child(left)
                    .child(center)
                    .child(right)
                    .children(preview),
            )
            .children(self.live_render(cx))
            .children(queue)
            .children(props)
            .into_any_element()
    }

    pub(super) fn fm_icon_btn(
        &self,
        id: impl Into<SharedString>,
        name: IconName,
        tip: impl Into<SharedString>,
        enabled: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut AppState, &gpui::ClickEvent, &mut Window, &mut Context<AppState>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let t = cx.az().clone();
        let tip: SharedString = tip.into();
        div()
            .id(id.into())
            .flex_none()
            .rounded_md_tw()
            .p(px(5.))
            .text_color(if enabled {
                t.text_muted
            } else {
                with_alpha(t.text_muted, 0.4)
            })
            .when(enabled, |d| {
                d.hover(move |s| s.bg(t.bg_card_hover).text_color(t.text))
                    .on_click(cx.listener(move |this, ev, w, cx| f(this, ev, w, cx)))
            })
            .tooltip(crate::ui::tooltip::text(tip))
            .child(icon(name).size(14.))
    }

    pub(super) fn fm_render_pane(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let (path_input, filter) = self.fm_inputs(side, window, cx);
        let filter_text = value(&filter, cx);
        let hidden = self.fm().hidden;
        let active = self.fm().active == side;
        let compare_on = self.fm().compare;
        // What the list shows: search results, or the folder.
        let (view, searching) = {
            let pane = self.fm_pane(side);
            match &pane.search {
                Some(s) => (s.items.clone(), Some((s.query.clone(), s.running))),
                None => (
                    visible(&pane.entries, &filter_text, hidden, pane.sort, pane.asc),
                    None,
                ),
            }
        };
        let diffs = if compare_on && searching.is_none() {
            let other = self.fm_pane(side.other());
            compare(&view, &other.entries)
        } else {
            HashMap::new()
        };
        {
            let pane = self.fm_pane_mut(side);
            pane.view = view.clone();
            if let Some(c) = pane.cursor {
                if c >= view.len() {
                    pane.cursor = view.len().checked_sub(1);
                }
            }
        }
        let pane = self.fm_pane(side);
        let loc = pane.loc.clone();
        let remote = matches!(loc, Loc::Remote(_));
        let label = self.fm_loc_label(&loc);
        let (loading, error) = (pane.loading, pane.error.clone());
        let (can_back, can_fwd, can_up) = (
            !pane.back.is_empty(),
            !pane.fwd.is_empty(),
            pane.parent().is_some(),
        );
        let selected = pane.selected.clone();
        let sel_size: u64 = view
            .iter()
            .filter(|e| selected.contains(&e.name) && !e.is_dir)
            .map(|e| e.size)
            .sum();
        let (dirs, files) = (
            view.iter().filter(|e| e.is_dir).count(),
            view.iter().filter(|e| !e.is_dir).count(),
        );
        let disk = pane.disk;
        let (sort, asc) = (pane.sort, pane.asc);
        let has_loc = loc != Loc::None;
        let starred = self
            .fm_bookmark_key(&loc)
            .and_then(|k| read_bookmarks().get(&k).cloned())
            .is_some_and(|l| l.contains(&pane.path));
        let scroll = pane.scroll.clone();
        let tag = side.tag();

        // Location switcher.
        let loc_btn = div()
            .id(SharedString::from(format!("fm-loc-{tag}")))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .max_w(px(220.))
            .rounded_md_tw()
            .px(px(8.))
            .py(px(4.))
            .bg(if active {
                t.accent_muted
            } else {
                t.bg_card_hover
            })
            .text_xs_tw()
            .medium()
            .text_color(if active { t.accent } else { t.text })
            .hover(|s| s.opacity(0.9))
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                this.fm_location_menu(side, ev.position(), cx)
            }))
            .child(
                icon(if loc == Loc::Local {
                    IconName::Home
                } else {
                    IconName::Server
                })
                .size(13.),
            )
            .child(div().truncate().child(label))
            .child(icon(IconName::ChevronDown).size(12.));

        let nav = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(self.fm_icon_btn(
                format!("fm-back-{tag}"),
                IconName::ArrowLeft,
                "Back",
                can_back,
                cx,
                move |this, _, _, cx| this.fm_back(side, cx),
            ))
            .when(can_fwd, |d| {
                d.child(self.fm_icon_btn(
                    format!("fm-fwd-{tag}"),
                    IconName::ArrowLeftRight,
                    "Forward",
                    true,
                    cx,
                    move |this, _, _, cx| this.fm_forward(side, cx),
                ))
            })
            .child(self.fm_icon_btn(
                format!("fm-up-{tag}"),
                IconName::ArrowUp,
                "Up a folder (Backspace)",
                can_up,
                cx,
                move |this, _, _, cx| this.fm_up(side, cx),
            ))
            .child(self.fm_icon_btn(
                format!("fm-home-{tag}"),
                IconName::Home,
                "Home",
                has_loc,
                cx,
                move |this, _, _, cx| this.fm_load(side, None, true, cx),
            ))
            .child(self.fm_icon_btn(
                format!("fm-refresh-{tag}"),
                IconName::RefreshCw,
                "Refresh (Ctrl+R)",
                has_loc,
                cx,
                move |this, _, _, cx| this.fm_refresh(side, cx),
            ));

        let path_bar = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(4.))
            .rounded_md_tw()
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.bg_card)
            .px(px(6.))
            .h(px(28.))
            .child(
                crate::ui::field::input_slot(bare_input(&path_input, true).text_xs_tw())
                    .flex_1()
                    .min_w_0(),
            )
            .child(
                div()
                    .id(SharedString::from(format!("fm-star-{tag}")))
                    .flex_none()
                    .px(px(4.))
                    .text_sm_tw()
                    .text_color(if starred { t.accent } else { t.text_muted })
                    .hover(|s| s.opacity(0.8))
                    .tooltip(crate::ui::tooltip::text("Bookmarks"))
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                        this.fm_bookmarks_menu(side, ev.position(), cx)
                    }))
                    .child(if starred { "★" } else { "☆" }),
            );

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .bg(if active { t.nav_active } else { t.bg_panel })
            .border_b_1()
            .border_color(t.border_subtle)
            .child(loc_btn)
            .child(nav)
            .child(path_bar);

        let tools = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(t.border_subtle)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md_tw()
                    .bg(t.bg_input)
                    .border_1()
                    .border_color(if crate::ui::field::is_focused(&filter, window, cx) {
                        t.accent
                    } else {
                        t.border_subtle
                    })
                    .child(icon(IconName::Search).size(13.).color(t.text_muted))
                    .child(
                        crate::ui::field::input_slot(bare_input(&filter, false).text_xs_tw())
                            .flex_1(),
                    ),
            )
            .child(self.fm_icon_btn(
                format!("fm-find-{tag}"),
                IconName::Search,
                "Find in subfolders…",
                has_loc,
                cx,
                move |this, _, _, cx| this.fm_search(side, cx),
            ))
            .child(self.fm_icon_btn(
                format!("fm-mkdir-{tag}"),
                IconName::Folder,
                "New folder (F7)",
                has_loc,
                cx,
                move |this, _, _, cx| this.fm_mkdir(side, false, cx),
            ))
            .child(self.fm_icon_btn(
                format!("fm-touch-{tag}"),
                IconName::Plus,
                "New file",
                has_loc,
                cx,
                move |this, _, _, cx| this.fm_mkdir(side, true, cx),
            ))
            .child(self.fm_icon_btn(
                format!("fm-term-{tag}"),
                IconName::SquareTerminal,
                "Open a terminal in this folder",
                has_loc,
                cx,
                move |this, _, w, cx| this.fm_terminal_here(side, w, cx),
            ))
            .child(
                div()
                    .id(SharedString::from(format!("fm-hidden-{tag}")))
                    .flex_none()
                    .rounded_md_tw()
                    .px(px(6.))
                    .py(px(3.))
                    .text_xs_tw()
                    .font_family("monospace")
                    .bg(if hidden {
                        t.accent_muted
                    } else {
                        gpui::transparent_black()
                    })
                    .text_color(if hidden { t.accent } else { t.text_muted })
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .tooltip(crate::ui::tooltip::text(if hidden {
                        "Hide dotfiles"
                    } else {
                        "Show dotfiles"
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let h = !this.fm().hidden;
                        this.fm_mut().hidden = h;
                        crate::kv::set(HIDDEN_KEY, if h { "1" } else { "0" });
                        cx.notify();
                    }))
                    .child(".*"),
            );

        // Column header (click to sort).
        let col = |id: &'static str,
                   label: &'static str,
                   key: SortKey,
                   w: Option<f32>,
                   cx: &mut Context<Self>| {
            let on = sort == key;
            let arrow = if on {
                if asc {
                    " ↑"
                } else {
                    " ↓"
                }
            } else {
                ""
            };
            let d = div()
                .id(SharedString::from(format!("{id}-{tag}")))
                .text_xs_tw()
                .text_color(if on { t.text } else { t.text_muted })
                .hover(|s| s.opacity(0.8))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let p = this.fm_pane_mut(side);
                    if p.sort == key {
                        p.asc = !p.asc;
                    } else {
                        p.sort = key;
                        p.asc = !matches!(key, SortKey::Modified | SortKey::Size);
                    }
                    cx.notify();
                }))
                .child(format!("{label}{arrow}"));
            match w {
                Some(w) => d.flex_none().w(px(w)),
                None => d.flex_1().min_w_0(),
            }
        };
        let columns = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(4.))
            .border_b_1()
            .border_color(t.border_subtle)
            .child(div().w(px(16.)).flex_none())
            .child(col("fm-col-name", "Name", SortKey::Name, None, cx))
            .child(col("fm-col-size", "Size", SortKey::Size, Some(72.), cx))
            .child(col(
                "fm-col-mod",
                "Modified",
                SortKey::Modified,
                Some(124.),
                cx,
            ))
            .when(remote || cfg!(unix), |d| {
                d.child(col(
                    "fm-col-kind",
                    "Permissions",
                    SortKey::Kind,
                    Some(86.),
                    cx,
                ))
            });

        // The list itself.
        let count = view.len();
        let diffs = Arc::new(diffs);
        let list: AnyElement = if loc == Loc::None {
            let sessions = self.fm_sessions();
            div()
                .flex()
                .flex_1()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .p(px(20.))
                .text_sm_tw()
                .text_color(t.text_muted)
                .child(icon(IconName::Server).size(28.).color(t.text_muted))
                .child(if sessions.is_empty() {
                    "Connect to a server to see its files here."
                } else {
                    "Pick a server for this side."
                })
                .child(
                    crate::ui::controls::button(SharedString::from(format!("fm-pick-{tag}")))
                        .primary()
                        .sm()
                        .label("Choose…")
                        .on_click({
                            let weak = cx.entity().downgrade();
                            move |ev, _, cx| {
                                let pos = ev.position();
                                let _ = weak
                                    .update(cx, |this, cx| this.fm_location_menu(side, pos, cx));
                            }
                        }),
                )
                .into_any_element()
        } else if let Some(e) = &error {
            div()
                .p(px(14.))
                .text_xs_tw()
                .text_color(t.danger)
                .child(e.clone())
                .into_any_element()
        } else if count == 0 {
            div()
                .p(px(14.))
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(if loading {
                    "Loading…"
                } else if searching.as_ref().is_some_and(|s| s.1) {
                    "Searching…"
                } else if searching.is_some() {
                    "Nothing found"
                } else if !filter_text.trim().is_empty() {
                    "No matches"
                } else {
                    "Empty folder"
                })
                .into_any_element()
        } else {
            let diffs = diffs.clone();
            uniform_list(
                SharedString::from(format!("fm-list-{tag}")),
                count,
                cx.processor(
                    move |this: &mut AppState, range: std::ops::Range<usize>, _w, cx| {
                        range
                            .map(|ix| this.fm_render_row(side, ix, &diffs, cx))
                            .collect::<Vec<_>>()
                    },
                ),
            )
            .track_scroll(&scroll)
            .flex_1()
            .min_h_0()
            .into_any_element()
        };

        let accent = t.accent;
        let search_bar = searching.map(|(q, running)| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .px(px(10.))
                .py(px(4.))
                .bg(t.accent_muted)
                .text_xs_tw()
                .text_color(t.accent)
                .child(if running {
                    format!("Searching for “{q}”…")
                } else {
                    format!("{count} found for “{q}” · double-click opens the folder")
                })
                .child(
                    div()
                        .id(SharedString::from(format!("fm-search-close-{tag}")))
                        .hover(|s| s.opacity(0.7))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.fm_pane_mut(side).search = None;
                            cx.notify();
                        }))
                        .child(icon(IconName::X).size(12.)),
                )
        });

        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(10.))
            .py(px(4.))
            .border_t_1()
            .border_color(t.border_subtle)
            .text_xs_tw()
            .text_color(t.text_muted)
            .child(if selected.is_empty() {
                format!(
                    "{dirs} {}, {files} {}",
                    if dirs == 1 { "folder" } else { "folders" },
                    if files == 1 { "file" } else { "files" }
                )
            } else {
                format!("{} selected · {}", selected.len(), format_size(sel_size))
            })
            .when_some(disk, |d, (free, total)| {
                d.child(format!(
                    "{} free of {}",
                    format_size(free),
                    format_size(total)
                ))
            });

        div()
            .id(SharedString::from(format!("fm-pane-{tag}")))
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .rounded_lg_tw()
            .border_1()
            .border_color(if active {
                with_alpha(t.accent, 0.6)
            } else {
                t.border_subtle
            })
            .bg(t.bg_panel)
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.fm_mut().active = side;
                    let f = this.fm().focus.clone();
                    if !window
                        .focused(cx)
                        .is_some_and(|h| h != f && h.contains_focused(window, cx))
                    {
                        window.focus(&f, cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                    // Empty space: the folder menu.
                    this.fm_mut().active = side;
                    this.fm_pane_mut(side).selected.clear();
                    this.fm_row_menu(side, ev.position, cx);
                }),
            )
            .drag_over::<DraggedFiles>(move |s, d, _, _| {
                if d.side != side {
                    s.border_color(accent).bg(with_alpha(accent, 0.06))
                } else {
                    s
                }
            })
            .drag_over::<ExternalPaths>(move |s, _, _, _| {
                s.border_color(accent).bg(with_alpha(accent, 0.06))
            })
            .on_drop(cx.listener(move |this, d: &DraggedFiles, _, cx| {
                if d.side != side {
                    this.fm_transfer(d.side, Some(d.names.clone()), None, false, cx);
                }
            }))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                this.fm_drop_external(side, paths.paths().to_vec(), None, cx);
            }))
            .child(header)
            .child(tools)
            .children(search_bar)
            .child(columns)
            .child(div().flex().flex_col().flex_1().min_h_0().child(list))
            .child(footer)
            .into_any_element()
    }

    pub(super) fn fm_render_row(
        &mut self,
        side: Side,
        ix: usize,
        diffs: &HashMap<String, Diff>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let pane = self.fm_pane(side);
        let Some(e) = pane.view.get(ix).cloned() else {
            return div().into_any_element();
        };
        let selected = pane.selected.contains(&e.name);
        let cursor = pane.cursor == Some(ix) && self.fm().active == side;
        let searching = pane.search.is_some();
        let diff = diffs.get(&e.name).copied();
        let (green, amber) = (crate::theme::css("#4ade80"), crate::theme::css("#fbbf24"));
        let tint = match diff {
            Some(Diff::OnlyHere) => Some((green, "only on this side")),
            Some(Diff::NewerHere) => Some((amber, "newer on this side")),
            Some(Diff::SizeDiffers) => Some((amber, "different size")),
            Some(Diff::OlderHere) => Some((t.text_muted, "older on this side")),
            _ => None,
        };
        let drag_names: Vec<String> = if selected {
            pane.selected.iter().cloned().collect()
        } else {
            vec![e.name.clone()]
        };
        let drag = DraggedFiles {
            side,
            names: drag_names.clone(),
        };
        let drag_label = if drag_names.len() == 1 {
            drag_names[0].clone()
        } else {
            format!("{} items", drag_names.len())
        };
        let accent = t.accent;
        let is_dir = e.is_dir;
        let name_for_drop = e.name.clone();
        let name_for_drop2 = e.name.clone();
        let entry = e.clone();
        let mut row = div()
            .id(SharedString::from(format!("fm-row-{}-{ix}", side.tag())))
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(ROW_H))
            .px(px(10.))
            .text_xs_tw()
            .border_1()
            .border_color(if cursor {
                with_alpha(t.accent, 0.5)
            } else {
                gpui::transparent_black()
            })
            .when(selected, |d| d.bg(with_alpha(t.accent, 0.16)))
            .when(!selected, |d| d.hover(move |s| s.bg(t.bg_card_hover)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let f = this.fm().focus.clone();
                    window.focus(&f, cx);
                    if this.fm_pane(side).search.is_some() && ev.click_count >= 2 {
                        // A search hit: go to its folder and select it.
                        let pane = this.fm_pane(side);
                        let full = pane.join(&entry.name);
                        let (dir, name) = match pane.loc {
                            Loc::Local => (
                                Path::new(&full)
                                    .parent()
                                    .map(|p| p.to_string_lossy().to_string())
                                    .unwrap_or_default(),
                                Path::new(&full)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_default(),
                            ),
                            _ => (
                                remote_parent(&full),
                                full.rsplit('/').next().unwrap_or("").to_string(),
                            ),
                        };
                        this.fm_load(side, Some(dir), true, cx);
                        this.fm_pane_mut(side).selected = [name].into();
                        return;
                    }
                    this.fm_click(side, ix, ev, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.fm_mut().active = side;
                    let pane = this.fm_pane_mut(side);
                    if !pane.selected.contains(&name_for_drop2) {
                        pane.selected = [name_for_drop2.clone()].into();
                    }
                    pane.cursor = Some(ix);
                    this.fm_row_menu(side, ev.position, cx);
                }),
            )
            .when(!searching, |d| {
                d.on_drag(drag, move |_, _, _, cx| {
                    let label = drag_label.clone();
                    cx.new(|_| DragFilesPreview { label })
                })
            })
            .child(icon(file_icon(&e)).size(15.).color(if e.is_dir {
                t.accent
            } else {
                t.text_muted
            }))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .child(div().truncate().text_color(t.text).child(e.name.clone()))
                    .when(e.is_link, |d| {
                        d.child(div().flex_none().text_color(t.text_muted).child("↪"))
                    })
                    .when_some(tint, |d, (c, why)| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("fm-diff-{}-{ix}", side.tag())))
                                .flex_none()
                                .size(px(7.))
                                .rounded_full()
                                .bg(c)
                                .tooltip(crate::ui::tooltip::text(why)),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(72.))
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
                    .flex_none()
                    .w(px(124.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_color(t.text_muted)
                    .child(format_time(e.mtime)),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(86.))
                    .font_family("monospace")
                    .text_color(t.text_muted)
                    .child(e.mode.map(|m| mode_string(m, e.is_dir)).unwrap_or_default()),
            );
        // Folders take drops: from the other pane or the desktop.
        if is_dir && !searching {
            row = row
                .drag_over::<DraggedFiles>(move |s, _, _, _| s.bg(with_alpha(accent, 0.22)))
                .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(with_alpha(accent, 0.22)))
                .on_drop(cx.listener(move |this, d: &DraggedFiles, _, cx| {
                    cx.stop_propagation();
                    if d.names.contains(&name_for_drop) && d.side == side {
                        return;
                    }
                    // Into this folder: same side moves it in, the other copies.
                    if d.side == side {
                        let names = d.names.clone();
                        let pane = this.fm_pane(side);
                        let (loc, dir) = (pane.loc.clone(), pane.path.clone());
                        let target = pane.join(&name_for_drop);
                        let core = bridge::core(cx);
                        cx.spawn(async move |this, cx| {
                            for n in names {
                                let from = match &loc {
                                    Loc::Local => {
                                        Path::new(&dir).join(&n).to_string_lossy().to_string()
                                    }
                                    _ => api_join(&dir, &n),
                                };
                                let to = match &loc {
                                    Loc::Local => {
                                        Path::new(&target).join(&n).to_string_lossy().to_string()
                                    }
                                    _ => api_join(&target, &n),
                                };
                                let r = match &loc {
                                    Loc::Local => {
                                        std::fs::rename(&from, &to).map_err(|e| e.to_string())
                                    }
                                    Loc::Remote(sid) => {
                                        let (c, s) = (core.clone(), sid.clone());
                                        bridge::run(
                                            async move { api::fm_rename(&c, s, from, to).await },
                                        )
                                        .await
                                    }
                                    Loc::None => Ok(()),
                                };
                                if let Err(e) = r {
                                    let _ = this.update(cx, |this, cx| {
                                        this.set_status(format!("Move failed: {e}"), cx)
                                    });
                                }
                            }
                            let _ =
                                this.update(cx, |this, cx| this.fm_refresh_where(&loc, &dir, cx));
                        })
                        .detach();
                    } else {
                        // The other pane's folder: copy into it.
                        let into = Some(name_for_drop.clone());
                        let names = Some(d.names.clone());
                        // fm_transfer copies from d.side into the other side,
                        // which is this one.
                        this.fm_transfer(d.side, names, into, false, cx);
                    }
                }))
                .on_drop(cx.listener({
                    let n = e.name.clone();
                    move |this, paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        this.fm_drop_external(side, paths.paths().to_vec(), Some(n.clone()), cx);
                    }
                }));
        }
        row.into_any_element()
    }

    /// The column between the panes: copy and move either way, compare,
    /// update.
    pub(super) fn fm_render_center(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let ready = self.fm().left.loc != Loc::None && self.fm().right.loc != Loc::None;
        let compare_on = self.fm().compare;
        let btn = |this: &AppState,
                   id: &'static str,
                   label: &'static str,
                   tip: &'static str,
                   enabled: bool,
                   on: bool,
                   cx: &mut Context<AppState>,
                   f: Box<dyn Fn(&mut AppState, &mut Context<AppState>)>| {
            let _ = this;
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .w(px(44.))
                .h(px(32.))
                .rounded_md_tw()
                .text_sm_tw()
                .medium()
                .bg(if on { t.accent_muted } else { t.bg_card })
                .border_1()
                .border_color(if on { t.accent } else { t.border_subtle })
                .text_color(if !enabled {
                    with_alpha(t.text_muted, 0.4)
                } else if on {
                    t.accent
                } else {
                    t.text
                })
                .when(enabled, |d| {
                    d.hover(move |s| s.bg(t.bg_card_hover))
                        .on_click(cx.listener(move |this, _, _, cx| f(this, cx)))
                })
                .tooltip(crate::ui::tooltip::text(tip))
                .child(label)
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .child(btn(
                self,
                "fm-c-copy-r",
                "→",
                "Copy selection to the right (F5)",
                ready,
                false,
                cx,
                Box::new(|this, cx| this.fm_transfer(Side::Left, None, None, false, cx)),
            ))
            .child(btn(
                self,
                "fm-c-copy-l",
                "←",
                "Copy selection to the left (F5)",
                ready,
                false,
                cx,
                Box::new(|this, cx| this.fm_transfer(Side::Right, None, None, false, cx)),
            ))
            .child(div().h(px(8.)))
            .child(btn(
                self,
                "fm-c-move-r",
                "⇒",
                "Move selection to the right (F6)",
                ready,
                false,
                cx,
                Box::new(|this, cx| this.fm_transfer(Side::Left, None, None, true, cx)),
            ))
            .child(btn(
                self,
                "fm-c-move-l",
                "⇐",
                "Move selection to the left (F6)",
                ready,
                false,
                cx,
                Box::new(|this, cx| this.fm_transfer(Side::Right, None, None, true, cx)),
            ))
            .child(div().h(px(8.)))
            .child(btn(
                self,
                "fm-c-compare",
                "≠",
                "Compare the two folders: dots mark what's only on one side or newer",
                ready,
                compare_on,
                cx,
                Box::new(|this, cx| {
                    let c = !this.fm().compare;
                    this.fm_mut().compare = c;
                    cx.notify();
                }),
            ))
            .child(btn(
                self,
                "fm-c-sync-r",
                "»",
                "Update the right side with what's new or changed on the left",
                ready,
                false,
                cx,
                Box::new(|this, cx| this.fm_sync(Side::Left, cx)),
            ))
            .child(btn(
                self,
                "fm-c-sync-l",
                "«",
                "Update the left side with what's new or changed on the right",
                ready,
                false,
                cx,
                Box::new(|this, cx| this.fm_sync(Side::Right, cx)),
            ))
            .child(div().h(px(8.)))
            .child(btn(
                self,
                "fm-c-live",
                "Live",
                "Upload files to the server as you save them here",
                self.live_ready(),
                self.live_on(),
                cx,
                Box::new(|this, cx| this.live_toggle(cx)),
            ))
            .into_any_element()
    }
}
