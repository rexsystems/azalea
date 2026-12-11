//! Bundled assets: icons, fonts, OS and provider logos. Falls back to the
//! GPUI Kit assets for icons its own widgets use.

use std::borrow::Cow;

use gpui::{App, AssetSource, Result, SharedString};
use include_dir::{include_dir, Dir};

static ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/assets");

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(file) = ASSETS.get_file(path) {
            return Ok(Some(Cow::Borrowed(file.contents())));
        }
        gpui_kit_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut out: Vec<SharedString> = ASSETS
            .get_dir(path)
            .map(|dir| {
                dir.entries()
                    .iter()
                    .map(|e| SharedString::from(e.path().to_string_lossy().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        out.extend(gpui_kit_assets::Assets.list(path)?);
        Ok(out)
    }
}

pub fn exists(path: &str) -> bool {
    ASSETS.get_file(path).is_some()
}

pub fn bytes(path: &str) -> Option<&'static [u8]> {
    ASSETS.get_file(path).map(|f| f.contents())
}

pub fn load_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = [
        "fonts/Inter-Regular.ttf",
        "fonts/Inter-Medium.ttf",
        "fonts/Inter-SemiBold.ttf",
        "fonts/Inter-Bold.ttf",
        "fonts/JetBrainsMono-Regular.ttf",
        "fonts/JetBrainsMono-Medium.ttf",
        "fonts/JetBrainsMono-Bold.ttf",
        "fonts/JetBrainsMono-Italic.ttf",
    ]
    .iter()
    .filter_map(|p| bytes(p).map(Cow::Borrowed))
    .collect();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        eprintln!("Could not load bundled fonts: {error}");
    }
}
