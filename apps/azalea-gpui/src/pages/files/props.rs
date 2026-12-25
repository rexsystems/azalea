//! Properties: where something is, how big, whose it is, and who may do what
//! with it, in words.

use super::*;

pub struct Props {
    pub(super) loc: Loc,
    pub(super) dir: String,
    pub(super) entries: Vec<Entry>,
    /// The permission bits being edited.
    pub(super) mode: u32,
    pub(super) recursive: bool,
    /// Bytes of folders, once counted.
    size: Option<Result<u64, String>>,
    busy: bool,
    /// The mode as digits, and "user:group".
    digits: Entity<InputState>,
    owner: Entity<InputState>,
}

/// "www-data:www-data", or numbers for who has no name.
fn owner_name(owner: Option<(u32, u32)>, names: Option<&api::Names>) -> String {
    let Some((uid, gid)) = owner else {
        return String::new();
    };
    let user = names.and_then(|n| n.users.get(&uid).cloned());
    let group = names.and_then(|n| n.groups.get(&gid).cloned());
    format!(
        "{}:{}",
        user.unwrap_or_else(|| uid.to_string()),
        group.unwrap_or_else(|| gid.to_string())
    )
}

impl Props {
    /// Windows has no permissions of this kind.
    fn can_change(&self) -> bool {
        matches!(self.loc, Loc::Remote(_)) || cfg!(unix)
    }
}

impl AppState {
    pub(super) fn fm_open_props(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = self.fm_pane(side).targets();
        let Some(first) = entries.first().cloned() else {
            return;
        };
        let pane = self.fm_pane(side);
        let (loc, dir) = (pane.loc.clone(), pane.path.clone());
        let fallback = if first.is_dir { 0o755 } else { 0o644 };
        let mode = first.mode.unwrap_or(fallback);
        let owner = owner_name(first.owner, self.files_names(&loc));
        let digits = cx.new(|cx| InputState::new(window, cx).default_value(format!("{mode:o}")));
        cx.subscribe(&digits, |this, input, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                let typed = u32::from_str_radix(value(&input, cx).trim(), 8);
                let props = this.pages.files.as_mut().and_then(|f| f.props.as_mut());
                if let (Ok(mode), Some(props)) = (typed, props) {
                    props.mode = mode & 0o7777;
                }
                cx.notify();
            }
        })
        .detach();
        let owner = cx.new(|cx| InputState::new(window, cx).default_value(owner));
        self.fm_mut().props = Some(Props {
            loc,
            dir,
            entries,
            mode,
            recursive: false,
            size: None,
            busy: false,
            digits,
            owner,
        });
        cx.notify();
    }

    fn fm_set_mode(&mut self, mode: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(props) = self.fm_mut().props.as_mut() {
            props.mode = mode;
            let digits = props.digits.clone();
            set_value(&digits, format!("{mode:o}"), window, cx);
        }
        cx.notify();
    }

    fn fm_count_size(&mut self, cx: &mut Context<Self>) {
        let Some(props) = self.fm_mut().props.as_mut() else {
            return;
        };
        props.size = Some(Err("Counting…".into()));
        let loc = props.loc.clone();
        let paths: Vec<String> = props
            .entries
            .iter()
            .map(|e| loc.join(&props.dir, &e.name))
            .collect();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let mut total = Ok(0u64);
            for path in paths {
                let size: Result<u64, String> = match loc.clone() {
                    Loc::Remote(sid) => {
                        let core = core.clone();
                        bridge::run(async move { api::fm_folder_size(&core, sid, path).await })
                            .await
                    }
                    _ => Ok(bridge::blocking(move || local_size(Path::new(&path))).await),
                };
                total = total.and_then(|sum| size.map(|n| sum + n));
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(p) = this.pages.files.as_mut().and_then(|f| f.props.as_mut()) {
                    p.size = Some(total);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn fm_apply_props(&mut self, cx: &mut Context<Self>) {
        let props = self.fm().props.as_ref();
        if props.is_none_or(|p| p.busy || !p.can_change()) {
            return;
        }
        let names = self
            .fm()
            .props
            .as_ref()
            .and_then(|p| self.files_names(&p.loc).cloned());
        let Some(props) = self.fm_mut().props.as_mut() else {
            return;
        };
        let owner = value(&props.owner, cx).trim().to_string();
        let props = self.fm_mut().props.as_mut().expect("still open");
        let first = &props.entries[0];
        let before = owner_name(first.owner, names.as_ref());
        let new_owner = (!owner.is_empty() && owner != before).then_some(owner);
        let (mode, recursive) = (props.mode, props.recursive);
        // Untouched permissions stay, also where several things differ.
        let new_mode = (first.mode != Some(mode) || recursive).then_some(mode);
        if new_owner.is_none() && new_mode.is_none() {
            self.fm_mut().props = None;
            return cx.notify();
        }
        props.busy = true;
        let (loc, dir) = (props.loc.clone(), props.dir.clone());
        let targets: Vec<(String, bool)> = props
            .entries
            .iter()
            .map(|e| (loc.join(&dir, &e.name), e.is_dir))
            .collect();
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            // Files in folders don't become programs only because folders
            // need that bit to be opened.
            let file_mode = mode & !0o111;
            let mut failed: Option<String> = None;
            for (path, is_dir) in targets {
                let deep = recursive && is_dir;
                let done = match loc.clone() {
                    Loc::Remote(sid) => {
                        let (core, owner) = (core.clone(), new_owner.clone());
                        bridge::run(async move {
                            if let Some(owner) = owner {
                                api::fm_chown(&core, sid.clone(), path.clone(), owner, deep)
                                    .await?;
                            }
                            if new_mode.is_some() {
                                let (files, dirs) = if is_dir {
                                    (file_mode, Some(mode))
                                } else {
                                    (mode, None)
                                };
                                api::fm_chmod(&core, sid, path, files, dirs, deep).await?;
                            }
                            Ok(())
                        })
                        .await
                    }
                    _ => {
                        bridge::blocking(move || {
                            local_chmod(Path::new(&path), mode, file_mode, deep)
                        })
                        .await
                    }
                };
                failed = failed.or(done.err());
            }
            let _ = this.update(cx, |this, cx| {
                match failed {
                    Some(err) => {
                        if let Some(p) = this.pages.files.as_mut().and_then(|f| f.props.as_mut()) {
                            p.busy = false;
                        }
                        this.fm_say(err, cx);
                    }
                    None => {
                        this.fm_mut().props = None;
                        this.fm_say("Permissions changed", cx);
                    }
                }
                this.fm_refresh_where(&loc, &dir, cx);
            });
        })
        .detach();
    }

    pub(super) fn fm_render_props(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let props = self.fm().props.as_ref()?;
        let t = cx.az().clone();
        let remote = matches!(props.loc, Loc::Remote(_));
        let names = self.files_names(&props.loc);
        let entries = &props.entries;
        let first = &entries[0];
        let (mode, one) = (props.mode, entries.len() == 1);
        let folders = entries.iter().any(|e| e.is_dir);
        let line = |k: &'static str, v: String| {
            div()
                .flex()
                .gap_3()
                .text_sm_tw()
                .child(
                    div()
                        .w(px(84.))
                        .flex_none()
                        .text_color(t.text_muted)
                        .child(k),
                )
                .child(div().min_w_0().flex_1().text_color(t.text).child(v))
        };
        let size = match &props.size {
            Some(Ok(n)) => format_size(*n),
            Some(Err(why)) => why.clone(),
            None if folders => String::new(),
            None => format_size(entries.iter().map(|e| e.size).sum()),
        };
        let owner = owner_name(first.owner, names);
        let (user, group) = owner.split_once(':').unwrap_or(("", ""));
        let as_root = props.loc.is_root()
            || names.is_some_and(|n| n.me.as_ref().is_some_and(|(uid, _)| *uid == 0));

        let can_change = props.can_change();
        let row = |who: &'static str, name: &str, shift: u32| {
            let bits = (mode >> shift) & 7;
            let mut row = div().flex().items_center().gap_3().py(px(5.)).child(
                div()
                    .w(px(130.))
                    .flex_none()
                    .text_sm_tw()
                    .text_color(t.text)
                    .truncate()
                    .child(if name.is_empty() {
                        who.to_string()
                    } else {
                        format!("{who}, {name}")
                    }),
            );
            let last = if first.is_dir { "Open" } else { "Run" };
            for (bit, label) in [(4u32, "Read"), (2, "Change"), (1, last)] {
                let (mask, on) = (bit << shift, bits & bit != 0);
                row = row.child(
                    div()
                        .id(SharedString::from(format!("fm-perm-{shift}-{bit}")))
                        .flex_none()
                        .w(px(64.))
                        .py(px(3.))
                        .rounded_md_tw()
                        .border_1()
                        .text_xs_tw()
                        .text_center()
                        .cursor_pointer()
                        .border_color(if on { t.accent } else { t.border_subtle })
                        .bg(if on {
                            t.accent_muted
                        } else {
                            gpui::transparent_black()
                        })
                        .text_color(if on { t.accent } else { t.text_muted })
                        .hover(|s| s.opacity(0.85))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.fm_set_mode(mode ^ mask, window, cx)
                        }))
                        .child(label),
                );
            }
            row.child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_xs_tw()
                    .text_color(t.text_secondary)
                    .child(can(bits, first.is_dir)),
            )
        };
        let presets: &[(u32, &str)] = if first.is_dir {
            &[
                (0o755, "Others can look inside"),
                (0o750, "Only the owner and the group"),
                (0o700, "Only the owner"),
            ]
        } else {
            &[
                (0o644, "Others can read"),
                (0o755, "A program anyone can run"),
                (0o640, "Only the owner and the group"),
                (0o600, "Only the owner"),
            ]
        };
        let mut choices = div().flex().flex_wrap().gap_2().mt_2();
        for (bits, label) in presets {
            let (bits, on) = (*bits, mode == *bits);
            choices = choices.child(
                div()
                    .id(SharedString::from(format!("fm-preset-{bits:o}")))
                    .rounded_md_tw()
                    .px(px(8.))
                    .py(px(3.))
                    .text_xs_tw()
                    .cursor_pointer()
                    .bg(if on { t.accent_muted } else { t.bg_card })
                    .text_color(if on { t.accent } else { t.text_secondary })
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.fm_set_mode(bits, window, cx)),
                    )
                    .child(*label),
            );
        }
        let title = if one {
            first.name.clone()
        } else {
            super::conflicts::count(entries.len(), "item")
        };
        let place = if one {
            props.loc.join(&props.dir, &first.name)
        } else {
            props.dir.clone()
        };
        let panel = crate::ui::overlay::dialog_panel(34., cx)
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_base_tw()
                    .semibold()
                    .truncate()
                    .text_color(t.text)
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(line("Where", place))
                    .child(div().flex().items_center().child(line("Size", size)).when(
                        folders && props.size.is_none(),
                        |d| {
                            d.child(
                                button("fm-props-size")
                                    .secondary()
                                    .bar()
                                    .label("Count it")
                                    .on_click(cx.listener(|this, _, _, cx| this.fm_count_size(cx))),
                            )
                        },
                    ))
                    .when(one, |d| d.child(line("Changed", exact_time(first.mtime))))
                    .when(!owner.is_empty() && one && !as_root, |d| {
                        d.child(line("Owner", format!("{user}, group {group}")))
                    }),
            )
            .when(as_root && remote, |d| {
                d.child(
                    crate::ui::field::text_field(&props.owner)
                        .label("Owner (user:group)")
                        .small(),
                )
            })
            .when(can_change, |d| {
                d.child(
                    div()
                        .rounded_lg_tw()
                        .border_1()
                        .border_color(t.border_subtle)
                        .px_3()
                        .py_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_sm_tw()
                                        .medium()
                                        .text_color(t.text)
                                        .child("Who can do what"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .text_xs_tw()
                                        .text_color(t.text_muted)
                                        .child(div().mono().child(mode_string(mode, first.is_dir)))
                                        .child(
                                            div()
                                                .w(px(64.))
                                                .px_2()
                                                .rounded_md_tw()
                                                .bg(t.bg_input)
                                                .child(crate::ui::field::input_slot(bare_input(
                                                    &props.digits,
                                                    true,
                                                ))),
                                        ),
                                ),
                        )
                        .child(row("Owner", user, 6))
                        .child(row("Group", group, 3))
                        .child(row("Everybody else", "", 0))
                        .child(choices),
                )
            })
            .when(can_change && folders, |d| {
                let weak = cx.entity().downgrade();
                d.child(
                    crate::ui::controls::checkbox(
                        "fm-props-rec",
                        "Also for everything inside",
                        props.recursive,
                    )
                    .description("Files inside don't become programs by this.")
                    .on_change(move |on, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            if let Some(p) = this.fm_mut().props.as_mut() {
                                p.recursive = on;
                            }
                            cx.notify();
                        });
                    }),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("fm-props-close")
                            .secondary()
                            .label(if can_change { "Cancel" } else { "Close" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.fm_mut().props = None;
                                cx.notify();
                            })),
                    )
                    .when(can_change, |d| {
                        d.child(
                            button("fm-props-apply")
                                .primary()
                                .disabled(props.busy)
                                .label(if props.busy { "Saving…" } else { "Save" })
                                .on_click(cx.listener(|this, _, _, cx| this.fm_apply_props(cx))),
                        )
                    }),
            );
        let weak = cx.entity().downgrade();
        Some(crate::ui::overlay::backdrop(
            "fm-props-backdrop",
            0.5,
            Some(Box::new(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.fm_mut().props = None;
                    cx.notify();
                });
            })),
            panel,
        ))
    }
}
