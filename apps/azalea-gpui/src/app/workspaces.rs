//! lib/workspaces.ts and the workspace handlers in App.tsx.

use serde::{Deserialize, Serialize};

use gpui::Context;

use crate::api;
use crate::app::{AppState, PendingPrompt};
use crate::ui::overlay::Confirm;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceTab {
    #[serde(rename = "hostId")]
    pub host_id: String,
    pub local: bool,
    /// The pair partner, as older versions saved split views. Still written
    /// for two-pane splits so they open there too.
    #[serde(rename = "splitWith")]
    pub split_with: Option<i64>,
    /// Index of the first tab of this tab's split grid (any number of panes).
    #[serde(
        rename = "splitGroup",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub split_group: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedWorkspace {
    pub id: String,
    pub name: String,
    pub tabs: Vec<WorkspaceTab>,
    #[serde(rename = "activeTab")]
    pub active_tab: i64,
    #[serde(rename = "splitRatio")]
    pub split_ratio: f64,
    #[serde(
        rename = "splitRowRatio",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub split_row_ratio: Option<f64>,
}

#[derive(Default)]
pub struct WorkspacesState {
    pub account_id: Option<String>,
    pub items: Vec<SavedWorkspace>,
    pub error: Option<String>,
    pub busy: bool,
}

pub fn workspace_storage_key(account_id: &str) -> String {
    format!("azalea:workspaces:v1:{account_id}")
}

pub fn parse_workspaces(raw: Option<String>) -> Result<Vec<SavedWorkspace>, ()> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let data: serde_json::Value = serde_json::from_str(&raw).map_err(|_| ())?;
    let arr = data.as_array().ok_or(())?;
    Ok(arr
        .iter()
        .filter_map(|v| serde_json::from_value::<SavedWorkspace>(v.clone()).ok())
        .filter(|w| {
            let n = w.tabs.len() as i64;
            !w.name.trim().is_empty()
                && n > 0
                && w.active_tab >= 0
                && w.active_tab < n
                && (0.2..=0.8).contains(&w.split_ratio)
                && w.tabs
                    .iter()
                    .enumerate()
                    .all(|(i, tab)| match tab.split_with {
                        None => true,
                        Some(s) => {
                            s >= 0
                                && s < n
                                && s != i as i64
                                && w.tabs[s as usize].split_with == Some(i as i64)
                        }
                    })
                && w.tabs
                    .iter()
                    .all(|tab| tab.split_group.is_none_or(|g| g >= 0 && g < n))
        })
        .collect())
}

impl AppState {
    /// Saves the text of one workspace tab, before it goes away.
    pub(super) fn keep_tab_text(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some((workspace, index)) = self.workspace_tabs.remove(tab_id) else {
            return;
        };
        if !crate::prefs::terminal_settings().keep_text {
            return;
        }
        if let Some(text) = crate::terminal::keep::text_of(tab_id) {
            cx.background_executor()
                .spawn(async move {
                    crate::terminal::keep::write(&workspace, index, &text);
                })
                .detach();
        }
    }

    fn workspace_texts(&self) -> Vec<(String, usize, String)> {
        if !crate::prefs::terminal_settings().keep_text {
            return Vec::new();
        }
        self.workspace_tabs
            .iter()
            .filter_map(|(tab, (workspace, index))| {
                let text = crate::terminal::keep::text_of(tab)?;
                Some((workspace.clone(), *index, text))
            })
            .collect()
    }

    /// On quit: everything at once, waited for.
    pub fn keep_all_text(&self) {
        for (workspace, index, text) in self.workspace_texts() {
            crate::terminal::keep::write(&workspace, index, &text);
        }
    }

    /// Every half minute while workspace tabs are open, so a crash loses
    /// little. Unchanged text isn't written again.
    fn start_keeping_text(&mut self, cx: &mut Context<Self>) {
        if self.keeping_text {
            return;
        }
        self.keeping_text = true;
        cx.spawn(async move |this, cx| {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut written: std::collections::HashMap<(String, usize), u64> = Default::default();
            loop {
                let texts = this.update(cx, |this, _| {
                    if this.workspace_tabs.is_empty() {
                        this.keeping_text = false;
                        return None;
                    }
                    Some(this.workspace_texts())
                });
                let Ok(Some(texts)) = texts else { return };
                let mut changed = Vec::new();
                for (workspace, index, text) in texts {
                    let mut h = DefaultHasher::new();
                    text.hash(&mut h);
                    let hash = h.finish();
                    if written.insert((workspace.clone(), index), hash) != Some(hash) {
                        changed.push((workspace, index, text));
                    }
                }
                cx.background_executor()
                    .spawn(async move {
                        for (workspace, index, text) in changed {
                            crate::terminal::keep::write(&workspace, index, &text);
                        }
                    })
                    .await;
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(30))
                    .await;
            }
        })
        .detach();
    }

    /// Reloads the saved workspaces when the active account changes.
    pub fn load_workspaces(&mut self) {
        let account_id = self.active_account.as_ref().map(|a| a.id.clone());
        if self.workspaces.account_id == account_id && account_id.is_some() {
            return;
        }
        self.workspaces.error = None;
        match &account_id {
            Some(id) => match parse_workspaces(crate::kv::get(&workspace_storage_key(id))) {
                Ok(items) => self.workspaces.items = items,
                Err(()) => {
                    self.workspaces.items = Vec::new();
                    self.workspaces.error =
                        Some("Saved workspaces could not be read on this device.".into());
                }
            },
            None => self.workspaces.items = Vec::new(),
        }
        self.workspaces.account_id = account_id;
    }

    pub fn visible_workspaces(&self) -> &[SavedWorkspace] {
        let active = self.active_account.as_ref().map(|a| &a.id);
        if self.workspaces.account_id.as_ref() == active {
            &self.workspaces.items
        } else {
            &[]
        }
    }

    pub fn can_save_workspace(&self) -> bool {
        self.active_account.is_some()
            && self.workspaces.account_id.as_ref() == self.active_account.as_ref().map(|a| &a.id)
            && self.tabs.iter().any(|t| !t.popped_out)
    }

    fn persist_workspaces(&mut self, items: Vec<SavedWorkspace>, cx: &mut Context<Self>) {
        let Some(account) = self.active_account.as_ref() else {
            return;
        };
        if self.workspaces.account_id.as_ref() != Some(&account.id) {
            return;
        }
        match serde_json::to_string(&items) {
            Ok(json) => {
                crate::kv::set(&workspace_storage_key(&account.id), json);
                self.workspaces.items = items;
                self.workspaces.error = None;
            }
            Err(_) => {
                self.workspaces.error = Some(
                    "Workspace changes could not be saved. Check available device storage.".into(),
                );
            }
        }
        cx.notify();
    }

    pub fn save_workspace(&mut self, cx: &mut Context<Self>) {
        let visible: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| !t.popped_out)
            .cloned()
            .collect();
        if visible.is_empty() || self.active_account.is_none() {
            return;
        }
        let tabs: Vec<WorkspaceTab> = visible
            .iter()
            .map(|tab| {
                let members: Vec<usize> = match tab.split_group {
                    Some(g) => visible
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.split_group == Some(g))
                        .map(|(i, _)| i)
                        .collect(),
                    None => Vec::new(),
                };
                let me = visible.iter().position(|c| c.id == tab.id);
                let in_grid = members.len() >= 2;
                WorkspaceTab {
                    host_id: tab.host_id.clone(),
                    local: api::is_local_session(&tab.id),
                    split_with: (members.len() == 2)
                        .then(|| members.iter().copied().find(|i| Some(*i) != me))
                        .flatten()
                        .map(|m| m as i64),
                    split_group: in_grid.then(|| members[0] as i64),
                }
            })
            .collect();
        let active_tab = visible
            .iter()
            .position(|t| Some(&t.id) == self.active_tab_id.as_ref())
            .unwrap_or(0) as i64;
        let tab_ids: Vec<String> = visible.iter().map(|t| t.id.clone()).collect();
        let split_ratio = (self.split_ratio as f64).clamp(0.2, 0.8);
        let split_row_ratio = Some((self.split_row_ratio as f64).clamp(0.2, 0.8));
        self.prompt(
            PendingPrompt::new("Save workspace", move |name, this, _, cx| {
                let mut items = this.visible_workspaces().to_vec();
                let id = uuid::Uuid::new_v4().to_string();
                for (index, tab) in tab_ids.iter().enumerate() {
                    if this.tabs.iter().any(|t| &t.id == tab) {
                        this.workspace_tabs.insert(tab.clone(), (id.clone(), index));
                    }
                }
                this.start_keeping_text(cx);
                items.push(SavedWorkspace {
                    id,
                    name,
                    tabs: tabs.clone(),
                    active_tab,
                    split_ratio,
                    split_row_ratio,
                });
                this.persist_workspaces(items, cx);
            })
            .message("Saves tab order and split views locally. Opening it adds new sessions alongside existing tabs.")
            .placeholder("Workspace name")
            .confirm_label("Save workspace"),
            cx,
        );
    }

    pub fn rename_workspace(&mut self, workspace: SavedWorkspace, cx: &mut Context<Self>) {
        let id = workspace.id.clone();
        self.prompt(
            PendingPrompt::new("Rename workspace", move |name, this, _, cx| {
                let items = this
                    .visible_workspaces()
                    .iter()
                    .map(|w| {
                        if w.id == id {
                            SavedWorkspace {
                                name: name.clone(),
                                ..w.clone()
                            }
                        } else {
                            w.clone()
                        }
                    })
                    .collect();
                this.persist_workspaces(items, cx);
            })
            .default_value(workspace.name.clone())
            .confirm_label("Save name"),
            cx,
        );
    }

    pub fn delete_workspace(&mut self, workspace: SavedWorkspace, cx: &mut Context<Self>) {
        let id = workspace.id.clone();
        self.confirm(
            Confirm::new(
                "Delete workspace?",
                format!(
                    "Delete \"{}\"? Open sessions will stay open.",
                    workspace.name
                ),
            )
            .confirm_label("Delete")
            .danger(),
            move |this, _, cx| {
                this.workspace_tabs.retain(|_, (w, _)| w != &id);
                crate::terminal::keep::forget(&id);
                let items = this
                    .visible_workspaces()
                    .iter()
                    .filter(|w| w.id != id)
                    .cloned()
                    .collect();
                this.persist_workspaces(items, cx);
            },
            cx,
        );
    }

    pub fn open_workspace(
        &mut self,
        workspace: SavedWorkspace,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspaces.busy || self.active_account.is_none() {
            return;
        }
        let missing = workspace
            .tabs
            .iter()
            .any(|tab| !tab.local && !self.hosts.iter().any(|h| h.id == tab.host_id));
        if missing {
            self.workspaces.error =
                Some("This workspace includes deleted hosts. Restore those hosts or save a new workspace.".into());
            self.navigate(crate::pages::NavPage::Home, window, cx);
            return;
        }
        self.workspaces.busy = true;
        self.workspaces.error = None;
        let account_id = self.active_account.as_ref().map(|a| a.id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut ids: Vec<String> = Vec::new();
            let mut failed = false;
            for (index, tab) in workspace.tabs.iter().enumerate() {
                let text = if crate::prefs::terminal_settings().keep_text {
                    let id = workspace.id.clone();
                    cx.background_executor().spawn(async move { crate::terminal::keep::read(&id, index) })
                        .await
                } else {
                    None
                };
                let still = this
                    .update(cx, |this, _| this.active_account.as_ref().map(|a| a.id.clone()) == account_id)
                    .unwrap_or(false);
                if !still {
                    let _ = this.update(cx, |this, cx| {
                        this.workspaces.busy = false;
                        cx.notify();
                    });
                    return;
                }
                let id = if tab.local {
                    this.update(cx, |this, cx| Some(this.open_local_with_text(text, cx))).ok().flatten()
                } else {
                    let host = this
                        .update(cx, |this, _| this.hosts.iter().find(|h| h.id == tab.host_id).cloned())
                        .ok()
                        .flatten();
                    match host {
                        Some(host) => match this.update(cx, |this, cx| this.connect_with_text(host, text, cx)) {
                            Ok(task) => task.await,
                            Err(_) => None,
                        },
                        None => None,
                    }
                };
                match id {
                    Some(id) => {
                        let place = (workspace.id.clone(), index);
                        let _ = this.update(cx, |this, cx| {
                            // Opened twice: the newest one is remembered.
                            this.workspace_tabs.retain(|_, p| *p != place);
                            this.workspace_tabs.insert(id.clone(), place);
                            this.start_keeping_text(cx);
                        });
                        ids.push(id)
                    }
                    None => {
                        failed = true;
                        break;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.workspaces.busy = false;
                if failed {
                    this.workspaces.error = Some(
                        "Workspace opening stopped because a session failed or was cancelled. Opened tabs have been kept."
                            .into(),
                    );
                    cx.notify();
                    return;
                }
                // Each saved grid becomes a fresh split group. Older saves
                // only have pairs (splitWith); those become two-pane grids.
                let mut groups: std::collections::HashMap<i64, u64> = Default::default();
                let keys: Vec<Option<i64>> = workspace
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        t.split_group
                            .or_else(|| t.split_with.map(|m| m.min(i as i64)))
                    })
                    .collect();
                for key in keys.iter().flatten() {
                    if !groups.contains_key(key) {
                        this.next_split_group += 1;
                        groups.insert(*key, this.next_split_group);
                    }
                }
                for tab in this.tabs.iter_mut() {
                    if let Some(index) = ids.iter().position(|id| id == &tab.id) {
                        tab.split_group = keys[index].and_then(|k| groups.get(&k).copied());
                    }
                }
                this.split_zoomed = None;
                this.normalize_splits();
                this.split_ratio = workspace.split_ratio as f32;
                this.split_row_ratio =
                    workspace.split_row_ratio.unwrap_or(0.5).clamp(0.2, 0.8) as f32;
                this.active_tab_id = ids.get(workspace.active_tab as usize).cloned();
                this.viewing_terminal = true;
                this.status_message = format!("Opened workspace: {}", workspace.name).into();
                this.after_view_change(cx);
                this.after_tabs_changed(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
