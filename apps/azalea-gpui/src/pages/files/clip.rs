//! Copy, cut and paste of files: between panes and folders, and from the
//! desktop's file manager.

use super::transfer::Parcel;
use super::*;

pub struct Clip {
    pub(super) loc: Loc,
    pub(super) parcels: Vec<Parcel>,
    pub(super) cut: bool,
    /// What the system clipboard got with it: when that has changed since,
    /// something else was copied.
    text: String,
}

impl AppState {
    pub(super) fn fm_clip(&mut self, side: Side, cut: bool, cx: &mut Context<Self>) {
        let parcels = self.fm_parcels(side, None);
        if parcels.is_empty() {
            return;
        }
        let paths: Vec<&str> = parcels.iter().map(|p| p.path.as_str()).collect();
        let text = paths.join("\n");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
        let what = if parcels.len() == 1 {
            format!("“{}”", parcels[0].entry.name)
        } else {
            format!("{} items", parcels.len())
        };
        let verb = if cut { "Cut" } else { "Copied" };
        self.fm_say(
            format!("{verb} {what}. Paste it into any folder, here or on another server."),
            cx,
        );
        self.fm_mut().clip = Some(Clip {
            loc: self.fm_pane(side).loc.clone(),
            parcels,
            cut,
            text,
        });
    }

    pub(super) fn fm_can_paste(&self, side: Side) -> bool {
        self.fm().clip.is_some() && self.fm_pane(side).ready()
    }

    pub(super) fn fm_paste(&mut self, side: Side, cx: &mut Context<Self>) {
        if !self.fm_pane(side).ready() {
            return;
        }
        self.fm_mut().notice = None;
        let system = cx.read_from_clipboard();
        let ours = self.fm().clip.as_ref().is_some_and(|clip| {
            // Files copied elsewhere since then may come without any text.
            system
                .as_ref()
                .is_none_or(|item| item.text().is_some_and(|text| text == clip.text))
        });
        if !ours {
            use crate::clipboard::Pasted;
            if let Some(Pasted::Files(paths)) = system.as_ref().and_then(crate::clipboard::classify)
            {
                self.fm_bring_in(side, paths, None, cx);
            }
            return;
        }
        let Some(clip) = self.fm().clip.as_ref() else {
            return;
        };
        let (from, parcels, cut) = (clip.loc.clone(), clip.parcels.clone(), clip.cut);
        if cut {
            self.fm_mut().clip = None;
        }
        let pane = self.fm_pane(side);
        let (to, dir) = (pane.loc.clone(), pane.path.clone());
        self.fm_send(from, parcels, to, dir, cut, cx);
    }

    /// Whether a row is cut and waits to be pasted elsewhere.
    pub(super) fn fm_is_cut(&self, loc: &Loc, path: &str) -> bool {
        self.fm()
            .clip
            .as_ref()
            .is_some_and(|c| c.cut && c.loc == *loc && c.parcels.iter().any(|p| p.path == path))
    }
}
