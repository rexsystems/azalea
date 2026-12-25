//! The text editor: files of a server (or of this computer) edited where they
//! are. Saving keeps the version it replaces, notices when somebody else
//! changed the file, and lets the program behind a config look at it.

use azalea_core::sessions::config_check::Apply;
use gpui_component::diff::{Diff, DiffFile, DiffHunkSeparator, DiffState};
use gpui_component::input::{Editor, EditorState, Position};

use super::*;

/// The files open in the editor.
#[derive(Default)]
pub struct Docs {
    list: Vec<Doc>,
    /// On screen; the panes are when there is none.
    current: Option<u64>,
    next: u64,
}

impl Docs {
    /// Back to the panes. The files stay open.
    pub fn hide(&mut self) {
        self.current = None;
    }

    fn get(&mut self, id: u64) -> Option<&mut Doc> {
        self.list.iter_mut().find(|d| d.id == id)
    }

    fn shown(&self) -> Option<&Doc> {
        let id = self.current?;
        self.list.iter().find(|d| d.id == id)
    }

    pub(super) fn count(&self) -> usize {
        self.list.len()
    }

    pub(super) fn visible(&self) -> bool {
        self.shown().is_some()
    }
}

struct Doc {
    id: u64,
    loc: Loc,
    path: String,
    state: DocState,
    /// Go here once it is open (counted from 1).
    line: Option<u32>,
    dirty: bool,
    saving: bool,
    /// Shown instead of the text.
    changes: Option<Changes>,
    after: Option<After>,
    versions: Vec<api::TextVersion>,
}

enum DocState {
    Loading,
    Failed(String),
    /// Read, waiting for the next frame to get its editor.
    Read(Box<api::TextFile>),
    Open {
        file: Box<api::TextFile>,
        editor: Entity<EditorState>,
    },
}

/// Two versions side by side.
struct Changes {
    title: String,
    /// None when there is no difference.
    diff: Option<Entity<DiffState>>,
    /// The earlier version shown, to take it back.
    version: Option<String>,
}

/// What came out of a save.
struct After {
    ok: bool,
    text: String,
    /// The program's own words.
    detail: String,
    action: Option<Next>,
}

#[derive(Clone)]
enum Next {
    /// Make the change count.
    Apply(Apply),
    /// The version from before the save.
    PutBack(String),
}

fn read_local(path: &str) -> Result<api::TextFile, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > api::MAX_TEXT {
        return Err(format!(
            "This file is bigger than {}. Open it in another program.",
            format_size(api::MAX_TEXT)
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let (text, format) = api::TextFormat::decode(bytes).ok_or("This isn't a text file")?;
    Ok(api::TextFile {
        path: path.to_string(),
        text,
        format,
        stamp: local_stamp(path).ok_or("The file is gone")?,
        writable: !meta.permissions().readonly(),
    })
}

fn local_stamp(path: &str) -> Option<api::Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    Some(api::Stamp {
        size: meta.len(),
        mtime: modified
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs() as i64),
    })
}

fn save_local(file: &api::TextFile, text: &str, over: bool) -> Result<api::Saved, String> {
    if !over && local_stamp(&file.path) != Some(file.stamp) {
        return Ok(api::Saved::Changed);
    }
    std::fs::write(&file.path, file.format.encode(text)).map_err(|e| e.to_string())?;
    let stamp = local_stamp(&file.path).ok_or("The file is gone")?;
    Ok(api::Saved::Done { stamp, kept: None })
}

/// The name of a file's language, as the highlighter knows it.
fn language_of(path: &str, text: &str) -> String {
    let path = path.replace('\\', "/");
    let name = path.rsplit('/').next().unwrap_or("");
    let ext = extension(name);
    let under = |dir: &str| path.contains(dir);
    const BY_NAME: &[&str] = &[
        "fstab",
        "passwd",
        "group",
        "resolv.conf",
        "Makefile",
        "CMakeLists.txt",
        "authorized_keys",
        "known_hosts",
        "sources.list",
        "Caddyfile",
        "crontab",
        "requirements.txt",
        "ssh_config",
    ];
    const UNITS: &[&str] = &[
        "service", "timer", "socket", "mount", "target", "path", "slice",
    ];
    let known = if under("/nginx/") {
        "nginx"
    } else if under("/apache2/") || under("/httpd/") {
        "Apache Conf"
    } else if name == "sshd_config" || under("/sshd_config.d/") {
        "sshd_config"
    } else if path.ends_with(".ssh/config") {
        "ssh_config"
    } else if name.starts_with("Dockerfile") {
        "Dockerfile"
    } else if name.starts_with(".env") {
        ".env"
    } else if under("/cron.d/") {
        "crontab"
    } else if UNITS.contains(&ext.as_str()) || under("/systemd/") {
        "ini"
    } else if BY_NAME.contains(&name) {
        name
    } else if matches!(ext.as_str(), "conf" | "cnf" | "cfg" | "properties") {
        "ini"
    } else if !name.trim_start_matches('.').contains('.') {
        // What the first line says runs it: "#!/usr/bin/env python3".
        let first = text.lines().next().and_then(|l| l.strip_prefix("#!"));
        let program = first
            .unwrap_or("")
            .split_whitespace()
            .map(|word| word.rsplit('/').next().unwrap_or(""))
            .find(|word| *word != "env" && !word.starts_with('-'))
            .unwrap_or("");
        match program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.') {
            "" if name.starts_with('.') => "bash",
            "" => "text",
            "sh" | "dash" | "ash" => "bash",
            "node" => "js",
            other => return other.to_string(),
        }
    } else {
        return ext;
    };
    known.to_string()
}

/// The difference between two texts, as a patch. None when they are the same.
fn patch(name: &str, old: &str, new: &str) -> Option<String> {
    if old == new {
        return None;
    }
    let name = name.replace(['\n', '\t'], " ");
    let diff = similar::TextDiff::from_lines(old, new);
    let patch = diff
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{name}"), &format!("b/{name}"))
        .to_string();
    Some(patch)
}

impl AppState {
    fn doc(&mut self, id: u64) -> Option<&mut Doc> {
        self.pages.files.as_mut()?.docs.get(id)
    }

    /// Opens a file in the editor, or shows it when it is open already.
    pub(super) fn doc_open(
        &mut self,
        loc: Loc,
        path: String,
        line: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        let docs = &mut self.fm_mut().docs;
        let open = docs
            .list
            .iter_mut()
            .find(|d| d.loc == loc && d.path == path);
        if let Some(doc) = open {
            doc.line = line;
            let (id, failed) = (doc.id, matches!(doc.state, DocState::Failed(_)));
            docs.current = Some(id);
            if failed {
                self.doc_load(id, cx);
            }
            return cx.notify();
        }
        docs.next += 1;
        let id = docs.next;
        docs.list.push(Doc {
            id,
            loc,
            path,
            state: DocState::Loading,
            line,
            dirty: false,
            saving: false,
            changes: None,
            after: None,
            versions: Vec::new(),
        });
        docs.current = Some(id);
        self.doc_load(id, cx);
    }

    /// Reads the file (again), dropping what the editor has.
    fn doc_load(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(doc) = self.doc(id) else { return };
        doc.state = DocState::Loading;
        doc.dirty = false;
        doc.changes = None;
        let (loc, path) = (doc.loc.clone(), doc.path.clone());
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let read = match loc {
                Loc::Remote(sid) => {
                    bridge::run(async move { api::text_read(&core, sid, path).await }).await
                }
                _ => bridge::blocking(move || read_local(&path)).await,
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(doc) = this.doc(id) {
                    doc.state = match read {
                        Ok(file) => DocState::Read(Box::new(file)),
                        Err(why) => DocState::Failed(why),
                    };
                    this.doc_load_versions(id, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn doc_load_versions(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(doc) = self.doc(id) else { return };
        let (Loc::Remote(sid), DocState::Read(file) | DocState::Open { file, .. }) =
            (doc.loc.clone(), &doc.state)
        else {
            return;
        };
        let path = file.path.clone();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let found =
                bridge::run(async move { api::text_versions(&core, sid, path).await }).await;
            let _ = this.update(cx, |this, cx| {
                if let (Some(doc), Ok(versions)) = (this.doc(id), found) {
                    doc.versions = versions;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Gives files that were read their editor. Needs a window, so it happens
    /// while drawing.
    pub(super) fn docs_prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.fm().docs.current else {
            return;
        };
        let Some(doc) = self.doc(id) else { return };
        if let DocState::Read(file) = &doc.state {
            let file = file.clone();
            let language = language_of(&file.path, &file.text);
            let text = file.text.clone();
            let editor = cx.new(|cx| {
                EditorState::new(window, cx)
                    .language(language)
                    .line_number(true)
                    .soft_wrap(false)
                    .default_value(text)
            });
            cx.subscribe(&editor, move |this, editor, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    let now = editor.read(cx).value();
                    if let Some(doc) = this.doc(id) {
                        if let DocState::Open { file, .. } = &doc.state {
                            doc.dirty = file.text != now.as_str();
                        }
                        doc.after = None;
                    }
                    cx.notify();
                }
            })
            .detach();
            editor.update(cx, |editor, cx| editor.focus(window, cx));
            if let Some(doc) = self.doc(id) {
                doc.state = DocState::Open { file, editor };
            }
        }
        let Some(doc) = self.doc(id) else { return };
        if let DocState::Open { editor, .. } = &doc.state {
            if let Some(line) = doc.line.take() {
                let at = Position::new(line.saturating_sub(1), 0);
                editor
                    .clone()
                    .update(cx, |editor, cx| editor.set_cursor_position(at, window, cx));
            }
        }
    }

    /// Gives the keyboard to the text on screen.
    pub(super) fn docs_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(DocState::Open { editor, .. }) = self.fm().docs.shown().map(|d| &d.state) {
            editor
                .clone()
                .update(cx, |editor, cx| editor.focus(window, cx));
        }
    }

    pub(super) fn doc_save_current(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.fm().docs.current {
            self.doc_save(id, false, false, cx);
        }
    }

    /// `over`: even over changes somebody else made. `despite`: even when its
    /// program finds a mistake.
    fn doc_save(&mut self, id: u64, over: bool, despite: bool, cx: &mut Context<Self>) {
        let Some(doc) = self.doc(id) else { return };
        let DocState::Open { file, editor } = &doc.state else {
            return;
        };
        if doc.saving {
            return;
        }
        let (file, editor) = (file.as_ref().clone(), editor.clone());
        doc.saving = true;
        doc.after = None;
        let loc = doc.loc.clone();
        let text = editor.read(cx).value().to_string();
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let (from, new) = (file.clone(), text.clone());
            let saved = match loc.clone() {
                Loc::Remote(sid) => {
                    let core = core.clone();
                    bridge::run(async move {
                        api::text_save(&core, sid, from, new, over, despite).await
                    })
                    .await
                }
                _ => bridge::blocking(move || save_local(&from, &new, over)).await,
            };
            let done = this.update(cx, |this, cx| this.doc_saved(id, text, saved, cx));
            let (Ok(true), Loc::Remote(sid)) = (done, loc) else {
                return;
            };
            // Its program has a look, once it is in place.
            let path = file.path.clone();
            if api::config_checker(&path).is_none() {
                return;
            }
            let checked =
                bridge::run(async move { api::config_check(&core, sid, path).await }).await;
            let _ = this.update(cx, |this, cx| this.doc_checked(id, checked, cx));
        })
        .detach();
    }

    /// Takes in how a save ended. True when the file is saved.
    fn doc_saved(
        &mut self,
        id: u64,
        text: String,
        saved: Result<api::Saved, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(doc) = self.doc(id) else {
            return false;
        };
        doc.saving = false;
        cx.notify();
        let DocState::Open { file, editor } = &mut doc.state else {
            return false;
        };
        let say = |ok, text: String| After {
            ok,
            text,
            detail: String::new(),
            action: None,
        };
        match saved {
            Ok(api::Saved::Done { stamp, kept }) => {
                file.stamp = stamp;
                let more = editor.read(cx).value().as_str() != text;
                file.text = text;
                doc.dirty = more;
                doc.changes = None;
                doc.after = Some(After {
                    action: kept.map(Next::PutBack),
                    ..say(true, "Saved".into())
                });
                let (loc, path) = (doc.loc.clone(), doc.path.clone());
                if let Some(dir) = loc.parent(&path) {
                    self.fm_refresh_where(&loc, &dir, cx);
                }
                self.doc_load_versions(id, cx);
                true
            }
            Ok(api::Saved::Changed) => {
                let name = doc.loc.name_of(&doc.path);
                self.confirm(
                    Confirm::new(
                        format!("Somebody else changed {name}"),
                        "It isn't the file you opened anymore. Save your version over theirs? Theirs is kept under Earlier versions.",
                    )
                    .confirm_label("Save mine")
                    .danger(),
                    move |this, _, cx| this.doc_save(id, true, false, cx),
                    cx,
                );
                false
            }
            Ok(api::Saved::Refused { by, said }) => {
                doc.after = Some(After {
                    detail: said,
                    ..say(
                        false,
                        format!("Not saved: {by} says there is a mistake in it, and that could lock you out"),
                    )
                });
                false
            }
            Err(why) => {
                doc.after = Some(say(false, format!("Not saved: {why}")));
                false
            }
        }
    }

    fn doc_checked(&mut self, id: u64, verdict: Option<api::Verdict>, cx: &mut Context<Self>) {
        let Some(doc) = self.doc(id) else { return };
        let kept = match doc.after.take() {
            Some(After {
                action: Some(Next::PutBack(kept)),
                ..
            }) => Some(kept),
            _ => None,
        };
        let apply = api::config_checker(&doc.path).and_then(|c| c.apply);
        doc.after = Some(match verdict {
            Some(v) if !v.ok => After {
                ok: false,
                text: format!("Saved, but {} says there is a mistake in it", v.by),
                detail: v.said,
                action: kept.map(Next::PutBack),
            },
            Some(v) => After {
                ok: true,
                text: format!("Saved, and {} says it is fine", v.by),
                detail: String::new(),
                action: apply.map(Next::Apply),
            },
            None => After {
                ok: true,
                text: "Saved".into(),
                detail: String::new(),
                action: apply.map(Next::Apply),
            },
        });
        cx.notify();
    }

    /// The button after a save.
    fn doc_next(&mut self, id: u64, next: Next, cx: &mut Context<Self>) {
        let Some(doc) = self.doc(id) else { return };
        let (Loc::Remote(sid), DocState::Open { file, .. }) = (doc.loc.clone(), &doc.state) else {
            return;
        };
        let path = file.path.clone();
        doc.after = None;
        doc.saving = true;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let step = next.clone();
            let done = bridge::run(async move {
                match step {
                    Next::Apply(_) => api::config_apply(&core, sid, path).await,
                    Next::PutBack(version) => api::text_put_back(&core, sid, path, version)
                        .await
                        .map(|_| ()),
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                let Some(doc) = this.doc(id) else { return };
                doc.saving = false;
                let ok = done.is_ok();
                let (text, detail) = match (&next, done) {
                    (Next::Apply(apply), Ok(())) => {
                        (format!("Done: {}", apply.label), String::new())
                    }
                    (Next::PutBack(_), Ok(())) => {
                        ("The version from before is back".into(), String::new())
                    }
                    (Next::Apply(apply), Err(why)) => (format!("{} didn't work", apply.label), why),
                    (Next::PutBack(_), Err(why)) => ("It couldn't be put back".into(), why),
                };
                let reload = ok && matches!(next, Next::PutBack(_));
                if reload {
                    this.doc_load(id, cx);
                }
                if let Some(doc) = this.doc(id) {
                    doc.after = Some(After {
                        ok,
                        text,
                        detail,
                        action: None,
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows what the text changes in the file, or goes back to the text.
    fn doc_toggle_changes(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(doc) = self.doc(id) else { return };
        if doc.changes.take().is_none() {
            if let DocState::Open { file, editor } = &doc.state {
                let (old, name) = (file.text.clone(), doc.loc.name_of(&doc.path));
                let new = editor.read(cx).value().to_string();
                let changes = Self::changes("What you changed".into(), &name, &old, &new, None, cx);
                if let Some(doc) = self.doc(id) {
                    doc.changes = Some(changes);
                }
            }
        }
        cx.notify();
    }

    fn changes(
        title: String,
        name: &str,
        old: &str,
        new: &str,
        version: Option<String>,
        cx: &mut Context<Self>,
    ) -> Changes {
        let files = patch(name, old, new).and_then(|patch| DiffFile::parse(&patch).ok());
        Changes {
            title,
            diff: files.map(|files| cx.new(|cx| DiffState::new(files, cx))),
            version,
        }
    }

    /// Compares an earlier version with the text as it is now.
    fn doc_show_version(&mut self, id: u64, version: api::TextVersion, cx: &mut Context<Self>) {
        let Some(doc) = self.doc(id) else { return };
        let Loc::Remote(sid) = doc.loc.clone() else {
            return;
        };
        let name = doc.loc.name_of(&doc.path);
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let from = version.path.clone();
            let old = bridge::run(async move { api::text_read(&core, sid, from).await }).await;
            let _ = this.update(cx, |this, cx| {
                let old = match old {
                    Ok(old) => old,
                    Err(why) => return this.fm_say(why, cx),
                };
                let Some(doc) = this.doc(id) else { return };
                let DocState::Open { editor, .. } = &doc.state else {
                    return;
                };
                let now = editor.read(cx).value().to_string();
                let when = format_time_in(Some(version.replaced));
                let title = format!("What changed since the version from before {when}");
                let version = Some(old.text.clone());
                let changes = Self::changes(title, &name, &old.text, &now, version, cx);
                if let Some(doc) = this.doc(id) {
                    doc.changes = Some(changes);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Puts an earlier version into the editor. Saving it is up to the user.
    fn doc_take_version(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.doc(id) else { return };
        let Some(text) = doc.changes.take().and_then(|c| c.version) else {
            return;
        };
        if let DocState::Open { file, editor } = &doc.state {
            doc.dirty = file.text != text;
            let editor = editor.clone();
            // As typed, so Ctrl+Z goes back.
            editor.update(cx, |editor, cx| editor.replace_all(text, window, cx));
        }
        cx.notify();
    }

    fn doc_versions_menu(
        &mut self,
        id: u64,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.doc(id) else { return };
        let items = doc
            .versions
            .clone()
            .into_iter()
            .map(|version| {
                let label = format!(
                    "Before {} · {}",
                    format_time_in(Some(version.replaced)),
                    format_size(version.size)
                );
                item("version", label, IconName::Clock, move |this, _, cx| {
                    this.doc_show_version(id, version.clone(), cx)
                })
            })
            .collect();
        self.open_menu(position, vec![MenuSection(items)], cx);
    }

    /// Opens the same file as root.
    fn doc_as_root(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(host_id) = self.doc(id).and_then(|d| d.loc.host().map(str::to_string)) else {
            return;
        };
        let then = move |this: &mut Self, sid: String, cx: &mut Context<Self>| {
            let Some(doc) = this.doc(id) else { return };
            doc.loc = Loc::Remote(sid);
            let DocState::Open { file, .. } = &mut doc.state else {
                return this.doc_load(id, cx);
            };
            // Keeps what was typed: root may write it, that is all.
            file.writable = true;
            doc.after = None;
            cx.notify();
        };
        self.files_as_root(host_id, std::rc::Rc::new(then), cx);
    }

    /// Ctrl+W and the cross of a file.
    fn doc_close(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(doc) = self.doc(id) else { return };
        if doc.dirty {
            let name = doc.loc.name_of(&doc.path);
            self.confirm(
                Confirm::new(
                    format!("Close {name} without saving?"),
                    "What you changed in it is lost.",
                )
                .confirm_label("Close without saving")
                .danger(),
                move |this, _, cx| {
                    if let Some(doc) = this.doc(id) {
                        doc.dirty = false;
                    }
                    this.doc_close(id, cx);
                },
                cx,
            );
            return;
        }
        let docs = &mut self.fm_mut().docs;
        let at = docs.list.iter().position(|d| d.id == id);
        docs.list.retain(|d| d.id != id);
        if docs.current == Some(id) {
            // The one beside it, or the panes after the last.
            let next = at.map(|i| i.saturating_sub(1));
            docs.current = next.and_then(|i| docs.list.get(i)).map(|d| d.id);
        }
        self.fm_mut().refocus = true;
        cx.notify();
    }

    pub(super) fn doc_close_current(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.fm().docs.current {
            self.doc_close(id, cx);
        }
    }

    /// Shows the files that are open in the editor again.
    pub(super) fn docs_show(&mut self, cx: &mut Context<Self>) {
        let docs = &mut self.fm_mut().docs;
        docs.current = docs.list.last().map(|d| d.id);
        cx.notify();
    }

    // ---------- drawing ----------

    pub(super) fn docs_render(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let docs = &self.fm().docs;
        let doc = docs.shown()?;
        let t = cx.az().clone();
        let id = doc.id;

        let mut tabs = div()
            .id("doc-tabs")
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .items_center()
            .gap_1()
            .child(
                button("doc-back")
                    .secondary()
                    .bar()
                    .icon(IconName::ArrowLeft, 14.)
                    .label("Files")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.fm_mut().docs.hide();
                        this.fm_mut().refocus = true;
                        cx.notify();
                    })),
            )
            .child(div().w(px(4.)));
        for other in &docs.list {
            let (other_id, on) = (other.id, other.id == id);
            let name = other.loc.name_of(&other.path);
            let place = self.fm_loc_label(&other.loc);
            tabs = tabs.child(
                div()
                    .id(("doc-tab", other_id))
                    .flex()
                    .min_w_0()
                    .max_w(px(240.))
                    .items_center()
                    .gap_2()
                    .pl_3()
                    .pr_1()
                    .py(px(4.))
                    .rounded_md_tw()
                    .cursor_pointer()
                    .text_sm_tw()
                    .bg(if on {
                        t.bg_card
                    } else {
                        gpui::transparent_black()
                    })
                    .text_color(if on { t.text } else { t.text_muted })
                    .hover(|s| s.bg(t.bg_card_hover))
                    .tooltip(crate::ui::tooltip::text(format!(
                        "{} on {place}",
                        other.path
                    )))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.fm_mut().docs.current = Some(other_id);
                        cx.notify();
                    }))
                    .when(other.loc.is_root(), |d| d.child(root_badge(cx)))
                    .child(div().min_w_0().truncate().child(name))
                    .when(other.dirty, |d| {
                        d.child(div().flex_none().size(px(7.)).rounded_full().bg(t.accent))
                    })
                    .child(
                        div()
                            .id(("doc-tab-close", other_id))
                            .flex_none()
                            .rounded_md_tw()
                            .hover(|s| s.bg(t.border_subtle))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.doc_close(other_id, cx);
                            }))
                            .child(icon(IconName::WindowClose).size(12.)),
                    ),
            );
        }

        let place = self.fm_loc_label(&doc.loc);
        let writable = match &doc.state {
            DocState::Open { file, .. } => file.writable,
            _ => true,
        };
        let open = matches!(doc.state, DocState::Open { .. });
        let showing = doc.changes.is_some();
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_2()
            .py(px(6.))
            .child(tabs)
            .when(open && (doc.dirty || showing), |d| {
                d.child(
                    button("doc-changes")
                        .ghost()
                        .bar()
                        .label(if showing {
                            "Back to the text"
                        } else {
                            "What changed"
                        })
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.doc_toggle_changes(id, cx)),
                        ),
                )
            })
            .when(open && !doc.versions.is_empty() && !showing, |d| {
                d.child(
                    button("doc-versions")
                        .ghost()
                        .bar()
                        .label("Earlier versions")
                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                            this.doc_versions_menu(id, ev.position(), cx)
                        })),
                )
            })
            .when(open, |d| {
                d.child(
                    button("doc-save")
                        .primary()
                        .bar()
                        .disabled(!doc.dirty || doc.saving || !writable)
                        .label(if doc.saving { "Saving…" } else { "Save" })
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.doc_save(id, false, false, cx)),
                        ),
                )
            });

        let head = div()
            .flex()
            .flex_none()
            .flex_col()
            .border_b_1()
            .border_color(t.border_subtle)
            .child(bar)
            .child(
                div()
                    .px_3()
                    .pb(px(6.))
                    .truncate()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child(format!("{} on {place}", doc.path)),
            );

        let strip = |ok: bool| {
            let color = if ok { t.host_green } else { t.danger };
            div()
                .flex()
                .flex_none()
                .items_start()
                .gap_3()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(t.border_subtle)
                .bg(with_alpha(color, 0.08))
                .text_sm_tw()
                .text_color(t.text)
                .child(
                    div()
                        .flex_none()
                        .mt(px(6.))
                        .size(px(8.))
                        .rounded_full()
                        .bg(color),
                )
        };
        let read_only = (open && !writable).then(|| {
            let who = doc.loc.host().and_then(|host_id| {
                self.hosts
                    .iter()
                    .find(|h| h.id == host_id)
                    .map(|h| h.username.clone())
            });
            let root = doc.loc.is_root() || who.is_none();
            strip(false)
                .child(div().flex_1().child(match &who {
                    Some(who) if !root => format!("{who} may read this file, but not change it."),
                    _ => "This file can't be changed.".into(),
                }))
                .when(!root, |d| {
                    d.child(
                        button("doc-root")
                            .secondary()
                            .bar()
                            .label("Edit as root")
                            .on_click(cx.listener(move |this, _, _, cx| this.doc_as_root(id, cx))),
                    )
                })
        });
        let after = doc.after.as_ref().map(|after| {
            let next = after.action.clone();
            strip(after.ok)
                .child(div().min_w_0().flex_1().child(after.text.clone()).when(
                    !after.detail.is_empty(),
                    |d| {
                        d.child(
                            div()
                                .id("doc-detail")
                                .mt_1()
                                .max_h(px(140.))
                                .overflow_y_scroll()
                                .mono()
                                .text_px(11.5)
                                .text_color(t.text_secondary)
                                .child(after.detail.clone()),
                        )
                    },
                ))
                .when_some(next, |d, next| {
                    let label = match &next {
                        Next::Apply(apply) => apply.label.clone(),
                        Next::PutBack(_) if after.ok => "Undo this save".into(),
                        Next::PutBack(_) => "Put the old version back".into(),
                    };
                    d.child(button("doc-next").secondary().bar().label(label).on_click(
                        cx.listener(move |this, _, _, cx| this.doc_next(id, next.clone(), cx)),
                    ))
                })
        });

        let centered = || {
            div()
                .flex()
                .flex_1()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .p_5()
                .text_sm_tw()
                .text_color(t.text_secondary)
        };
        let body = match (&doc.changes, &doc.state) {
            (Some(changes), _) => div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .text_sm_tw()
                        .text_color(t.text)
                        .child(div().flex_1().child(changes.title.clone()))
                        .when(changes.version.is_some() && changes.diff.is_some(), |d| {
                            d.child(
                                button("doc-take")
                                    .primary()
                                    .bar()
                                    .label("Take this version back")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.doc_take_version(id, window, cx)
                                    })),
                            )
                        }),
                )
                .child(match &changes.diff {
                    Some(diff) => div()
                        .flex_1()
                        .min_h_0()
                        .child(
                            Diff::new(diff)
                                .header_visible(false)
                                .hunk_separator(DiffHunkSeparator::Simple)
                                .size_full(),
                        )
                        .into_any_element(),
                    None => centered().child("They are the same.").into_any_element(),
                })
                .into_any_element(),
            (None, DocState::Loading | DocState::Read(_)) => centered()
                .child(icon(IconName::Loader2).size(20.).color(t.accent).spin())
                .into_any_element(),
            (None, DocState::Failed(why)) => {
                let denied = why.contains(api::DENIED) && doc.loc.host().is_some();
                let (loc, path) = (doc.loc.clone(), doc.path.clone());
                centered()
                    .child(why.clone())
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .when(denied && !doc.loc.is_root(), |d| {
                                d.child(
                                    button("doc-failed-root")
                                        .primary()
                                        .label("Open as root")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.doc_as_root(id, cx)
                                        })),
                                )
                            })
                            .when(!denied, |d| {
                                d.child(
                                    button("doc-failed-open")
                                        .secondary()
                                        .label("Open in my app")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.fm_mut().docs.hide();
                                            this.open_with(loc.clone(), path.clone(), 0, cx)
                                        })),
                                )
                            })
                            .child(
                                button("doc-failed-close")
                                    .secondary()
                                    .label("Close")
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.doc_close(id, cx)),
                                    ),
                            ),
                    )
                    .into_any_element()
            }
            (None, DocState::Open { editor, .. }) => div()
                .flex_1()
                .min_h_0()
                .child(
                    Editor::new(editor)
                        .appearance(false)
                        .bordered(false)
                        .readonly(!writable)
                        .h(gpui::relative(1.))
                        .font(gpui::Font {
                            features: gpui::FontFeatures::disable_ligatures(),
                            ..gpui::font("JetBrains Mono")
                        })
                        .text_size(px(13.)),
                )
                .into_any_element(),
        };
        Some(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .m(px(8.))
                .rounded_lg_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_panel)
                .overflow_hidden()
                .child(head)
                .children(read_only)
                .children(after)
                .child(body)
                .into_any_element(),
        )
    }
}

/// The mark on everything that is done as root.
pub(super) fn root_badge(cx: &gpui::App) -> gpui::Div {
    let t = cx.az();
    div()
        .flex_none()
        .px(px(5.))
        .rounded_sm_tw()
        .bg(with_alpha(t.danger, 0.16))
        .text_px(10.5)
        .medium()
        .text_color(t.danger)
        .child("root")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages() {
        let of = |path: &str, text: &str| language_of(path, text);
        assert_eq!(of("/etc/nginx/sites-enabled/blog", ""), "nginx");
        assert_eq!(of("/etc/apache2/ports.conf", ""), "Apache Conf");
        assert_eq!(of("/etc/systemd/system/bot.service", ""), "ini");
        assert_eq!(of("/srv/app/docker-compose.yml", ""), "yml");
        assert_eq!(of("/srv/app/.env.local", ""), ".env");
        assert_eq!(
            of("/usr/local/bin/deploy", "#!/usr/bin/env python3\n"),
            "python"
        );
        assert_eq!(of("/usr/local/bin/deploy", "#!/bin/sh -e\n"), "bash");
        assert_eq!(of("/root/.bashrc", "alias x=y"), "bash");
        assert_eq!(of("C:\\site\\index.html", ""), "html");
        assert_eq!(of("/etc/hostname", "box\n"), "text");
    }

    #[test]
    fn a_patch_the_diff_view_can_read() {
        let old = "a\nb\nc\n";
        let patch_text = patch("it's x.conf", old, "a\nB\nc\nd").unwrap();
        let files = DiffFile::parse(&patch_text).unwrap();
        assert_eq!(files.len(), 1);
        assert!(patch("x", old, old).is_none());
    }

    #[test]
    fn a_local_file_keeps_its_line_ends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, b"one\r\ntwo\r\n").unwrap();
        let path = path.to_string_lossy().to_string();
        let file = read_local(&path).unwrap();
        assert_eq!(file.text, "one\ntwo\n");
        let saved = save_local(&file, "one\n2\n", false).unwrap();
        assert!(matches!(saved, api::Saved::Done { .. }));
        assert_eq!(std::fs::read(&path).unwrap(), b"one\r\n2\r\n");
        // `file` is from before that.
        let late = save_local(&file, "late\n", false).unwrap();
        assert_eq!(late, api::Saved::Changed);
    }
}
