//! Bookmarks and the right-click menus.

use super::*;

/// Folders of a server people go to.
const SERVER_PLACES: &[(&str, &str)] = &[
    ("/", "The whole server"),
    ("/var/www", "Websites"),
    ("/etc", "Settings of programs"),
    ("/var/log", "Logs"),
    ("/srv", "Services"),
    ("/tmp", "Temporary files"),
];

impl AppState {
    fn fm_toggle_bookmark(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let Some(key) = self.fm_bookmark_key(&pane.loc) else {
            return;
        };
        let path = pane.path.clone();
        let mut map = read_bookmarks();
        let list = map.entry(key).or_default();
        if let Some(i) = list.iter().position(|p| *p == path) {
            list.remove(i);
        } else {
            list.push(path);
            list.sort();
        }
        write_bookmarks(&map);
        cx.notify();
    }

    pub(super) fn fm_is_bookmarked(&self, side: Side) -> bool {
        let pane = self.fm_pane(side);
        self.fm_bookmark_key(&pane.loc)
            .and_then(|key| read_bookmarks().remove(&key))
            .is_some_and(|list| list.contains(&pane.path))
    }

    /// Places to go: home, the usual folders, and bookmarks.
    pub(super) fn fm_places_menu(
        &mut self,
        side: Side,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let pane = self.fm_pane(side);
        let Some(key) = self.fm_bookmark_key(&pane.loc) else {
            return;
        };
        let go = |label: String, glyph: IconName, path: Option<String>| {
            item("place", label, glyph, move |this, _, cx| {
                this.fm_load(side, path.clone(), true, cx)
            })
        };
        let mut places = vec![go("Home".into(), IconName::Home, None)];
        if pane.loc == Loc::Local {
            let known = [
                ("Desktop", dirs::desktop_dir()),
                ("Documents", dirs::document_dir()),
                ("Downloads", dirs::download_dir()),
            ];
            for (label, dir) in known {
                // Not every Linux desktop says where they are.
                let dir = dir.or_else(|| Some(dirs::home_dir()?.join(label)));
                if let Some(dir) = dir.filter(|d| d.is_dir()) {
                    let path = dir.to_string_lossy().to_string();
                    places.push(go(label.into(), IconName::Folder, Some(path)));
                }
            }
        } else {
            for (path, what) in SERVER_PLACES {
                let label = format!("{path}  ·  {what}");
                places.push(go(label, IconName::Folder, Some(path.to_string())));
            }
        }
        let marked = read_bookmarks().remove(&key).unwrap_or_default();
        let here = marked.contains(&pane.path);
        let mut mine: Vec<MenuItem> = marked
            .iter()
            .map(|path| go(path.clone(), IconName::Star, Some(path.clone())))
            .collect();
        mine.push(
            item(
                "bookmark",
                if here {
                    "Forget this folder"
                } else {
                    "Remember this folder"
                },
                if here {
                    IconName::Minus
                } else {
                    IconName::Plus
                },
                move |this, _, cx| this.fm_toggle_bookmark(side, cx),
            )
            .disabled(!pane.ready()),
        );
        self.open_menu(position, vec![MenuSection(places), MenuSection(mine)], cx);
    }

    pub(super) fn fm_new_menu(
        &mut self,
        side: Side,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let items = vec![
            item(
                "new-folder",
                "Folder  F7",
                IconName::FolderPlus,
                move |this, _, cx| this.fm_create(side, false, cx),
            ),
            item(
                "new-file",
                "Text file",
                IconName::FilePlus,
                move |this, _, cx| this.fm_create(side, true, cx),
            ),
        ];
        self.open_menu(position, vec![MenuSection(items)], cx);
    }

    pub(super) fn fm_search_menu(
        &mut self,
        side: Side,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let items = vec![
            item(
                "find-names",
                "Find files by name…",
                IconName::Search,
                move |this, _, cx| this.fm_search(side, false, cx),
            ),
            item(
                "find-text",
                "Find text inside files…",
                IconName::FileText,
                move |this, _, cx| this.fm_search(side, true, cx),
            ),
        ];
        self.open_menu(position, vec![MenuSection(items)], cx);
    }

    /// More about the place a pane shows.
    pub(super) fn fm_pane_menu(
        &mut self,
        side: Side,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let pane = self.fm_pane(side);
        let (loc, ready) = (pane.loc.clone(), pane.ready());
        let mut sections = vec![MenuSection(vec![
            item(
                "refresh",
                "Look again",
                IconName::RefreshCw,
                move |this, _, cx| this.fm_refresh(side, cx),
            )
            .disabled(!ready),
            item(
                "terminal",
                "Open a terminal here",
                IconName::SquareTerminal,
                move |this, _, cx| this.fm_terminal_here(side, cx),
            )
            .disabled(!ready),
        ])];
        if let Some(host_id) = loc.host().map(str::to_string) {
            let root = loc.is_root();
            sections[0].0.push(
                item(
                    "root",
                    if root {
                        "Stop working as root"
                    } else {
                        "Work as root (sudo)…"
                    },
                    IconName::Shield,
                    move |this, _, cx| {
                        if root {
                            this.fm_leave_root(side, cx)
                        } else {
                            this.fm_become_root(side, None, cx)
                        }
                    },
                )
                .disabled(!ready),
            );
            sections.push(MenuSection(vec![
                item(
                    "upload-files",
                    "Upload files…",
                    IconName::Upload,
                    move |this, _, cx| this.fm_pick_files(side, false, cx),
                )
                .disabled(!ready),
                item(
                    "upload-folder",
                    "Upload a folder…",
                    IconName::FolderPlus,
                    move |this, _, cx| this.fm_pick_files(side, true, cx),
                )
                .disabled(!ready),
            ]));
            sections.push(MenuSection(vec![item(
                "disconnect",
                "Disconnect",
                IconName::LogOut,
                move |this, _, cx| this.files_leave(&host_id, cx),
            )]));
        }
        self.open_menu(position, sections, cx);
    }

    pub(super) fn fm_row_menu(
        &mut self,
        side: Side,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let pane = self.fm_pane(side);
        if !pane.ready() {
            return;
        }
        let items = pane.targets();
        let remote = matches!(pane.loc, Loc::Remote(_));
        let searching = pane.search.is_some();
        let one = match items.as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        };
        let some = !items.is_empty();
        let mut open = Vec::new();
        if let Some(e) = one.clone() {
            let (a, b, c) = (e.clone(), e.clone(), e.clone());
            if e.is_dir {
                open.push(item(
                    "open",
                    "Open",
                    IconName::Folder,
                    move |this, _, cx| this.fm_open(side, a.clone(), cx),
                ));
            } else {
                open.push(item(
                    "edit",
                    "Edit  F4",
                    IconName::FileCode,
                    move |this, _, cx| this.fm_edit(side, cx),
                ));
                open.push(item(
                    "look",
                    "Quick look  Space",
                    IconName::Eye,
                    move |this, _, cx| this.fm_look(side, b.clone(), cx),
                ));
                open.push(item(
                    "open-with",
                    "Open in my app",
                    IconName::ExternalLink,
                    move |this, _, cx| this.fm_open_with(side, c.clone(), cx),
                ));
            }
            if searching {
                open.push(item(
                    "reveal",
                    "Show it in its folder",
                    IconName::Folder,
                    move |this, _, cx| this.fm_reveal(side, &e, cx),
                ));
            }
        }
        let mut send = Vec::new();
        if some {
            if let Some(label) = self.fm_send_label(side) {
                let glyph = if remote {
                    IconName::Download
                } else {
                    IconName::Upload
                };
                send.push(item(
                    "send",
                    format!("{label}  F5"),
                    glyph,
                    move |this, _, cx| this.fm_transfer(side, None, None, false, cx),
                ));
                send.push(item(
                    "move",
                    "Move there instead  F6",
                    IconName::ArrowLeftRight,
                    move |this, _, cx| this.fm_transfer(side, None, None, true, cx),
                ));
            } else if remote {
                send.push(item(
                    "download",
                    "Download…",
                    IconName::Download,
                    move |this, _, cx| this.fm_download(cx),
                ));
            }
        }
        let mut clip = Vec::new();
        if some {
            clip.push(item("copy", "Copy", IconName::Copy, move |this, _, cx| {
                this.fm_clip(side, false, cx)
            }));
            clip.push(item(
                "cut",
                "Cut",
                IconName::Scissors,
                move |this, _, cx| this.fm_clip(side, true, cx),
            ));
        }
        clip.push(
            item("paste", "Paste", IconName::Paste, move |this, _, cx| {
                this.fm_paste(side, cx)
            })
            .disabled(!self.fm_can_paste(side) && cx.read_from_clipboard().is_none()),
        );
        if some {
            let pane = self.fm_pane(side);
            let paths: Vec<String> = items.iter().map(|e| pane.join(&e.name)).collect();
            clip.push(item(
                "copy-path",
                "Copy its path",
                IconName::FileText,
                move |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(paths.join("\n")))
                },
            ));
        }
        let mut change = Vec::new();
        if one.is_some() {
            change.push(item(
                "rename",
                "Rename  F2",
                IconName::Pencil,
                move |this, _, cx| this.fm_rename(side, cx),
            ));
        }
        if some {
            change.push(item(
                "props",
                "Permissions and size",
                IconName::Lock,
                move |this, window, cx| this.fm_open_props(side, window, cx),
            ));
        }
        if remote && some && !searching {
            change.push(item(
                "pack",
                "Pack into one file…",
                IconName::Archive,
                move |this, _, cx| this.fm_compress(side, cx),
            ));
            if items.iter().any(|e| is_archive(&e.name)) {
                change.push(item(
                    "unpack",
                    "Unpack here",
                    IconName::Archive,
                    move |this, _, cx| this.fm_extract(side, cx),
                ));
            }
            if items.len() > 1 || items.iter().any(|e| e.is_dir) {
                change.push(item(
                    "dl-archive",
                    "Download as one archive (faster)",
                    IconName::Download,
                    move |this, _, cx| this.fm_download_archive(side, cx),
                ));
            }
        }
        let mut here = Vec::new();
        if !some {
            here.push(item(
                "new-folder",
                "New folder  F7",
                IconName::FolderPlus,
                move |this, _, cx| this.fm_create(side, false, cx),
            ));
            here.push(item(
                "new-file",
                "New text file",
                IconName::FilePlus,
                move |this, _, cx| this.fm_create(side, true, cx),
            ));
            here.push(item(
                "terminal",
                "Open a terminal here",
                IconName::SquareTerminal,
                move |this, _, cx| this.fm_terminal_here(side, cx),
            ));
        } else {
            here.push(
                item("delete", "Delete", IconName::Trash2, move |this, _, cx| {
                    this.fm_delete(side, cx)
                })
                .danger(),
            );
        }
        let sections: Vec<MenuSection> = [open, send, clip, change, here]
            .into_iter()
            .filter(|s| !s.is_empty())
            .map(MenuSection)
            .collect();
        self.open_menu(position, sections, cx);
    }
}
