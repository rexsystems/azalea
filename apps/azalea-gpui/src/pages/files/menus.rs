//! Bookmarks and the right-click menus.

use super::*;

impl AppState {
    pub(super) fn fm_toggle_bookmark(&mut self, side: Side, cx: &mut Context<Self>) {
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

    pub(super) fn fm_bookmarks_menu(
        &mut self,
        side: Side,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let pane = self.fm_pane(side);
        let Some(key) = self.fm_bookmark_key(&pane.loc) else {
            return;
        };
        let here = pane.path.clone();
        let marked = read_bookmarks().get(&key).cloned().unwrap_or_default();
        let mut items: Vec<MenuItem> = marked
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let p2 = p.clone();
                let mut it = item("bm", p.clone(), IconName::Folder, move |this, _, cx| {
                    this.fm_load(side, Some(p2.clone()), true, cx)
                });
                it.id = format!("fm-bm-{i}").into();
                it
            })
            .collect();
        let starred = marked.contains(&here);
        let toggle = item(
            "bm-toggle",
            if starred {
                "Remove this folder"
            } else {
                "Bookmark this folder"
            },
            if starred {
                IconName::Minus
            } else {
                IconName::Plus
            },
            move |this, _, cx| this.fm_toggle_bookmark(side, cx),
        );
        let mut sections = vec![MenuSection(vec![toggle])];
        if items.is_empty() {
            items.push(
                item(
                    "bm-none",
                    "No bookmarks yet",
                    IconName::Folder,
                    |_, _, _| {},
                )
                .disabled(true),
            );
        }
        sections.insert(0, MenuSection(items));
        self.open_menu(position, sections, cx);
    }

    pub(super) fn fm_location_menu(
        &mut self,
        side: Side,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let mut first = vec![item(
            "loc-local",
            "This computer",
            IconName::Home,
            move |this, _, cx| this.fm_set_loc(side, Loc::Local, None, cx),
        )];
        for (i, (sid, title)) in self.fm_sessions().into_iter().enumerate() {
            let s = sid.clone();
            let mut it = item("loc", title, IconName::Server, move |this, _, cx| {
                let start = this.tab_cwd(&s);
                this.fm_set_loc(side, Loc::Remote(s.clone()), start, cx)
            });
            it.id = format!("fm-loc-{i}").into();
            first.push(it);
        }
        // Not connected yet: connect, then open it here.
        let connected: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| t.status == TabStatus::Connected)
            .map(|t| t.host_id.clone())
            .collect();
        let mut hosts: Vec<_> = self
            .hosts
            .iter()
            .filter(|h| !h.options.telnet && !connected.contains(&h.id))
            .cloned()
            .collect();
        hosts.sort_by_key(|h| std::cmp::Reverse(h.last_connected_at));
        let more: Vec<MenuItem> = hosts
            .into_iter()
            .take(12)
            .enumerate()
            .map(|(i, h)| {
                let label = format!("Connect to {}", h.name);
                let mut it = item(
                    "loc-host",
                    label,
                    IconName::Globe,
                    move |this, window, cx| {
                        let task = this.connect_to_host(h.clone(), cx);
                        // Stay here while it connects.
                        this.navigate(crate::pages::NavPage::Files, window, cx);
                        cx.spawn(async move |this, cx| {
                            if let Some(sid) = task.await {
                                let _ = this.update(cx, |this, cx| {
                                    this.fm_set_loc(side, Loc::Remote(sid), None, cx);
                                    this.viewing_terminal = false;
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                    },
                );
                it.id = format!("fm-host-{i}").into();
                it
            })
            .collect();
        let mut sections = vec![MenuSection(first)];
        if !more.is_empty() {
            sections.push(MenuSection(more));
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
        let items = pane.targets();
        let remote = matches!(pane.loc, Loc::Remote(_));
        let one = items.len() == 1;
        let single = items.first().cloned();
        let other_ready = self.fm_pane(side.other()).loc != Loc::None;
        let arrow = if side == Side::Left { "→" } else { "←" };
        let mut a = Vec::new();
        if let Some(e) = single.clone().filter(|_| one) {
            let e2 = e.clone();
            a.push(item(
                "open",
                if e.is_dir { "Open" } else { "Preview" },
                if e.is_dir {
                    IconName::Folder
                } else {
                    IconName::FileText
                },
                move |this, _, cx| this.fm_open(side, e2.clone(), cx),
            ));
        }
        if !items.is_empty() {
            a.push(
                item(
                    "copy",
                    format!("Copy to other side {arrow}  F5"),
                    IconName::Copy,
                    move |this, _, cx| this.fm_transfer(side, None, None, false, cx),
                )
                .disabled(!other_ready),
            );
            a.push(
                item(
                    "move",
                    format!("Move to other side {arrow}  F6"),
                    IconName::ArrowLeftRight,
                    move |this, _, cx| this.fm_transfer(side, None, None, true, cx),
                )
                .disabled(!other_ready),
            );
        }
        let mut b = Vec::new();
        if one {
            b.push(item(
                "rename",
                "Rename  F2",
                IconName::Pencil,
                move |this, _, cx| this.fm_rename(side, cx),
            ));
        }
        if !items.is_empty() {
            b.push(item(
                "props",
                "Properties & permissions",
                IconName::Lock,
                move |this, _, cx| this.fm_open_props(side, cx),
            ));
            let paths: Vec<String> = items
                .iter()
                .map(|e| self.fm_pane(side).join(&e.name))
                .collect();
            b.push(item(
                "copy-path",
                "Copy path",
                IconName::Copy,
                move |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(paths.join("\n")))
                },
            ));
        }
        let mut c = Vec::new();
        if remote && !items.is_empty() {
            c.push(item(
                "pack",
                "Pack on the server (.tar.gz / .zip)",
                IconName::FileText,
                move |this, _, cx| this.fm_compress(side, cx),
            ));
            c.push(item(
                "dl-archive",
                "Download as one archive (fast for many files)",
                IconName::Download,
                move |this, _, cx| this.fm_download_archive(side, cx),
            ));
            if items.iter().any(|e| is_archive(&e.name)) {
                c.push(item(
                    "unpack",
                    "Unpack here",
                    IconName::FileText,
                    move |this, _, cx| this.fm_extract(side, cx),
                ));
            }
        }
        let mut d = vec![
            item(
                "new-folder",
                "New folder  F7",
                IconName::Folder,
                move |this, _, cx| this.fm_mkdir(side, false, cx),
            ),
            item(
                "new-file",
                "New file",
                IconName::File,
                move |this, _, cx| this.fm_mkdir(side, true, cx),
            ),
            item(
                "terminal",
                "Open terminal here",
                IconName::SquareTerminal,
                move |this, window, cx| this.fm_terminal_here(side, window, cx),
            ),
        ];
        if !items.is_empty() {
            d.push(
                item(
                    "delete",
                    "Delete  Del",
                    IconName::Trash2,
                    move |this, _, cx| this.fm_delete(side, cx),
                )
                .danger(),
            );
        }
        let sections: Vec<MenuSection> = [a, b, c, d]
            .into_iter()
            .filter(|s| !s.is_empty())
            .map(MenuSection)
            .collect();
        self.open_menu(position, sections, cx);
    }
}
