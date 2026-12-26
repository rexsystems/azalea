//! When files are already where new ones should go: asks once, before
//! anything is copied.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Replace,
    /// Go on with a copy that stopped halfway.
    Continue,
    KeepBoth,
    OnlyNewer,
    Skip,
}

/// Two things with the same name.
#[derive(Clone, Debug)]
pub struct Clash {
    pub new: Entry,
    pub old: Entry,
}

impl Clash {
    /// How much of the file arrived, in percent, when what is there looks
    /// like a copy of it that stopped halfway.
    fn halfway(&self) -> Option<u64> {
        const WORTH_IT: u64 = 1_000_000;
        let (new, old) = (&self.new, &self.old);
        let files = !new.is_dir && !old.is_dir;
        let shorter = old.size > 0 && old.size < new.size && new.size >= WORTH_IT;
        let later = old.mtime.zip(new.mtime).is_some_and(|(a, b)| a >= b);
        (files && shorter && later).then(|| old.size * 100 / new.size)
    }
}

/// None: cancelled.
type Then = Box<dyn FnOnce(&mut AppState, Option<Choice>, &mut Context<AppState>)>;

pub struct Asking {
    pub clashes: Vec<Clash>,
    /// Where they are going, for people.
    pub place: String,
    then: Then,
}

impl Asking {
    fn halfway(&self) -> Option<u64> {
        match self.clashes.as_slice() {
            [one] => one.halfway(),
            _ => None,
        }
    }

    fn folders(&self) -> bool {
        self.clashes.iter().any(|c| c.new.is_dir)
    }

    /// What can be done about it. The last one is what most people want.
    fn choices(&self) -> &'static [(&'static str, Choice)] {
        match (self.clashes.len(), self.folders(), self.halfway()) {
            (1, false, None) => &[
                ("Keep both", Choice::KeepBoth),
                ("Replace", Choice::Replace),
            ],
            (1, false, Some(_)) => &[
                ("Keep both", Choice::KeepBoth),
                ("Start over", Choice::Replace),
                ("Continue", Choice::Continue),
            ],
            (1, true, _) => &[
                ("Only add what's missing", Choice::Skip),
                ("Keep both", Choice::KeepBoth),
                ("Replace older files", Choice::OnlyNewer),
                ("Replace", Choice::Replace),
            ],
            _ => &[
                ("Only add what's missing", Choice::Skip),
                ("Keep both", Choice::KeepBoth),
                ("Replace older ones", Choice::OnlyNewer),
                ("Replace all", Choice::Replace),
            ],
        }
    }
}

/// "3 files" and the like.
pub(super) fn count(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

impl AppState {
    pub(super) fn fm_ask(
        &mut self,
        clashes: Vec<Clash>,
        place: String,
        then: impl FnOnce(&mut AppState, Option<Choice>, &mut Context<AppState>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.fm_mut().asking = Some(Asking {
            clashes,
            place,
            then: Box::new(then),
        });
        cx.notify();
    }

    pub(super) fn fm_answer(&mut self, choice: Option<Choice>, cx: &mut Context<Self>) {
        if let Some(asking) = self.fm_mut().asking.take() {
            (asking.then)(self, choice, cx);
        }
        cx.notify();
    }

    /// Enter in the dialog.
    pub(super) fn fm_accept_asking(&mut self, cx: &mut Context<Self>) {
        let asking = self.fm().asking.as_ref();
        let choice = asking.and_then(|a| Some(a.choices().last()?.1));
        self.fm_answer(choice, cx);
    }

    pub(super) fn fm_render_asking(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let asking = self.fm().asking.as_ref()?;
        let t = cx.az().clone();
        let n = asking.clashes.len();
        let folders = asking.folders();
        let halfway = asking.halfway();
        let title = if n == 1 {
            format!("“{}” is already there", asking.clashes[0].new.name)
        } else {
            format!("{n} of these are already there")
        };
        let about = |e: &Entry| {
            let size = if e.is_dir {
                "folder".to_string()
            } else {
                format_size(e.size)
            };
            let when = format_time(e.mtime);
            if when.is_empty() {
                size
            } else {
                format!("{size}, {when}")
            }
        };
        let mut list = div()
            .id("fm-ask-list")
            .mt_3()
            .max_h(px(220.))
            .overflow_y_scroll()
            .rounded_lg_tw()
            .border_1()
            .border_color(t.border_subtle);
        for (i, clash) in asking.clashes.iter().take(50).enumerate() {
            let age = clash.new.mtime.zip(clash.old.mtime);
            let (new_mark, old_mark) = match age {
                Some((new, old)) if new > old + 1 => (" · newer", ""),
                Some((new, old)) if old > new + 1 => ("", " · newer"),
                _ => ("", ""),
            };
            let side = |label: &str, e: &Entry, mark: &str| {
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .w(px(84.))
                            .text_color(t.text_muted)
                            .child(label.to_string()),
                    )
                    .child(
                        div()
                            .text_color(if mark.is_empty() {
                                t.text_secondary
                            } else {
                                t.host_green
                            })
                            .child(format!("{}{mark}", about(e))),
                    )
            };
            list = list.child(
                div()
                    .when(i > 0, |d| d.border_t_1().border_color(t.border_subtle))
                    .px_3()
                    .py_2()
                    .text_xs_tw()
                    .when(n > 1, |d| {
                        d.child(
                            div()
                                .truncate()
                                .text_sm_tw()
                                .text_color(t.text)
                                .child(clash.new.name.clone()),
                        )
                    })
                    .child(side("There now", &clash.old, old_mark))
                    .child(side("New one", &clash.new, new_mark)),
            );
        }
        let choices = asking.choices();
        let last = choices.len() - 1;
        let buttons = choices.iter().enumerate().map(|(i, (label, choice))| {
            let choice = *choice;
            let mut button = button(("fm-ask", i)).bar().label(*label);
            button = if i == last {
                button.primary()
            } else {
                button.secondary()
            };
            button.on_click(cx.listener(move |this, _, _, cx| this.fm_answer(Some(choice), cx)))
        });
        // Wide enough for the buttons to stay on one line.
        let width = if choices.len() > 3 { 40. } else { 35. };
        let panel = crate::ui::overlay::dialog_panel(width, cx)
            .child(
                div()
                    .text_base_tw()
                    .semibold()
                    .text_color(t.text)
                    .child(title),
            )
            .child(
                div()
                    .mt_1()
                    .text_sm_tw()
                    .text_color(t.text_secondary)
                    .child(if let Some(percent) = halfway {
                        format!(
                            "In {}. It looks like a copy that stopped at {percent}%.",
                            asking.place
                        )
                    } else if folders {
                        format!(
                            "In {}. Folders are put together: what is only there stays.",
                            asking.place
                        )
                    } else if n == 1 {
                        format!("In {}. What should happen with the old one?", asking.place)
                    } else {
                        format!("In {}. What should happen with the old ones?", asking.place)
                    }),
            )
            .child(list)
            .child(
                div()
                    .mt_4()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .child(
                        button("fm-ask-cancel")
                            .ghost()
                            .bar()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.fm_answer(None, cx))),
                    )
                    .children(buttons),
            );
        let weak = cx.entity().downgrade();
        Some(crate::ui::overlay::backdrop(
            "fm-ask-backdrop",
            0.5,
            Some(Box::new(move |_, cx| {
                let _ = weak.update(cx, |this, cx| this.fm_answer(None, cx));
            })),
            panel,
        ))
    }
}
