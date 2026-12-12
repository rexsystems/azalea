//! What a paste holds, and turning pasted pictures into files a model or a
//! server can take. Shared by the terminal, the file browser and the AI chat.

use std::io::Cursor;
use std::path::PathBuf;

use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};

/// What the clipboard holds, in the order a paste should prefer it.
#[derive(Debug, PartialEq)]
pub enum Pasted {
    /// Files copied in a file manager.
    Files(Vec<PathBuf>),
    Text(String),
    Image(Image),
}

/// Reads a clipboard item. Copied files win, then text, then a picture: an
/// app that offers a picture next to its text (a spreadsheet, a word
/// processor) still pastes its text.
pub fn classify(item: &ClipboardItem) -> Option<Pasted> {
    let mut text = String::new();
    let mut image = None;
    let mut files = Vec::new();
    for entry in item.entries() {
        match entry {
            ClipboardEntry::String(s) => text.push_str(s.text()),
            ClipboardEntry::Image(i) if image.is_none() => image = Some(i.clone()),
            ClipboardEntry::Image(_) => {}
            ClipboardEntry::ExternalPaths(p) => files.extend(p.paths().iter().cloned()),
        }
    }
    if !files.is_empty() {
        return Some(Pasted::Files(files));
    }
    if !text.is_empty() {
        return Some(Pasted::Text(text));
    }
    image.map(Pasted::Image)
}

/// A picture ready to send or save.
#[derive(Clone, Debug)]
pub struct PreparedImage {
    pub mime: &'static str,
    pub ext: &'static str,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Limits for pictures sent to a model: Anthropic scales anything over 1568
/// pixels down anyway and refuses files over 5 MB; OpenAI's limits are wider.
pub const MODEL_MAX_SIDE: u32 = 1568;
pub const MODEL_MAX_BYTES: usize = 4_500_000;

fn kept_format(format: ImageFormat) -> Option<(&'static str, &'static str, image::ImageFormat)> {
    match format {
        ImageFormat::Png => Some(("image/png", "png", image::ImageFormat::Png)),
        ImageFormat::Jpeg => Some(("image/jpeg", "jpg", image::ImageFormat::Jpeg)),
        ImageFormat::Webp => Some(("image/webp", "webp", image::ImageFormat::WebP)),
        ImageFormat::Gif => Some(("image/gif", "gif", image::ImageFormat::Gif)),
        _ => None,
    }
}

fn decoder_format(format: ImageFormat) -> Option<image::ImageFormat> {
    Some(match format {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Webp => image::ImageFormat::WebP,
        ImageFormat::Gif => image::ImageFormat::Gif,
        ImageFormat::Bmp => image::ImageFormat::Bmp,
        ImageFormat::Tiff => image::ImageFormat::Tiff,
        ImageFormat::Ico => image::ImageFormat::Ico,
        ImageFormat::Pnm => image::ImageFormat::Pnm,
        _ => return None,
    })
}

/// Makes a pasted picture into PNG, JPEG, WebP or GIF bytes. With `limit`
/// (longest side, bytes) a larger picture is scaled down and, if PNG is
/// still too big, saved as JPEG. Other formats (BMP, TIFF, ...) become PNG.
pub fn prepare_image(img: &Image, limit: Option<(u32, usize)>) -> Result<PreparedImage, String> {
    let Some(format) = decoder_format(img.format) else {
        return Err("This kind of picture can't be pasted. Copy it as PNG or JPEG.".into());
    };
    let (width, height) = image::ImageReader::with_format(Cursor::new(&img.bytes), format)
        .into_dimensions()
        .map_err(|e| format!("Couldn't read the pasted picture: {e}"))?;
    let fits =
        limit.is_none_or(|(side, bytes)| width.max(height) <= side && img.bytes.len() <= bytes);
    if let (true, Some((mime, ext, _))) = (fits, kept_format(img.format)) {
        return Ok(PreparedImage {
            mime,
            ext,
            bytes: img.bytes.clone(),
            width,
            height,
        });
    }
    let mut decoded = image::load_from_memory_with_format(&img.bytes, format)
        .map_err(|e| format!("Couldn't read the pasted picture: {e}"))?;
    if let Some((side, _)) = limit {
        if decoded.width().max(decoded.height()) > side {
            decoded = decoded.resize(side, side, image::imageops::FilterType::Triangle);
        }
    }
    let (w, h) = (decoded.width(), decoded.height());
    let mut png = Vec::new();
    decoded
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| format!("Couldn't convert the pasted picture: {e}"))?;
    if limit.is_none_or(|(_, bytes)| png.len() <= bytes) {
        return Ok(PreparedImage {
            mime: "image/png",
            ext: "png",
            bytes: png,
            width: w,
            height: h,
        });
    }
    let mut jpeg = Vec::new();
    let rgb = decoded.to_rgb8();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut Cursor::new(&mut jpeg), 85)
        .encode_image(&rgb)
        .map_err(|e| format!("Couldn't convert the pasted picture: {e}"))?;
    Ok(PreparedImage {
        mime: "image/jpeg",
        ext: "jpg",
        bytes: jpeg,
        width: w,
        height: h,
    })
}

/// Most bytes read from a picture file someone attaches.
const MAX_PICTURE_FILE: u64 = 40 * 1024 * 1024;

/// Reads a picture file (by its extension) for attaching. None when the file
/// isn't a picture Azalea can read.
pub fn image_from_path(path: &std::path::Path) -> Option<Result<Image, String>> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let format = match ext.as_str() {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "webp" => ImageFormat::Webp,
        "gif" => ImageFormat::Gif,
        "bmp" => ImageFormat::Bmp,
        "tif" | "tiff" => ImageFormat::Tiff,
        _ => return None,
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let read = || -> Result<Image, String> {
        let size = std::fs::metadata(path).map_err(|e| format!("Couldn't open {name}: {e}"))?;
        if size.len() > MAX_PICTURE_FILE {
            return Err(format!("{name} is too big to attach."));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("Couldn't open {name}: {e}"))?;
        Ok(Image::from_bytes(format, bytes))
    };
    Some(read())
}

/// `paste-20261212-153012.png`, from the local time.
pub fn paste_file_name(ext: &str) -> String {
    format!(
        "paste-{}.{ext}",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    )
}

/// `name`, or `name-2`, `name-3`, ... (before the extension) when `taken`
/// says the name is used.
pub fn unique_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    (1..)
        .map(|n| numbered_name(name, n))
        .find(|candidate| !taken(candidate))
        .expect("an unused name")
}

/// `name` for 1, `name-2` for 2 and so on, before the extension.
pub fn numbered_name(name: &str, n: u32) -> String {
    if n <= 1 {
        return name.to_string();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem}-{n}.{ext}"),
        _ => format!("{name}-{n}"),
    }
}

/// A path as a POSIX shell word: left alone when it is plain, single-quoted
/// otherwise.
pub fn shell_quote(path: &str) -> String {
    let plain = !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+=:@,%~".contains(c));
    if plain {
        path.to_string()
    } else {
        format!("'{}'", path.replace('\'', r"'\''"))
    }
}

/// A local path as a word for the local shell: POSIX quoting, or double
/// quotes on Windows (PowerShell and cmd both take them).
pub fn local_shell_quote(path: &str) -> String {
    if cfg!(windows) {
        if path.contains([' ', '&', '(', ')', ';', ',', '\'', '`', '$', '@', '{', '}']) {
            format!("\"{path}\"")
        } else {
            path.to_string()
        }
    } else {
        shell_quote(path)
    }
}

/// Where pasted pictures for a local terminal are saved.
pub fn local_paste_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("azalea")
        .join("pastes")
}

/// Writes a pasted picture into `dir` without replacing anything that is
/// already there. On Unix the folder is 0700 and the file 0600, since a
/// screenshot can hold anything.
pub fn save_local_paste(
    dir: &std::path::Path,
    name: &str,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let mut last_err = None;
    for n in 1..=50 {
        let path = dir.join(numbered_name(name, n));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last_err = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("no free file name")))
}

/// Makes pasted text fit a single-line field: line breaks become spaces.
pub fn single_line(text: &str) -> String {
    text.trim_end_matches(['\r', '\n'])
        .replace("\r\n", " ")
        .replace(['\r', '\n'], " ")
}

#[cfg(test)]
mod tests {
    #[test]
    fn local_pastes_never_replace_a_file() {
        let dir = std::env::temp_dir().join(format!("azalea-paste-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a = save_local_paste(&dir, "shot.png", b"one").unwrap();
        let b = save_local_paste(&dir, "shot.png", b"two").unwrap();
        assert_ne!(a, b);
        assert_eq!(std::fs::read(&a).unwrap(), b"one");
        assert_eq!(std::fs::read(&b).unwrap(), b"two");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&a).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    fn png(w: u32, h: u32) -> Image {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        Image::from_bytes(ImageFormat::Png, bytes)
    }

    #[test]
    fn classify_prefers_files_then_text_then_image() {
        let image = png(2, 2);
        let item = ClipboardItem {
            entries: vec![
                ClipboardEntry::Image(image.clone()),
                ClipboardEntry::String(gpui::ClipboardString::new("cell".into())),
            ],
        };
        assert_eq!(classify(&item), Some(Pasted::Text("cell".into())));
        let item = ClipboardItem::new_image(&image);
        assert!(matches!(classify(&item), Some(Pasted::Image(_))));
        let item = ClipboardItem {
            entries: vec![
                ClipboardEntry::String(gpui::ClipboardString::new("a.txt".into())),
                ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                    vec![PathBuf::from("/tmp/a.txt")].into(),
                )),
            ],
        };
        assert_eq!(
            classify(&item),
            Some(Pasted::Files(vec![PathBuf::from("/tmp/a.txt")]))
        );
        assert_eq!(classify(&ClipboardItem::new_string(String::new())), None);
    }

    #[test]
    fn small_png_is_kept_as_is() {
        let image = png(40, 30);
        let p = prepare_image(&image, Some((MODEL_MAX_SIDE, MODEL_MAX_BYTES))).unwrap();
        assert_eq!((p.mime, p.width, p.height), ("image/png", 40, 30));
        assert_eq!(p.bytes, image.bytes);
    }

    #[test]
    fn large_picture_is_scaled_down() {
        let p = prepare_image(&png(3000, 1500), Some((1000, MODEL_MAX_BYTES))).unwrap();
        assert_eq!((p.width, p.height), (1000, 500));
        assert_eq!(p.mime, "image/png");
    }

    #[test]
    fn bmp_becomes_png() {
        let img = image::RgbImage::from_pixel(5, 4, image::Rgb([1, 2, 3]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Bmp)
            .unwrap();
        let p = prepare_image(&Image::from_bytes(ImageFormat::Bmp, bytes), None).unwrap();
        assert_eq!((p.mime, p.ext, p.width), ("image/png", "png", 5));
    }

    #[test]
    fn svg_is_refused() {
        let svg = Image::from_bytes(ImageFormat::Svg, b"<svg/>".to_vec());
        assert!(prepare_image(&svg, None).is_err());
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("/home/a/x.png"), "/home/a/x.png");
        assert_eq!(shell_quote("/home/a b/x.png"), "'/home/a b/x.png'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(single_line("a\r\nb\nc\n"), "a b c");
    }

    #[test]
    fn unique_names_count_up_before_the_extension() {
        let taken = ["paste.png", "paste-2.png", "notes"];
        let is_taken = |n: &str| taken.contains(&n);
        assert_eq!(unique_name("other.png", is_taken), "other.png");
        assert_eq!(unique_name("paste.png", is_taken), "paste-3.png");
        assert_eq!(unique_name("notes", is_taken), "notes-2");
    }

    #[test]
    fn paste_names_have_the_extension() {
        let name = paste_file_name("png");
        assert!(name.starts_with("paste-") && name.ends_with(".png"));
    }
}
