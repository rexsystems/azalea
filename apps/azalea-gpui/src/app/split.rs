//! Split view: any number of terminals (up to nine) tiled in a grid. Tabs
//! that share a `split_group` are shown together whenever one of them is
//! active. Handlers for adding panes (new host or an open tab), taking them
//! out, zooming one, moving between them, and the "Split terminal" picker.

use std::rc::Rc;

use gpui::{AnyElement, Context, SharedString, Window};

use crate::api::{self, Host};
use crate::app::keys::{
    CycleSplitLayout, FocusPaneDown, FocusPaneLeft, FocusPaneRight, FocusPaneUp, SplitPane,
    ZoomPane,
};
use crate::app::sessions::{DEFAULT_COLS, DEFAULT_ROWS};
use crate::app::{AppState, TabSession, TabStatus};
use crate::bridge;
use crate::ui::select_host::{select_host_dialog, OpenSessionOption, SelectHostProps};

/// The most terminals one split view shows at once (a 3×3 grid).
pub const MAX_SPLIT_PANES: usize = 9;

/// Which divider of the split grid is being dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitAxis {
    /// The divider between the first and second column.
    Columns,
    /// The divider between the first and second row.
    Rows,
}

/// Direction for moving the keyboard between panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneDirection {
    Left,
    Right,
    Up,
    Down,
}

/// How many columns the grid uses for `n` panes: 2 side by side, then a
/// near-square grid (2×2, 3×2, 3×3).
pub fn grid_columns(n: usize) -> usize {
    match n {
        0 | 1 => 1,
        2 => 2,
        _ => (n as f64).sqrt().ceil() as usize,
    }
}

/// The pane ids laid out row by row. A short last row stretches its panes.
pub fn grid_rows(ids: &[String]) -> Vec<Vec<String>> {
    let cols = grid_columns(ids.len()).max(1);
    ids.chunks(cols).map(|c| c.to_vec()).collect()
}

/// How the panes of a split are arranged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplitLayout {
    /// 2 side by side, then 2×2, 3×2, 3×3.
    #[default]
    Grid,
    /// All side by side.
    Columns,
    /// All stacked.
    Rows,
    /// The first pane big on the left, the rest stacked on the right.
    Main,
}

impl SplitLayout {
    pub const ALL: [SplitLayout; 4] = [Self::Grid, Self::Columns, Self::Rows, Self::Main];

    pub fn label(self) -> &'static str {
        match self {
            Self::Grid => "Grid",
            Self::Columns => "Columns",
            Self::Rows => "Rows",
            Self::Main => "Main + stack",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::Columns => "columns",
            Self::Rows => "rows",
            Self::Main => "main",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.as_str() == s)
    }

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|l| *l == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

const LAYOUT_KEY: &str = "azalea-split-layout";

pub fn stored_layout() -> SplitLayout {
    crate::kv::get(LAYOUT_KEY)
        .and_then(|s| SplitLayout::parse(&s))
        .unwrap_or_default()
}

/// The rows of a row-based layout (everything but Main).
pub fn layout_rows(ids: &[String], layout: SplitLayout) -> Vec<Vec<String>> {
    match layout {
        SplitLayout::Grid | SplitLayout::Main => grid_rows(ids),
        SplitLayout::Columns => vec![ids.to_vec()],
        SplitLayout::Rows => ids.iter().map(|id| vec![id.clone()]).collect(),
    }
}

/// Where each pane sits, in a 0..1 square: (id, left, top, right, bottom).
/// Only for moving the keyboard between panes, so ratios are ignored.
pub fn pane_rects(ids: &[String], layout: SplitLayout) -> Vec<(String, [f32; 4])> {
    if layout == SplitLayout::Main && ids.len() >= 2 {
        let rest = (ids.len() - 1) as f32;
        let mut out = vec![(ids[0].clone(), [0., 0., 0.5, 1.])];
        for (i, id) in ids[1..].iter().enumerate() {
            let i = i as f32;
            out.push((id.clone(), [0.5, i / rest, 1., (i + 1.) / rest]));
        }
        return out;
    }
    let rows = layout_rows(ids, layout);
    let n = rows.len() as f32;
    let mut out = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        let len = row.len() as f32;
        for (c, id) in row.iter().enumerate() {
            let (r, c) = (r as f32, c as f32);
            out.push((id.clone(), [c / len, r / n, (c + 1.) / len, (r + 1.) / n]));
        }
    }
    out
}

/// The pane next to `from` in a direction: the closest one past its edge,
/// preferring panes that overlap it sideways.
pub fn neighbour(rects: &[(String, [f32; 4])], from: &str, dir: PaneDirection) -> Option<String> {
    let [l, t, r, b] = rects.iter().find(|(id, _)| id == from)?.1;
    let (cx, cy) = ((l + r) / 2., (t + b) / 2.);
    const EPS: f32 = 1e-4;
    rects
        .iter()
        .filter(|(id, _)| id != from)
        .filter_map(|(id, [l2, t2, r2, b2])| {
            let (cx2, cy2) = ((l2 + r2) / 2., (t2 + b2) / 2.);
            let (ahead, overlap, along, across) = match dir {
                PaneDirection::Left => {
                    (*r2 <= l + EPS, *t2 < b && *b2 > t, l - r2, (cy - cy2).abs())
                }
                PaneDirection::Right => {
                    (*l2 >= r - EPS, *t2 < b && *b2 > t, l2 - r, (cy - cy2).abs())
                }
                PaneDirection::Up => (*b2 <= t + EPS, *l2 < r && *r2 > l, t - b2, (cx - cx2).abs()),
                PaneDirection::Down => {
                    (*t2 >= b - EPS, *l2 < r && *r2 > l, t2 - b, (cx - cx2).abs())
                }
            };
            ahead.then(|| {
                let score = along + across + if overlap { 0. } else { 10. };
                (score, id.clone())
            })
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, id)| id)
}

impl AppState {
    /// Every visible tab in the split group of `tab_id`, in tab order. Empty
    /// when the tab is not in a split (a group needs at least two panes).
    pub fn split_members_of(&self, tab_id: &str) -> Vec<String> {
        let Some(group) = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.split_group)
        else {
            return Vec::new();
        };
        let ids: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| !t.popped_out && t.split_group == Some(group))
            .map(|t| t.id.clone())
            .collect();
        if ids.len() < 2 {
            Vec::new()
        } else {
            ids
        }
    }

    /// The panes shown together with the active tab.
    pub fn active_split_members(&self) -> Vec<String> {
        match self.active_tab_id.as_deref() {
            Some(id) => self.split_members_of(id),
            None => Vec::new(),
        }
    }

    pub fn active_in_split(&self) -> bool {
        !self.active_split_members().is_empty()
    }

    fn new_split_group(&mut self) -> u64 {
        self.next_split_group += 1;
        self.next_split_group
    }

    /// Keeps the split groups sane after any change to tabs: popped-out tabs
    /// leave their group, groups of one dissolve, members sit next to each
    /// other in the tab bar, and a zoom on a pane that left goes away.
    pub fn normalize_splits(&mut self) {
        let mut counts: std::collections::HashMap<u64, usize> = Default::default();
        for t in self.tabs.iter_mut() {
            if t.popped_out {
                t.split_group = None;
            }
            if let Some(g) = t.split_group {
                *counts.entry(g).or_insert(0) += 1;
            }
        }
        for t in self.tabs.iter_mut() {
            if let Some(g) = t.split_group {
                if counts.get(&g).copied().unwrap_or(0) < 2 {
                    t.split_group = None;
                }
            }
        }
        let mut done: std::collections::HashSet<u64> = Default::default();
        let mut ordered = Vec::with_capacity(self.tabs.len());
        for tab in &self.tabs {
            match tab.split_group {
                None => ordered.push(tab.clone()),
                Some(g) => {
                    if done.insert(g) {
                        ordered.extend(
                            self.tabs
                                .iter()
                                .filter(|t| t.split_group == Some(g))
                                .cloned(),
                        );
                    }
                }
            }
        }
        self.tabs = ordered;
        if let Some(z) = self.split_zoomed.clone() {
            if self.split_members_of(&z).is_empty() {
                self.split_zoomed = None;
            }
        }
        if self.active_split_members().len() < 2 {
            self.split_ratio = self.split_ratio.clamp(0.22, 0.78);
        }
    }

    /// The tab bar's split button and Alt+Shift+D: pick another terminal to
    /// add to the grid.
    pub fn split_active_tab(&mut self, cx: &mut Context<Self>) {
        if self.active_tab().is_none() {
            return;
        }
        let members = self.active_split_members();
        if members.len() >= MAX_SPLIT_PANES {
            self.set_status(
                format!("Split view shows up to {MAX_SPLIT_PANES} terminals"),
                cx,
            );
            return;
        }
        self.split_picker_open = true;
        cx.notify();
    }

    /// Breaks the active split apart (every tab stays open).
    pub fn unsplit_active(&mut self, cx: &mut Context<Self>) {
        let members = self.active_split_members();
        if members.is_empty() {
            return;
        }
        for t in self.tabs.iter_mut() {
            if members.contains(&t.id) {
                t.split_group = None;
            }
        }
        self.split_zoomed = None;
        self.split_ratio = 0.5;
        self.split_row_ratio = 0.5;
        self.normalize_splits();
        self.focus_active_terminal(cx);
        cx.notify();
    }

    /// Takes one pane out of the grid. The tab stays open in the tab bar.
    pub fn remove_from_split(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let members = self.split_members_of(tab_id);
        if members.is_empty() {
            return;
        }
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            t.split_group = None;
        }
        // Keep looking at what is left of the grid.
        if self.active_tab_id.as_deref() == Some(tab_id) {
            self.active_tab_id = members.iter().find(|id| id.as_str() != tab_id).cloned();
        }
        self.normalize_splits();
        // The removed tab sits right after the grid, not in the middle of it.
        if let Some(index) = self.tabs.iter().position(|t| t.id == tab_id) {
            let tab = self.tabs.remove(index);
            let last = self
                .tabs
                .iter()
                .rposition(|t| members.contains(&t.id))
                .map(|i| i + 1)
                .unwrap_or(self.tabs.len());
            self.tabs.insert(last.min(self.tabs.len()), tab);
        }
        self.after_view_change(cx);
        self.focus_active_terminal(cx);
        cx.notify();
    }

    /// Zoom: the pane fills the grid until toggled back.
    pub fn toggle_zoom_pane(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if self.split_members_of(tab_id).is_empty() {
            return;
        }
        if self.split_zoomed.as_deref() == Some(tab_id)
            && self.active_tab_id.as_deref() == Some(tab_id)
        {
            self.split_zoomed = None;
        } else {
            self.split_zoomed = Some(tab_id.to_string());
            self.active_tab_id = Some(tab_id.to_string());
        }
        self.after_view_change(cx);
        if let Some(view) = self.terminal_views.get(tab_id) {
            view.update(cx, |view, cx| view.request_focus(cx));
        }
        cx.notify();
    }

    /// Makes a pane the active one and gives it the keyboard.
    pub fn focus_pane(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if self.active_tab_id.as_deref() != Some(tab_id) {
            self.active_tab_id = Some(tab_id.to_string());
            self.after_view_change(cx);
        }
        if let Some(view) = self.terminal_views.get(tab_id) {
            view.update(cx, |view, cx| view.request_focus(cx));
        }
        cx.notify();
    }

    /// Alt+Shift+arrows: move the keyboard to the neighbouring pane.
    pub fn focus_pane_in_direction(&mut self, dir: PaneDirection, cx: &mut Context<Self>) {
        let members = self.active_split_members();
        let Some(active) = self.active_tab_id.clone() else {
            return;
        };
        if members.is_empty() {
            return;
        }
        let rects = pane_rects(&members, self.split_layout);
        if let Some(id) = neighbour(&rects, &active, dir) {
            self.split_zoomed = None;
            self.focus_pane(&id, cx);
        }
    }

    /// Alt+Shift+L and the tab bar button: the next layout.
    pub fn set_split_layout(&mut self, layout: SplitLayout, cx: &mut Context<Self>) {
        self.split_layout = layout;
        crate::kv::set(LAYOUT_KEY, layout.as_str());
        self.set_status(format!("Split layout: {}", layout.label()), cx);
        cx.notify();
    }

    pub fn on_cycle_split_layout(
        &mut self,
        _: &CycleSplitLayout,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_in_split() {
            self.set_split_layout(self.split_layout.next(), cx);
        }
    }

    /// splitSessionOptions: the other open tabs that can join the grid.
    pub fn split_session_options(&self) -> Vec<OpenSessionOption> {
        let active = self.active_tab_id.as_deref();
        let members = self.active_split_members();
        self.tabs
            .iter()
            .filter(|t| !t.popped_out && Some(t.id.as_str()) != active && !members.contains(&t.id))
            .map(|t| {
                let local = api::is_local_session(&t.id);
                OpenSessionOption {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    subtitle: if local {
                        "Local terminal".into()
                    } else {
                        format!("{}@{}:{}", t.username, t.hostname, t.port)
                    },
                    local,
                }
            })
            .collect()
    }

    /// The group the active tab is in, creating one if it has none.
    fn anchor_group(&mut self, anchor_id: &str) -> Option<u64> {
        let existing = self
            .tabs
            .iter()
            .find(|t| t.id == anchor_id)?
            .split_group
            .filter(|_| !self.split_members_of(anchor_id).is_empty());
        let group = match existing {
            Some(g) => g,
            None => self.new_split_group(),
        };
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == anchor_id) {
            t.split_group = Some(group);
        }
        Some(group)
    }

    /// Where a new member of `group` goes in the tab list: after the last one.
    fn after_last_member(&self, group: u64) -> usize {
        self.tabs
            .iter()
            .rposition(|t| t.split_group == Some(group))
            .map(|i| i + 1)
            .unwrap_or(self.tabs.len())
    }

    /// openSplitSession: connect to `host` in a new tab added to the grid.
    pub fn open_split_session(&mut self, host: Host, cx: &mut Context<Self>) {
        let Some(anchor_id) = self.active_tab_id.clone() else {
            return;
        };
        // "Split here": the new pane follows the anchor's folder.
        let cd = self
            .split_cd_for_host
            .take()
            .filter(|(host_id, _)| *host_id == host.id)
            .map(|(_, dir)| dir);
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let mut target = host.clone();
            if Self::host_needs_key(&host) {
                let Some(rx) = this
                    .update(cx, |this, cx| this.pick_key_for_host(host.clone(), cx))
                    .ok()
                    .flatten()
                else {
                    return;
                };
                let Some(key_id) = rx.await.ok().flatten() else {
                    return;
                };
                let updated = api::update_host(
                    &core,
                    host.id.clone(),
                    api::UpdateHostInput {
                        auth_type: Some("key".into()),
                        key_id: Some(Some(key_id)),
                        ..Default::default()
                    },
                );
                match updated {
                    Ok(h) => {
                        target = h;
                        let _ = this.update(cx, |this, cx| this.refresh_hosts(cx));
                    }
                    Err(err) => {
                        let _ = this.update(cx, |this, cx| {
                            this.set_status(format!("Split failed: {}", bridge::clean_err(err)), cx)
                        });
                        return;
                    }
                }
            }

            let host_id = target.id.clone();
            let core2 = core.clone();
            let prepared =
                bridge::run(async move { api::prepare_ssh(&core2, host_id).await }).await;
            let session_id = match prepared {
                Ok(id) => id,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.set_status(format!("Split failed: {err}"), cx)
                    });
                    return;
                }
            };
            let linked = this
                .update(cx, |this, cx| {
                    // The anchor may have closed while the key picker was up.
                    if !this.tabs.iter().any(|t| t.id == anchor_id) {
                        return false;
                    }
                    if this.split_members_of(&anchor_id).len() >= MAX_SPLIT_PANES {
                        return false;
                    }
                    let Some(group) = this.anchor_group(&anchor_id) else {
                        return false;
                    };
                    let at = this.after_last_member(group);
                    this.tabs.insert(
                        at,
                        TabSession {
                            id: session_id.clone(),
                            host_id: target.id.clone(),
                            title: target.name.clone(),
                            hostname: target.hostname.clone(),
                            port: target.port,
                            username: target.username.clone(),
                            status: TabStatus::Connecting,
                            error: None,
                            logs: vec!["Starting session...".into()],
                            had_connected: false,
                            split_group: Some(group),
                            popped_out: false,
                        },
                    );
                    this.split_zoomed = None;
                    this.normalize_splits();
                    this.ensure_terminal(&session_id, false, cx);
                    if let Some(dir) = cd.clone() {
                        this.cd_when_ready(&session_id, dir, cx);
                    }
                    // The new pane takes the keyboard (and so becomes the
                    // active tab).
                    this.active_tab_id = Some(session_id.clone());
                    if let Some(view) = this.terminal_views.get(&session_id) {
                        view.update(cx, |view, cx| view.request_focus(cx));
                    }
                    this.after_tabs_changed(cx);
                    this.after_view_change(cx);
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !linked {
                let sid = session_id.clone();
                let _ = bridge::run(async move { api::disconnect_ssh(&core, sid).await }).await;
                return;
            }
            let sid = session_id.clone();
            let core2 = core.clone();
            let started = bridge::run(async move {
                api::start_ssh(&core2, sid, DEFAULT_COLS, DEFAULT_ROWS).await
            })
            .await;
            if let Err(err) = started {
                let _ = this.update(cx, |this, cx| {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == session_id) {
                        tab.status = TabStatus::Error;
                        tab.error = Some(err.clone());
                        tab.logs = vec![format!("Failed to start session: {err}")];
                    }
                    this.set_status(format!("Split failed: {err}"), cx);
                });
            }
        })
        .detach();
    }

    /// Puts `tab_id` in `anchor_id`'s grid, right after its panes.
    pub fn join_split(&mut self, anchor_id: &str, tab_id: &str, cx: &mut Context<Self>) {
        if self.split_members_of(anchor_id).len() >= MAX_SPLIT_PANES {
            return;
        }
        let Some(group) = self.anchor_group(anchor_id) else {
            return;
        };
        if let Some(index) = self.tabs.iter().position(|t| t.id == tab_id) {
            let mut tab = self.tabs.remove(index);
            tab.split_group = Some(group);
            let at = self.after_last_member(group);
            self.tabs.insert(at, tab);
        }
        self.split_zoomed = None;
        self.normalize_splits();
        self.active_tab_id = Some(tab_id.to_string());
        self.after_view_change(cx);
        cx.notify();
    }

    /// splitWithExistingTab: add an open tab to the active tab's grid.
    pub fn split_with_existing_tab(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let Some(anchor_id) = self.active_tab_id.clone() else {
            return;
        };
        if anchor_id == session_id {
            return;
        }
        let mate_ok = self
            .tabs
            .iter()
            .any(|t| t.id == session_id && !t.popped_out);
        if !mate_ok || !self.tabs.iter().any(|t| t.id == anchor_id) {
            return;
        }
        if self.split_members_of(&anchor_id).len() >= MAX_SPLIT_PANES {
            return;
        }
        let Some(group) = self.anchor_group(&anchor_id) else {
            return;
        };
        // The mate leaves whatever grid it was in and joins this one.
        if let Some(index) = self.tabs.iter().position(|t| t.id == session_id) {
            let mut mate = self.tabs.remove(index);
            mate.split_group = Some(group);
            let at = self.after_last_member(group);
            self.tabs.insert(at, mate);
        }
        self.split_zoomed = None;
        self.normalize_splits();
        self.viewing_terminal = true;
        // The pane that just appeared takes the keyboard.
        self.active_tab_id = Some(session_id.to_string());
        self.after_view_change(cx);
        if let Some(view) = self.terminal_views.get(session_id) {
            view.update(cx, |view, cx| view.request_focus(cx));
        }
        cx.notify();
    }

    /// "Connect all in a grid": every host (up to nine) in one split view.
    /// Hosts that still need a key picked are skipped (one picker per host
    /// would be a pile of dialogs); open those on their own.
    pub fn open_hosts_in_grid(&mut self, hosts: Vec<Host>, cx: &mut Context<Self>) {
        let (ready, need_key): (Vec<Host>, Vec<Host>) =
            hosts.into_iter().partition(|h| !Self::host_needs_key(h));
        let extra = ready.len().saturating_sub(MAX_SPLIT_PANES);
        let ready: Vec<Host> = ready.into_iter().take(MAX_SPLIT_PANES).collect();
        let mut notes = Vec::new();
        if !need_key.is_empty() {
            notes.push(format!("{} need a key picked first", need_key.len()));
        }
        if extra > 0 {
            notes.push(format!("{extra} over the {MAX_SPLIT_PANES}-pane limit"));
        }
        match ready.len() {
            0 => {
                self.set_status(format!("Nothing to open ({})", notes.join(", ")), cx);
                return;
            }
            1 => {
                self.connect_host(ready[0].clone(), cx);
                return;
            }
            _ => {}
        }
        let group = self.new_split_group();
        let core = bridge::core(cx);
        let total = ready.len();
        cx.spawn(async move |this, cx| {
            // Prepare in order so the grid matches the order of the list.
            let mut started = Vec::new();
            for host in ready {
                let host_id = host.id.clone();
                let core2 = core.clone();
                let prepared =
                    bridge::run(async move { api::prepare_ssh(&core2, host_id).await }).await;
                let session_id = match prepared {
                    Ok(id) => id,
                    Err(err) => {
                        let name = host.name.clone();
                        let _ = this
                            .update(cx, |this, cx| this.set_status(format!("{name}: {err}"), cx));
                        continue;
                    }
                };
                let sid = session_id.clone();
                let ok = this
                    .update(cx, |this, cx| {
                        let at = this.after_last_member(group);
                        this.tabs.insert(
                            at,
                            TabSession {
                                id: sid.clone(),
                                host_id: host.id.clone(),
                                title: host.name.clone(),
                                hostname: host.hostname.clone(),
                                port: host.port,
                                username: host.username.clone(),
                                status: TabStatus::Connecting,
                                error: None,
                                logs: vec!["Starting session...".into()],
                                had_connected: false,
                                split_group: Some(group),
                                popped_out: false,
                            },
                        );
                        this.ensure_terminal(&sid, false, cx);
                        let first = !this
                            .split_members_of(&sid)
                            .iter()
                            .any(|m| this.active_tab_id.as_deref() == Some(m.as_str()));
                        if first {
                            this.active_tab_id = Some(sid.clone());
                        }
                        this.split_zoomed = None;
                        this.viewing_terminal = true;
                        this.after_tabs_changed(cx);
                        this.after_view_change(cx);
                        cx.notify();
                    })
                    .is_ok();
                if ok {
                    started.push(session_id);
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.normalize_splits();
                let msg = format!("Opened {} of {total} in a grid", started.len());
                if notes.is_empty() {
                    this.set_status(msg, cx);
                } else {
                    this.set_status(format!("{msg} · {}", notes.join(", ")), cx);
                }
            });
            // Connect all at once.
            for sid in started {
                let core2 = core.clone();
                let this2 = this.clone();
                cx.spawn(async move |cx| {
                    let id = sid.clone();
                    let result = bridge::run(async move {
                        api::start_ssh(&core2, id, DEFAULT_COLS, DEFAULT_ROWS).await
                    })
                    .await;
                    if let Err(err) = result {
                        let _ = this2.update(cx, |this, cx| {
                            if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == sid) {
                                tab.status = TabStatus::Error;
                                tab.error = Some(err.clone());
                                tab.logs = vec![format!("Failed to start session: {err}")];
                            }
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
        })
        .detach();
    }

    pub fn on_split_pane(&mut self, _: &SplitPane, _: &mut Window, cx: &mut Context<Self>) {
        if self.command_palette_open || !self.viewing_terminal {
            return;
        }
        self.split_active_tab(cx);
    }

    pub fn on_zoom_pane(&mut self, _: &ZoomPane, _: &mut Window, cx: &mut Context<Self>) {
        if !self.viewing_terminal {
            return;
        }
        if let Some(id) = self.active_tab_id.clone() {
            self.toggle_zoom_pane(&id, cx);
        }
    }

    pub fn on_focus_pane_left(
        &mut self,
        _: &FocusPaneLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_pane_in_direction(PaneDirection::Left, cx);
    }

    pub fn on_focus_pane_right(
        &mut self,
        _: &FocusPaneRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_pane_in_direction(PaneDirection::Right, cx);
    }

    pub fn on_focus_pane_up(&mut self, _: &FocusPaneUp, _: &mut Window, cx: &mut Context<Self>) {
        self.focus_pane_in_direction(PaneDirection::Up, cx);
    }

    pub fn on_focus_pane_down(
        &mut self,
        _: &FocusPaneDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_pane_in_direction(PaneDirection::Down, cx);
    }
}

/// `<SelectHostDialog title="Split terminal">`.
pub fn render_split_picker(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    if !state.split_picker_open {
        return None;
    }
    if state.active_tab().is_none() {
        state.split_picker_open = false;
        return None;
    }
    let view = cx.entity();
    let view2 = view.clone();
    let view3 = view.clone();
    Some(select_host_dialog(
        SelectHostProps {
            id: "split-picker",
            title: "Split terminal".into(),
            message: Some(SharedString::from(
                "Pick an open terminal or start another host to add to this view.",
            )),
            hosts: state.hosts.clone(),
            sessions: state.split_session_options(),
            busy: false,
            result: None,
            on_select: Rc::new(move |host, _, cx| {
                view.update(cx, |this, cx| {
                    this.split_picker_open = false;
                    this.open_split_session(host, cx);
                    cx.notify();
                })
            }),
            on_select_session: Some(Rc::new(move |id, _, cx| {
                view2.update(cx, |this, cx| {
                    this.split_picker_open = false;
                    this.split_with_existing_tab(&id, cx);
                })
            })),
            on_cancel: Rc::new(move |_, cx| {
                view3.update(cx, |this, cx| {
                    this.split_picker_open = false;
                    this.focus_active_terminal(cx);
                    cx.notify();
                })
            }),
        },
        window,
        cx,
    ))
}

/// What is dragged when a pane header or a tab is picked up.
#[derive(Clone)]
pub struct DraggedPane {
    pub id: String,
    pub title: String,
}

/// The pill that follows the pointer while dragging.
pub struct DragPreview {
    title: String,
}

impl gpui::Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        use crate::theme::ActiveAz;
        use crate::ui::style::Tw;
        use gpui::{div, px, ParentElement, Styled};
        let t = cx.az().clone();
        div()
            .rounded_md_tw()
            .border_1()
            .border_color(t.accent)
            .bg(t.bg_panel)
            .px(px(10.))
            .py(px(4.))
            .text_xs_tw()
            .text_color(t.text)
            .shadow(crate::ui::overlay::shadow_xl(cx))
            .child(self.title.clone())
    }
}

pub fn drag_preview(dragged: &DraggedPane, cx: &mut gpui::App) -> gpui::Entity<DragPreview> {
    use gpui::AppContext;
    cx.new(|_| DragPreview {
        title: dragged.title.clone(),
    })
}

impl AppState {
    /// A pane or tab dropped on a pane: inside one grid they swap places;
    /// a tab from elsewhere joins the grid where it was dropped.
    pub fn drop_on_pane(&mut self, dragged: &str, target: &str, cx: &mut Context<Self>) {
        if dragged == target {
            return;
        }
        let members = self.split_members_of(target);
        if members.is_empty() {
            return;
        }
        let Some(group) = self
            .tabs
            .iter()
            .find(|t| t.id == target)
            .and_then(|t| t.split_group)
        else {
            return;
        };
        if members.iter().any(|m| m == dragged) {
            let a = self.tabs.iter().position(|t| t.id == dragged);
            let b = self.tabs.iter().position(|t| t.id == target);
            if let (Some(a), Some(b)) = (a, b) {
                self.tabs.swap(a, b);
            }
        } else {
            if members.len() >= MAX_SPLIT_PANES {
                self.set_status(
                    format!("Split view shows up to {MAX_SPLIT_PANES} terminals"),
                    cx,
                );
                return;
            }
            let Some(from) = self.tabs.iter().position(|t| t.id == dragged) else {
                return;
            };
            if self.tabs[from].popped_out {
                return;
            }
            let mut tab = self.tabs.remove(from);
            tab.split_group = Some(group);
            let at = self
                .tabs
                .iter()
                .position(|t| t.id == target)
                .unwrap_or(self.tabs.len());
            self.tabs.insert(at, tab);
        }
        self.split_zoomed = None;
        self.normalize_splits();
        self.active_tab_id = Some(dragged.to_string());
        self.viewing_terminal = true;
        self.after_view_change(cx);
        self.after_tabs_changed(cx);
        if let Some(view) = self.terminal_views.get(dragged) {
            view.update(cx, |view, cx| view.request_focus(cx));
        }
        cx.notify();
    }

    /// A tab dropped on another tab in the tab bar: it moves there.
    pub fn drop_on_tab(&mut self, dragged: &str, target: &str, cx: &mut Context<Self>) {
        if dragged == target {
            return;
        }
        let Some(from) = self.tabs.iter().position(|t| t.id == dragged) else {
            return;
        };
        let to = self.tabs.iter().position(|t| t.id == target);
        let Some(to) = to else {
            return;
        };
        let tab = self.tabs.remove(from);
        // Dropping rightwards lands after the target, leftwards before it.
        let at = if from < to {
            to
        } else {
            to.min(self.tabs.len())
        };
        self.tabs.insert(at.min(self.tabs.len()), tab);
        self.normalize_splits();
        self.after_tabs_changed(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: usize) -> Vec<String> {
        (0..n).map(|i| i.to_string()).collect()
    }

    fn shape(n: usize) -> Vec<usize> {
        grid_rows(&ids(n)).iter().map(|r| r.len()).collect()
    }

    #[test]
    fn grid_shapes() {
        assert_eq!(shape(2), vec![2]);
        assert_eq!(shape(3), vec![2, 1]);
        assert_eq!(shape(4), vec![2, 2]);
        assert_eq!(shape(5), vec![3, 2]);
        assert_eq!(shape(6), vec![3, 3]);
        assert_eq!(shape(7), vec![3, 3, 1]);
        assert_eq!(shape(9), vec![3, 3, 3]);
    }

    #[test]
    fn neighbours_in_every_layout() {
        let ids = ids(4);
        let n = |layout, from: &str, dir| neighbour(&pane_rects(&ids, layout), from, dir);
        // Grid 2×2: 0 1 / 2 3
        assert_eq!(
            n(SplitLayout::Grid, "0", PaneDirection::Right).as_deref(),
            Some("1")
        );
        assert_eq!(
            n(SplitLayout::Grid, "1", PaneDirection::Down).as_deref(),
            Some("3")
        );
        assert_eq!(n(SplitLayout::Grid, "0", PaneDirection::Left), None);
        // Main: 0 | 1/2/3
        assert_eq!(
            n(SplitLayout::Main, "0", PaneDirection::Right).as_deref(),
            Some("2")
        );
        assert_eq!(
            n(SplitLayout::Main, "3", PaneDirection::Left).as_deref(),
            Some("0")
        );
        assert_eq!(
            n(SplitLayout::Main, "1", PaneDirection::Down).as_deref(),
            Some("2")
        );
        // Rows and columns.
        assert_eq!(
            n(SplitLayout::Rows, "1", PaneDirection::Up).as_deref(),
            Some("0")
        );
        assert_eq!(
            n(SplitLayout::Columns, "2", PaneDirection::Right).as_deref(),
            Some("3")
        );
        // Grid of 3: 0 1 / 2 (wide), up from 2 lands on one of the top.
        assert!(neighbour(
            &pane_rects(&ids[..3], SplitLayout::Grid),
            "2",
            PaneDirection::Up
        )
        .is_some());
    }

    #[test]
    fn grid_keeps_tab_order() {
        let rows = grid_rows(&ids(4));
        assert_eq!(rows, vec![vec!["0", "1"], vec!["2", "3"]]);
    }
}
