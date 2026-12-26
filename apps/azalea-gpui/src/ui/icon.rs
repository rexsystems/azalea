//! Icons from the two packs (Settings > Appearance > Icons), drawn as SVG masks
//! so they take the current text color like `currentColor` did.

use gpui::{
    prelude::*, px, svg, AnimationExt, App, Global, Hsla, IntoElement, RenderOnce, SharedString,
    Window,
};

use crate::kv;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconPack {
    Hugeicons,
    Pixelart,
}

pub struct IconPackDefinition {
    pub id: IconPack,
    pub name: &'static str,
    pub description: &'static str,
}

pub const ICON_PACKS: &[IconPackDefinition] = &[
    IconPackDefinition {
        id: IconPack::Hugeicons,
        name: "Simple Icons",
        description: "Default rounded stroke icons.",
    },
    IconPackDefinition {
        id: IconPack::Pixelart,
        name: "Pixel Icons",
        description: "Experimental 24×24 pixel set.",
    },
];

impl IconPack {
    pub fn as_str(self) -> &'static str {
        match self {
            IconPack::Hugeicons => "hugeicons",
            IconPack::Pixelart => "pixelart",
        }
    }
}

const STORAGE_KEY: &str = "azalea-icon-pack";

pub struct ActiveIconPack(pub IconPack);
impl Global for ActiveIconPack {}

pub fn init(cx: &mut App) {
    let pack = match kv::get(STORAGE_KEY).as_deref() {
        Some("pixelart") => IconPack::Pixelart,
        _ => IconPack::Hugeicons,
    };
    cx.set_global(ActiveIconPack(pack));
}

pub fn icon_pack(cx: &App) -> IconPack {
    cx.global::<ActiveIconPack>().0
}

pub fn set_icon_pack(pack: IconPack, cx: &mut App) {
    kv::set(STORAGE_KEY, pack.as_str());
    cx.set_global(ActiveIconPack(pack));
    cx.refresh_windows();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // The server panels to come use the rest.
pub enum IconName {
    Activity,
    AlertTriangle,
    Archive,
    ArrowLeft,
    ArrowLeftRight,
    ArrowRight,
    ArrowUp,
    Brain,
    Check,
    ChevronDown,
    ChevronUp,
    Clock,
    Columns2,
    Container,
    Copy,
    Cpu,
    Cube,
    Download,
    EthernetPort,
    ExternalLink,
    Eye,
    EyeOff,
    File,
    FileCode,
    FileKey,
    FileKey2,
    FilePlus,
    FileText,
    Filter,
    Fingerprint,
    Folder,
    FolderPlus,
    FolderSync,
    FolderTree,
    FolderX,
    Gamepad,
    Gauge,
    Globe,
    HardDrive,
    HardDriveUpload,
    HelpCircle,
    Home,
    Image,
    KeyRound,
    Laptop,
    Layers,
    Loader2,
    Lock,
    LogOut,
    Logs,
    Message,
    Minus,
    More,
    Network,
    NotEqual,
    Paste,
    Pause,
    Pencil,
    Play,
    Plus,
    Power,
    Rain,
    Ram,
    Record,
    RefreshCw,
    Save,
    Scissors,
    Search,
    Server,
    Settings,
    Share,
    Shield,
    Sparkles,
    Square,
    SquareTerminal,
    Star,
    Stethoscope,
    Stop,
    Sun,
    Tag,
    TerminalSquare,
    Tick,
    Trash2,
    Undo,
    Upload,
    User,
    Users,
    WindowClose,
    X,
    Zap,
}

impl IconName {
    pub fn file_stem(self) -> &'static str {
        // The Debug name is the file name the generator wrote.
        match self {
            IconName::Activity => "Activity",
            IconName::AlertTriangle => "AlertTriangle",
            IconName::Archive => "Archive",
            IconName::ArrowLeft => "ArrowLeft",
            IconName::ArrowLeftRight => "ArrowLeftRight",
            IconName::ArrowRight => "ArrowRight",
            IconName::ArrowUp => "ArrowUp",
            IconName::Brain => "Brain",
            IconName::Check => "Check",
            IconName::ChevronDown => "ChevronDown",
            IconName::ChevronUp => "ChevronUp",
            IconName::Clock => "Clock",
            IconName::Columns2 => "Columns2",
            IconName::Container => "Container",
            IconName::Copy => "Copy",
            IconName::Cpu => "Cpu",
            IconName::Cube => "Cube",
            IconName::Download => "Download",
            IconName::EthernetPort => "EthernetPort",
            IconName::ExternalLink => "ExternalLink",
            IconName::Eye => "Eye",
            IconName::EyeOff => "EyeOff",
            IconName::File => "File",
            IconName::FileCode => "FileCode",
            IconName::FileKey => "FileKey",
            IconName::FileKey2 => "FileKey2",
            IconName::FilePlus => "FilePlus",
            IconName::FileText => "FileText",
            IconName::Filter => "Filter",
            IconName::Fingerprint => "Fingerprint",
            IconName::Folder => "Folder",
            IconName::FolderPlus => "FolderPlus",
            IconName::FolderSync => "FolderSync",
            IconName::FolderTree => "FolderTree",
            IconName::FolderX => "FolderX",
            IconName::Gamepad => "Gamepad",
            IconName::Gauge => "Gauge",
            IconName::Globe => "Globe",
            IconName::HardDrive => "HardDrive",
            IconName::HardDriveUpload => "HardDriveUpload",
            IconName::HelpCircle => "HelpCircle",
            IconName::Home => "Home",
            IconName::Image => "Image",
            IconName::KeyRound => "KeyRound",
            IconName::Laptop => "Laptop",
            IconName::Layers => "Layers",
            IconName::Loader2 => "Loader2",
            IconName::Lock => "Lock",
            IconName::LogOut => "LogOut",
            IconName::Logs => "Logs",
            IconName::Message => "Message",
            IconName::Minus => "Minus",
            IconName::More => "More",
            IconName::Network => "Network",
            IconName::NotEqual => "NotEqual",
            IconName::Paste => "Paste",
            IconName::Pause => "Pause",
            IconName::Pencil => "Pencil",
            IconName::Play => "Play",
            IconName::Plus => "Plus",
            IconName::Power => "Power",
            IconName::Rain => "Rain",
            IconName::Ram => "Ram",
            IconName::Record => "Record",
            IconName::RefreshCw => "RefreshCw",
            IconName::Save => "Save",
            IconName::Scissors => "Scissors",
            IconName::Search => "Search",
            IconName::Server => "Server",
            IconName::Settings => "Settings",
            IconName::Share => "Share",
            IconName::Shield => "Shield",
            IconName::Sparkles => "Sparkles",
            IconName::Square => "Square",
            IconName::SquareTerminal => "SquareTerminal",
            IconName::Star => "Star",
            IconName::Stethoscope => "Stethoscope",
            IconName::Stop => "Stop",
            IconName::Sun => "Sun",
            IconName::Tag => "Tag",
            IconName::TerminalSquare => "TerminalSquare",
            IconName::Tick => "Tick",
            IconName::Trash2 => "Trash2",
            IconName::Undo => "Undo",
            IconName::Upload => "Upload",
            IconName::User => "User",
            IconName::Users => "Users",
            IconName::WindowClose => "WindowClose",
            IconName::X => "X",
            IconName::Zap => "Zap",
        }
    }
}

/// `<Icon size={..} strokeWidth={..} />`.
#[derive(IntoElement)]
pub struct Icon {
    name: IconName,
    size: f32,
    stroke: f32,
    color: Option<Hsla>,
    spin: bool,
    pack: Option<IconPack>,
    rotate: f32,
}

pub fn icon(name: IconName) -> Icon {
    Icon {
        name,
        size: 18.0,
        stroke: 1.75,
        color: None,
        spin: false,
        pack: None,
        rotate: 0.0,
    }
}

impl Icon {
    pub fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }
    pub fn stroke(mut self, stroke: f32) -> Self {
        self.stroke = stroke;
        self
    }
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
    /// Draw from this pack instead of the active one (the Settings previews).
    pub fn pack(mut self, pack: IconPack) -> Self {
        self.pack = Some(pack);
        self
    }
    /// A fixed rotation in degrees (`rotate-180`).
    pub fn rotate(mut self, degrees: f32) -> Self {
        self.rotate = degrees;
        self
    }
    /// `animate-spin`, used on Loader2.
    pub fn spin(mut self) -> Self {
        self.spin = true;
        self
    }

    fn path_and_size(&self, cx: &App) -> (SharedString, f32) {
        match self.pack.unwrap_or_else(|| icon_pack(cx)) {
            IconPack::Hugeicons => {
                // Match the pixel pack's ~24px chrome size (hugeiconsPack.tsx).
                let resolved = (self.size + 6.0).max(22.0);
                let suffix = match self.stroke {
                    s if (s - 1.75).abs() < 0.01 => String::new(),
                    s if s <= 1.6 => "@1.5".into(),
                    s if s <= 2.1 => "@2".into(),
                    s if s <= 2.35 => "@2.25".into(),
                    s if s <= 2.6 => "@2.5".into(),
                    _ => "@2.75".into(),
                };
                (
                    format!("icons/huge/{}{}.svg", self.name.file_stem(), suffix).into(),
                    resolved,
                )
            }
            IconPack::Pixelart => {
                let snapped = if self.size <= 28.0 {
                    24.0
                } else if self.size <= 54.0 {
                    48.0
                } else {
                    ((self.size / 24.0).round() * 24.0).max(24.0)
                };
                (
                    format!("icons/pixel/{}.svg", self.name.file_stem()).into(),
                    snapped,
                )
            }
        }
    }
}

impl RenderOnce for Icon {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (path, size) = self.path_and_size(cx);
        // `currentColor`: the inherited text color.
        let color = self.color.unwrap_or_else(|| window.text_style().color);
        let el = svg()
            .path(path)
            .size(px(size))
            .flex_none()
            .text_color(color);
        if self.spin {
            el.with_transformation(gpui::Transformation::rotate(gpui::radians(0.)))
                .with_animation(
                    "spin",
                    gpui::Animation::new(std::time::Duration::from_secs(1)).repeat(),
                    |svg, delta| {
                        svg.with_transformation(gpui::Transformation::rotate(gpui::percentage(
                            delta,
                        )))
                    },
                )
                .into_any_element()
        } else if self.rotate != 0.0 {
            el.with_transformation(gpui::Transformation::rotate(gpui::radians(
                self.rotate.to_radians(),
            )))
            .into_any_element()
        } else {
            el.into_any_element()
        }
    }
}

/// An SVG drawn as a mask from a bundled path (window chrome, logo).
pub fn mask(path: &'static str, size: f32) -> gpui::Svg {
    svg().path(path).size(px(size)).flex_none()
}
