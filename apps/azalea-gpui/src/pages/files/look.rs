//! A quick look at a file without opening it: pictures and the start of
//! texts, beside the panes.

use super::*;

/// Pictures up to this size, and as much of a text.
const PICTURE: usize = 32 << 20;
const TEXT: usize = 256 << 10;

pub struct Look {
    pub(super) loc: Loc,
    pub(super) path: String,
    pub(super) entry: Entry,
    pub(super) kind: LookKind,
}

pub(super) enum LookKind {
    Loading,
    Text {
        text: SharedString,
        whole: bool,
    },
    Picture(Arc<gpui::Image>),
    /// Nothing to show, for this reason.
    Nothing(String),
}

impl AppState {
    /// Space, F3, or the eye.
    pub(super) fn fm_look(&mut self, side: Side, entry: Entry, cx: &mut Context<Self>) {
        self.fm_look_after(Duration::ZERO, side, entry, cx);
    }

    /// Goes along with the selection while it is open.
    pub(super) fn fm_look_follows(&mut self, side: Side, cx: &mut Context<Self>) {
        let Some(look) = &self.fm().look else {
            return;
        };
        let pane = self.fm_pane(side);
        let at = |entry: &Entry| look.loc == pane.loc && look.path == pane.join(&entry.name);
        if let Some(entry) = self.fm_current(side).filter(|entry| !at(entry)) {
            // Not every file that is only passed on the way.
            self.fm_look_after(Duration::from_millis(150), side, entry, cx);
        }
    }

    fn fm_look_after(&mut self, wait: Duration, side: Side, entry: Entry, cx: &mut Context<Self>) {
        if entry.is_dir {
            return;
        }
        let pane = self.fm_pane(side);
        let (loc, path) = (pane.loc.clone(), pane.join(&entry.name));
        let picture = image_format(&entry.name);
        let archive = is_archive(&entry.name);
        self.fm_mut().look = Some(Look {
            loc: loc.clone(),
            path: path.clone(),
            entry: entry.clone(),
            kind: if archive {
                LookKind::Nothing("An archive: several files packed into one.".into())
            } else {
                LookKind::Loading
            },
        });
        cx.notify();
        if archive {
            return;
        }
        let max = if picture.is_some() { PICTURE } else { TEXT };
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
                let here = this.update(cx, |this, _| {
                    let look = this.pages.files.as_ref().and_then(|f| f.look.as_ref());
                    look.is_some_and(|look| look.path == path)
                });
                if !here.unwrap_or(false) {
                    return;
                }
            }
            let from = path.clone();
            let bytes: Result<Vec<u8>, String> = match loc {
                Loc::Remote(sid) => {
                    bridge::run(async move { api::fm_read_head(&core, sid, from, max).await }).await
                }
                _ => {
                    bridge::blocking(move || {
                        use std::io::Read;
                        let mut bytes = Vec::new();
                        std::fs::File::open(from)
                            .and_then(|f| f.take(max as u64).read_to_end(&mut bytes))
                            .map(|_| bytes)
                            .map_err(|e| e.to_string())
                    })
                    .await
                }
            };
            let _ = this.update(cx, |this, cx| {
                let look = this.pages.files.as_mut().and_then(|f| f.look.as_mut());
                let Some(look) = look.filter(|l| l.path == path) else {
                    return;
                };
                let whole = bytes.as_ref().is_ok_and(|b| b.len() < max);
                look.kind = match (bytes, picture) {
                    (Err(err), _) => LookKind::Nothing(err),
                    (Ok(_), Some(_)) if !whole => {
                        LookKind::Nothing("This picture is too big for a quick look.".into())
                    }
                    (Ok(bytes), Some(format)) => {
                        LookKind::Picture(Arc::new(gpui::Image::from_bytes(format, bytes)))
                    }
                    (Ok(bytes), None) => match start_of_text(&bytes) {
                        Some(text) => LookKind::Text {
                            text: text.into(),
                            whole,
                        },
                        None => LookKind::Nothing(
                            "This isn't text or a picture, so there is nothing to see here.".into(),
                        ),
                    },
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn fm_render_look(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let look = self.fm().look.as_ref()?;
        let t = cx.az().clone();
        let body = match &look.kind {
            LookKind::Loading => div()
                .p_3()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child("Loading…")
                .into_any_element(),
            LookKind::Nothing(why) => div()
                .p_3()
                .text_xs_tw()
                .text_color(t.text_secondary)
                .child(why.clone())
                .into_any_element(),
            LookKind::Picture(picture) => div()
                .flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .p_2()
                .child(
                    gpui::img(picture.clone())
                        .max_w_full()
                        .max_h_full()
                        .object_fit(gpui::ObjectFit::Contain),
                )
                .into_any_element(),
            LookKind::Text { text, whole } => div()
                .id("fm-look-text")
                .flex_1()
                .min_h_0()
                .overflow_scroll()
                .p_3()
                .mono()
                .text_px(11.5)
                .text_color(t.text)
                .child(text.clone())
                .when(!whole, |d| {
                    d.child(
                        div()
                            .mt_2()
                            .text_color(t.text_muted)
                            .child("Only the start of it. Open it to see the rest."),
                    )
                })
                .into_any_element(),
        };
        let archive = is_archive(&look.entry.name) && matches!(look.loc, Loc::Remote(_));
        let text = matches!(look.kind, LookKind::Text { .. });
        let (loc, path) = (look.loc.clone(), look.path.clone());
        let entry = look.entry.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w(px(360.))
                .min_h_0()
                .rounded_lg_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_panel)
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(t.border_subtle)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_sm_tw()
                                        .medium()
                                        .text_color(t.text)
                                        .child(loc.name_of(&path)),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs_tw()
                                        .text_color(t.text_muted)
                                        .child(format!(
                                            "{} · {}",
                                            format_size(entry.size),
                                            format_time(entry.mtime)
                                        )),
                                ),
                        )
                        .when(text, |d| {
                            let (loc, path) = (loc.clone(), path.clone());
                            d.child(
                                button("fm-look-edit")
                                    .secondary()
                                    .bar()
                                    .label("Edit")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.fm_mut().look = None;
                                        this.doc_open(loc.clone(), path.clone(), None, cx)
                                    })),
                            )
                        })
                        .when(archive, |d| {
                            d.child(
                                button("fm-look-unpack")
                                    .secondary()
                                    .bar()
                                    .label("Unpack here")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let side = this.fm().active;
                                        this.fm_mut().look = None;
                                        this.fm_unpack(side, cx)
                                    })),
                            )
                        })
                        .when(!text, |d| {
                            d.child(self.fm_icon_btn(
                                "fm-look-open",
                                IconName::ExternalLink,
                                "Open in my app",
                                true,
                                cx,
                                move |this, _, _, cx| {
                                    this.open_with(loc.clone(), path.clone(), entry.size, cx)
                                },
                            ))
                        })
                        .child(self.fm_icon_btn(
                            "fm-look-close",
                            IconName::X,
                            "Close (Esc)",
                            true,
                            cx,
                            |this, _, _, cx| {
                                this.fm_mut().look = None;
                                cx.notify();
                            },
                        )),
                )
                .child(body)
                .into_any_element(),
        )
    }
}

/// The text a file starts with, or None when it isn't text. The end may be
/// cut in the middle of a letter.
fn start_of_text(bytes: &[u8]) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text.to_string()),
        Err(err) if err.error_len().is_none() => {
            Some(String::from_utf8_lossy(&bytes[..err.valid_up_to()]).into_owned())
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_cut_in_a_letter_is_still_text() {
        let whole = "caféé".as_bytes();
        assert_eq!(start_of_text(whole).as_deref(), Some("caféé"));
        assert_eq!(
            start_of_text(&whole[..whole.len() - 1]).as_deref(),
            Some("café")
        );
        assert_eq!(start_of_text(b"\x89PNG\r\n"), None);
        assert_eq!(start_of_text(b"a\0b"), None);
    }
}
