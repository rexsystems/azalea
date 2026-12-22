//! Files: a two-pane file manager (this computer on one side, a server on
//! the other, or two servers), so nobody needs WinSCP or FileZilla.
//!
//! - folders on both sides, sortable, filterable, with hidden files on demand
//! - multi-select (click, Ctrl/Cmd, Shift, Ctrl+A), keyboard (F2 rename, F3
//!   preview, F5 copy, F6 move, F7 new folder, Del delete, Enter, Backspace)
//! - drag between panes or onto a folder, or from the desktop
//! - a transfer queue: three at a time, speed and time left, cancel, retry,
//!   resume of partial files, folders, modification times kept
//! - compare (what's only here, what's newer) and update the other side
//! - live folders: what is saved here is uploaded a moment later
//! - permissions editor with octal, recursive; folder size (du)
//! - on the server: copy without downloading, pack into .tar.gz/.zip, unpack,
//!   search by name, open a terminal there
//! - preview and edit text, view pictures; bookmarks per server
//!
//! `model` holds the panes and jobs, `nav`, `transfer`, `edit` and `menus` act
//! on them, `view` and `panels` draw. The engine is `azalea_core::sessions::sftp_ops`.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    div, prelude::*, px, uniform_list, AnyElement, Context, Entity, ExternalPaths, FocusHandle,
    MouseButton, ScrollStrategy, SharedString, UniformListScrollHandle, Window,
};
use gpui_component::input::{InputEvent, InputState, Textarea, TextareaState};

use crate::api::{self, Conflict, RemoteEntry, TransferProgress};
use crate::app::{AppState, PendingPrompt, TabStatus};
use crate::bridge;
use crate::components::context_menu::{item, MenuItem, MenuSection};
use crate::theme::{with_alpha, ActiveAz};
use crate::ui::field::{bare_input, set_value, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::overlay::Confirm;
use crate::ui::style::Tw;

mod edit;
mod live;
mod local;
mod menus;
mod model;
mod nav;
mod panels;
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
        FmOpen,
        FmUp,
        FmSelectAll,
        FmRefresh,
        FmPreview,
        FmCursorUp,
        FmCursorDown,
        FmProperties,
        FmEscape
    ]
);

pub fn bind_keys(cx: &mut gpui::App) {
    use gpui::KeyBinding as K;
    let c = Some("FileManager");
    cx.bind_keys([
        K::new("f5", FmCopy, c),
        K::new("f6", FmMove, c),
        K::new("f7", FmMkdir, c),
        K::new("f2", FmRename, c),
        K::new("f3", FmPreview, c),
        K::new("delete", FmDelete, c),
        K::new("f8", FmDelete, c),
        K::new("enter", FmOpen, c),
        K::new("backspace", FmUp, c),
        K::new("up", FmCursorUp, c),
        K::new("down", FmCursorDown, c),
        K::new("alt-enter", FmProperties, c),
        K::new("escape", FmEscape, c),
        #[cfg(target_os = "macos")]
        K::new("cmd-a", FmSelectAll, c),
        #[cfg(target_os = "macos")]
        K::new("cmd-r", FmRefresh, c),
        #[cfg(target_os = "macos")]
        K::new("cmd-backspace", FmDelete, c),
        #[cfg(not(target_os = "macos"))]
        K::new("ctrl-a", FmSelectAll, c),
        #[cfg(not(target_os = "macos"))]
        K::new("ctrl-r", FmRefresh, c),
    ]);
}

const ROW_H: f32 = 26.;
/// Transfers running at once.
const PARALLEL: usize = 3;
const CONFLICT_KEY: &str = "azalea-fm-conflict";
const HIDDEN_KEY: &str = "azalea-fm-hidden";
const BOOKMARKS_KEY: &str = "azalea-fm-bookmarks";
