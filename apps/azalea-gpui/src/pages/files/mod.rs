//! Files: this computer on one side, a server on the other (or two servers),
//! so nobody needs WinSCP or FileZilla.
//!
//! - any saved server opens here, without a terminal; its connection comes
//!   back by itself after a drop, and transfers go on where they stopped
//! - buttons with words: Upload, Download, Edit, Permissions, Sync…; asks what
//!   to do when a file is already there
//! - as root: folders and files that only root may touch, through sudo
//! - an editor with line numbers and colors that keeps earlier versions,
//!   shows what changed, notices edits by others and checks configs
//!   (`nginx -t` and its like) after saving
//! - files open in the user's own programs too, and go back when saved there
//! - deleted things wait in a trash on the server; Undo brings them back
//! - sync with a look at what would change, live folders, search by name and
//!   inside files, archives, permissions in words, bookmarks
//!
//! `model` holds the state; `link`, `nav`, `transfer`, `conflicts`, `edit`,
//! `editor`, `open_with`, `sync` and `live` act on it; the rest draw. The
//! engine is in `azalea_core::sessions` (`files`, `sftp_ops`, `transfer`,
//! `remote_text`, `sync`).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    div, prelude::*, px, uniform_list, AnyElement, Context, Entity, ExternalPaths, FocusHandle,
    MouseButton, ScrollStrategy, SharedString, UniformListScrollHandle, Window,
};
use gpui_component::input::{InputEvent, InputState};

use crate::api::{self, Conflict, TransferProgress};
use crate::app::{AppState, PendingPrompt};
use crate::bridge;
use crate::components::context_menu::{item, MenuItem, MenuSection};
use crate::theme::{with_alpha, ActiveAz};
use crate::ui::controls::button;
use crate::ui::field::{bare_input, set_value, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::overlay::Confirm;
use crate::ui::style::Tw;

mod bin;
mod chooser;
mod clip;
mod conflicts;
mod edit;
mod editor;
mod link;
mod live;
mod local;
mod look;
mod menus;
mod model;
mod nav;
mod open_with;
mod props;
mod queue;
mod sync;
mod toolbar;
mod transfer;
mod view;

pub use live::LiveFolder;
use local::*;
pub use model::*;
pub use view::render;

gpui::actions!(
    files,
    [
        FmCopy,
        FmMove,
        FmMkdir,
        FmRename,
        FmDelete,
        FmDeleteForGood,
        FmOpen,
        FmUp,
        FmSelectAll,
        FmRefresh,
        FmQuickLook,
        FmEdit,
        FmCursorUp,
        FmCursorDown,
        FmSelectUp,
        FmSelectDown,
        FmProperties,
        FmEscape,
        FmAccept,
        FmClipCopy,
        FmClipCut,
        FmClipPaste,
        FmTypePath,
        FmFilter,
        FmSwitch,
        FmBack,
        FmForward,
        EditorSave,
        EditorClose
    ]
);

/// Ctrl and a key, or Cmd on a Mac.
macro_rules! ctrl {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

pub fn bind_keys(cx: &mut gpui::App) {
    use gpui::KeyBinding as K;
    let page = Some("FileManager");
    // Only while the list itself has the focus: these are for typing
    // everywhere else.
    let list = Some("FileList");
    let editor = Some("FileEditor");
    // One of the page's own dialogs is open: the rest has to wait.
    let dialog = Some("FileDialog");
    cx.bind_keys([
        K::new("escape", FmEscape, dialog),
        K::new("enter", FmAccept, dialog),
        K::new("f5", FmCopy, page),
        K::new("f6", FmMove, page),
        K::new("f7", FmMkdir, page),
        K::new("f2", FmRename, page),
        K::new("f3", FmQuickLook, page),
        K::new("f4", FmEdit, page),
        K::new("f8", FmDelete, page),
        K::new("escape", FmEscape, page),
        K::new(ctrl!("r"), FmRefresh, page),
        K::new(ctrl!("l"), FmTypePath, page),
        K::new(ctrl!("f"), FmFilter, page),
        K::new("delete", FmDelete, list),
        K::new("shift-delete", FmDeleteForGood, list),
        K::new("enter", FmOpen, list),
        K::new("space", FmQuickLook, list),
        K::new("backspace", FmUp, list),
        K::new("up", FmCursorUp, list),
        K::new("down", FmCursorDown, list),
        K::new("shift-up", FmSelectUp, list),
        K::new("shift-down", FmSelectDown, list),
        K::new("tab", FmSwitch, list),
        K::new("alt-enter", FmProperties, list),
        K::new("alt-left", FmBack, list),
        K::new("alt-right", FmForward, list),
        K::new(ctrl!("a"), FmSelectAll, list),
        K::new(ctrl!("c"), FmClipCopy, list),
        K::new(ctrl!("x"), FmClipCut, list),
        K::new(ctrl!("v"), FmClipPaste, list),
        #[cfg(target_os = "macos")]
        K::new("cmd-backspace", FmDelete, list),
        K::new(ctrl!("s"), EditorSave, editor),
        K::new(ctrl!("w"), EditorClose, editor),
    ]);
}

const ROW_H: f32 = 30.;
/// Transfers running at once.
const PARALLEL: usize = 3;
/// "0" shows the server alone.
const PANES_KEY: &str = "azalea-fm-two-panes";
const HIDDEN_KEY: &str = "azalea-fm-hidden";
const BOOKMARKS_KEY: &str = "azalea-fm-bookmarks";
/// The folder each server was last left in.
const LAST_KEY: &str = "azalea-fm-last-folders";
