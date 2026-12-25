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

/// Where a tab's text is kept: its saved workspace and its place in it.
type Place = (String, usize);

/// The open tabs, over a restart into an update.
#[derive(Serialize, Deserialize)]
struct RestartTabs {
    account_id: String,
    /// When it was written (Unix ms).
    at: i64,
    workspace: SavedWorkspace,
    /// The saved workspace each tab came from, to go on keeping its text.
    places: Vec<Option<Place>>,
}

const RESTART_KEY: &str = "azalea:restart-tabs:v1";
const RESTART_ID: &str = "restart";
/// Tabs older than this don't come back by themselves: the update must have
/// failed, and nobody expects them anymore.
const RESTART_MAX_AGE_MS: i64 = 15 * 60 * 1000;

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

    /// The open tabs as a workspace, and their ids. None without any.
    fn tabs_as_workspace(&self) -> Option<(SavedWorkspace, Vec<String>)> {
        let visible: Vec<_> = self.tabs.iter().filter(|t| !t.popped_out).collect();
        if visible.is_empty() {
            return None;
        }
        let tabs = visible
            .iter()
            .enumerate()
            .map(|(me, tab)| {
                let members: Vec<usize> = match tab.split_group {
                    Some(g) => visible
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.split_group == Some(g))
                        .map(|(i, _)| i)
                        .collect(),
                    None => Vec::new(),
                };
                WorkspaceTab {
                    host_id: tab.host_id.clone(),
                    local: api::is_local_session(&tab.id),
                    split_with: (members.len() == 2)
                        .then(|| members.iter().copied().find(|i| *i != me))
                        .flatten()
                        .map(|m| m as i64),
                    split_group: (members.len() >= 2).then(|| members[0] as i64),
                }
            })
            .collect();
        let active_tab = visible
            .iter()
            .position(|t| Some(&t.id) == self.active_tab_id.as_ref())
            .unwrap_or(0) as i64;
        let workspace = SavedWorkspace {
            id: String::new(),
            name: String::new(),
            tabs,
            active_tab,
            split_ratio: (self.split_ratio as f64).clamp(0.2, 0.8),
            split_row_ratio: Some((self.split_row_ratio as f64).clamp(0.2, 0.8)),
        };
        Some((workspace, visible.iter().map(|t| t.id.clone()).collect()))
    }

    pub fn save_workspace(&mut self, cx: &mut Context<Self>) {
        if self.active_account.is_none() {
            return;
        }
        let Some((workspace, tab_ids)) = self.tabs_as_workspace() else {
            return;
        };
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
                    ..workspace.clone()
                });
                this.persist_workspaces(items, cx);
            })
            .message("Saves tab order and split views locally. Opening it adds new sessions alongside existing tabs.")
            .placeholder("Workspace name")
            .confirm_label("Save workspace"),
            cx,
        );
    }

    /// Remembers the open tabs and their text for the next start, which
    /// follows at once.
    pub fn keep_tabs_for_restart(&self) {
        let Some(account_id) = self.active_account.as_ref().map(|a| a.id.clone()) else {
            return;
        };
        let Some((mut workspace, tab_ids)) = self.tabs_as_workspace() else {
            return;
        };
        workspace.id = RESTART_ID.into();
        workspace.name = "your tabs".into();
        if crate::prefs::terminal_settings().keep_text {
            for (index, tab) in tab_ids.iter().enumerate() {
                if let Some(text) = crate::terminal::keep::text_of(tab) {
                    crate::terminal::keep::write(RESTART_ID, index, &text);
                }
            }
        }
        let places = tab_ids
            .iter()
            .map(|tab| self.workspace_tabs.get(tab).cloned())
            .collect();
        crate::kv::set_json(
            RESTART_KEY,
            &RestartTabs {
                account_id,
                at: crate::util::now_ms(),
                workspace,
                places,
            },
        );
    }

    /// Opens the tabs [`keep_tabs_for_restart`](Self::keep_tabs_for_restart)
    /// remembered.
    pub fn reopen_tabs_after_restart(&mut self, cx: &mut Context<Self>) {
        let Some(kept) = crate::kv::get_json::<RestartTabs>(RESTART_KEY) else {
            return;
        };
        crate::kv::remove(RESTART_KEY);
        let age = crate::util::now_ms() - kept.at;
        let same_account = self.active_account.as_ref().map(|a| &a.id) == Some(&kept.account_id);
        if same_account && (0..RESTART_MAX_AGE_MS).contains(&age) {
            self.open_tabs_of(kept.workspace, kept.places, cx);
        } else {
            crate::terminal::keep::forget(RESTART_ID);
        }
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

    pub fn open_workspace(&mut self, workspace: SavedWorkspace, cx: &mut Context<Self>) {
        let places = (0..workspace.tabs.len())
            .map(|index| Some((workspace.id.clone(), index)))
            .collect();
        self.open_tabs_of(workspace, places, cx);
    }

    /// Opens every tab of `workspace`, with its text from last time. `places`
    /// is where the text of each is kept from now on.
    fn open_tabs_of(
        &mut self,
        workspace: SavedWorkspace,
        places: Vec<Option<Place>>,
        cx: &mut Context<Self>,
    ) {
        if self.workspaces.busy || self.active_account.is_none() {
            return;
        }
        self.workspaces.busy = true;
        self.workspaces.error = None;
        let account_id = self.active_account.as_ref().map(|a| a.id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut ids: Vec<Option<String>> = Vec::new();
            for (index, tab) in workspace.tabs.iter().enumerate() {
                let text = if crate::prefs::terminal_settings().keep_text {
                    let id = workspace.id.clone();
                    cx.background_executor()
                        .spawn(async move { crate::terminal::keep::read(&id, index) })
                        .await
                } else {
                    None
                };
                let still = this
                    .update(cx, |this, _| {
                        this.active_account.as_ref().map(|a| a.id.clone()) == account_id
                    })
                    .unwrap_or(false);
                if !still {
                    let _ = this.update(cx, |this, cx| {
                        this.workspaces.busy = false;
                        cx.notify();
                    });
                    return;
                }
                let id = if tab.local {
                    this.update(cx, |this, cx| this.open_local_with_text(text, cx))
                        .ok()
                } else {
                    let connecting = this.update(cx, |this, cx| {
                        let host = this.hosts.iter().find(|h| h.id == tab.host_id).cloned()?;
                        Some(this.connect_with_text(host, text, cx))
                    });
                    match connecting {
                        Ok(Some(connecting)) => connecting.await,
                        _ => None,
                    }
                };
                let place = places.get(index).cloned().flatten();
                if let (Some(id), Some(place)) = (&id, place) {
                    let _ = this.update(cx, |this, cx| {
                        // Opened twice: the newest one is remembered.
                        this.workspace_tabs.retain(|_, p| *p != place);
                        this.workspace_tabs.insert(id.clone(), place);
                        this.start_keeping_text(cx);
                    });
                }
                ids.push(id);
            }
            if workspace.id == RESTART_ID {
                crate::terminal::keep::forget(RESTART_ID);
            }
            let _ = this.update(cx, |this, cx| {
                this.workspaces.busy = false;
                let skipped = ids.iter().filter(|id| id.is_none()).count();
                if skipped == ids.len() {
                    this.workspaces.error =
                        Some("Nothing could be opened. The hosts may have been deleted.".into());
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
                    if let Some(index) = ids.iter().position(|id| id.as_ref() == Some(&tab.id)) {
                        tab.split_group = keys[index].and_then(|k| groups.get(&k).copied());
                    }
                }
                this.split_zoomed = None;
                this.normalize_splits();
                this.split_ratio = workspace.split_ratio as f32;
                this.split_row_ratio =
                    workspace.split_row_ratio.unwrap_or(0.5).clamp(0.2, 0.8) as f32;
                this.active_tab_id = ids
                    .get(workspace.active_tab as usize)
                    .cloned()
                    .flatten()
                    .or_else(|| ids.iter().flatten().next().cloned());
                this.viewing_terminal = true;
                this.status_message = match skipped {
                    0 => format!("Opened {}", workspace.name),
                    n => format!("Opened {}, without {n} that couldn't be", workspace.name),
                }
                .into();
                this.after_view_change(cx);
                this.after_tabs_changed(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
