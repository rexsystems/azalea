//! Pictures in the terminal: the kitty graphics protocol, iTerm2 inline
//! images (OSC 1337 File=) and sixel. Used by chafa, timg, viu, yazi,
//! ranger, matplotlib backends, `kitty +kitten icat`, img2sixel...
//!
//! Decoded pictures live in the [`ImageStore`]. Where one sits is recorded
//! the same way as prompt marks (see `shell.rs`): the first cell of each row
//! the picture covers carries a hidden hyperlink `azalea-img:<id>:<row>`, so
//! it scrolls with the text, falls off with the scrollback, and disappears
//! when something is written over its corner or the screen is cleared.

use std::{collections::HashMap, sync::Arc};

use base64::Engine as _;
use gpui::RenderImage;

/// URI prefix of the cell marks that anchor pictures.
pub const IMAGE_URI: &str = "azalea-img:";

/// Bigger pictures are refused (memory, and the GPU atlas).
const MAX_SIDE: u32 = 4096;
/// Pictures kept per terminal; the oldest go first.
const MAX_IMAGES: usize = 64;
/// Encoded payload limit (a 4096² RGBA image in base64 is ~90 MB; that's
/// not a terminal's job).
pub const MAX_PAYLOAD: usize = 24 * 1024 * 1024;

pub struct Stored {
    pub render: Arc<RenderImage>,
    pub cols: usize,
    pub rows: usize,
}

/// A decoded picture waiting to be placed.
pub struct Picture {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Size in cells, when the program asked for one.
    pub cols: Option<usize>,
    pub rows: Option<usize>,
}

impl Picture {
    /// Cells it covers at the current cell size.
    pub fn cells(&self, cell: (f32, f32)) -> (usize, usize) {
        let (cw, ch) = (cell.0.max(1.), cell.1.max(1.));
        let aspect = self.height as f32 / self.width.max(1) as f32;
        match (self.cols, self.rows) {
            (Some(c), Some(r)) => (c.max(1), r.max(1)),
            (Some(c), None) => {
                let px_w = c as f32 * cw;
                (c.max(1), ((px_w * aspect) / ch).ceil().max(1.) as usize)
            }
            (None, Some(r)) => {
                let px_h = r as f32 * ch;
                (
                    ((px_h / aspect.max(1e-6)) / cw).ceil().max(1.) as usize,
                    r.max(1),
                )
            }
            (None, None) => (
                (self.width as f32 / cw).ceil().max(1.) as usize,
                (self.height as f32 / ch).ceil().max(1.) as usize,
            ),
        }
    }
}

/// A kitty transmission spread over several APC chunks (m=1).
#[derive(Default)]
struct KittyPending {
    control: HashMap<char, String>,
    data: String,
}

#[derive(Default)]
pub struct ImageStore {
    next_id: u64,
    pub images: HashMap<u64, Stored>,
    order: Vec<u64>,
    kitty_pending: Option<KittyPending>,
    /// kitty's own image ids (i=) → pictures transmitted but not yet put.
    kitty_saved: HashMap<u32, Arc<Picture>>,
}

impl ImageStore {
    pub fn insert(&mut self, pic: &Picture, cols: usize, rows: usize) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        // gpui wants BGRA.
        let mut bgra = pic.rgba.clone();
        for px in bgra.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let render = image::RgbaImage::from_raw(pic.width, pic.height, bgra)
            .map(|buf| Arc::new(RenderImage::new([image::Frame::new(buf)])));
        if let Some(render) = render {
            self.images.insert(id, Stored { render, cols, rows });
            self.order.push(id);
            while self.order.len() > MAX_IMAGES {
                let old = self.order.remove(0);
                self.images.remove(&old);
            }
        }
        id
    }

    pub fn clear(&mut self) {
        self.images.clear();
        self.order.clear();
        self.kitty_saved.clear();
    }
}

/// What a sequence asked for.
pub enum Outcome {
    Nothing,
    Place(Picture),
    /// Clear every picture.
    ClearAll,
}

pub fn parse_image_uri(uri: &str) -> Option<(u64, usize)> {
    let rest = uri.strip_prefix(IMAGE_URI)?;
    let (id, row) = rest.split_once(':')?;
    Some((id.parse().ok()?, row.parse().ok()?))
}

fn decode_any(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(bytes).ok()?;
    if img.width() > MAX_SIDE || img.height() > MAX_SIDE {
        return None;
    }
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some((rgba.into_raw(), w, h))
}

fn b64(s: &str) -> Option<Vec<u8>> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(clean.as_bytes())
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean.as_bytes()))
        .ok()
}

// ---------- kitty ----------

/// One kitty APC payload (after the leading `G`). Returns what to do and
/// the reply for the program, if any.
pub fn kitty(store: &mut ImageStore, payload: &[u8]) -> (Outcome, Option<String>) {
    let text = String::from_utf8_lossy(payload);
    let (control, data) = text.split_once(';').unwrap_or((&text, ""));
    let mut keys: HashMap<char, String> = HashMap::new();
    for kv in control.split(',') {
        if let Some((k, v)) = kv.split_once('=') {
            if let Some(k) = k.chars().next() {
                keys.insert(k, v.to_string());
            }
        }
    }
    let more = keys.get(&'m').map(String::as_str) == Some("1");
    // Continuation chunks only carry m (and maybe q).
    if let Some(mut pending) = store.kitty_pending.take() {
        pending.data.push_str(data);
        if pending.data.len() > MAX_PAYLOAD {
            return (Outcome::Nothing, None);
        }
        if more {
            store.kitty_pending = Some(pending);
            return (Outcome::Nothing, None);
        }
        keys = pending.control;
        return kitty_complete(store, keys, &pending.data);
    }
    if more {
        store.kitty_pending = Some(KittyPending {
            control: keys,
            data: data.to_string(),
        });
        return (Outcome::Nothing, None);
    }
    kitty_complete(store, keys, data)
}

fn kitty_complete(
    store: &mut ImageStore,
    keys: HashMap<char, String>,
    data: &str,
) -> (Outcome, Option<String>) {
    let get = |k: char| keys.get(&k).map(String::as_str);
    let num = |k: char| get(k).and_then(|v| v.parse::<u32>().ok());
    let action = get('a').unwrap_or("t");
    let quiet = num('q').unwrap_or(0);
    let id = num('i');
    let reply = |msg: &str| -> Option<String> {
        let ok = msg == "OK";
        if (ok && quiet >= 1) || quiet >= 2 {
            return None;
        }
        id.map(|i| format!("\x1b_Gi={i};{msg}\x1b\\"))
    };
    match action {
        "q" => {
            // A support probe: say yes to what we can decode.
            let res = decode_kitty(&keys, data);
            let msg = if res.is_ok() {
                "OK".to_string()
            } else {
                res.err().unwrap_or_default()
            };
            (Outcome::Nothing, reply(&msg))
        }
        "d" => match get('d').unwrap_or("a") {
            "a" | "A" => (Outcome::ClearAll, None),
            _ => (Outcome::Nothing, None),
        },
        "t" | "T" => match decode_kitty(&keys, data) {
            Ok(pic) => {
                if action == "t" {
                    if let Some(i) = id {
                        store.kitty_saved.insert(i, Arc::new(pic));
                    }
                    (Outcome::Nothing, reply("OK"))
                } else {
                    let r = reply("OK");
                    (Outcome::Place(pic), r)
                }
            }
            Err(e) => (Outcome::Nothing, reply(&e)),
        },
        "p" => {
            let Some(saved) = id.and_then(|i| store.kitty_saved.get(&i).cloned()) else {
                return (Outcome::Nothing, reply("ENOENT:no such image"));
            };
            let pic = Picture {
                rgba: saved.rgba.clone(),
                width: saved.width,
                height: saved.height,
                cols: num('c').map(|v| v as usize).or(saved.cols),
                rows: num('r').map(|v| v as usize).or(saved.rows),
            };
            (Outcome::Place(pic), reply("OK"))
        }
        _ => (Outcome::Nothing, reply("EINVAL:unsupported action")),
    }
}

/// Inflates zlib data, stopping past `MAX_PAYLOAD` so a small payload can't
/// expand into gigabytes.
fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data)
        .take(MAX_PAYLOAD as u64 + 1)
        .read_to_end(&mut out)
        .ok()?;
    (out.len() <= MAX_PAYLOAD).then_some(out)
}

fn decode_kitty(keys: &HashMap<char, String>, data: &str) -> Result<Picture, String> {
    let get = |k: char| keys.get(&k).map(String::as_str);
    let num = |k: char| get(k).and_then(|v| v.parse::<u32>().ok());
    if get('t').is_some_and(|t| t != "d") {
        return Err("ENOTSUPPORTED:only direct transmission".into());
    }
    let raw = b64(data).ok_or("EINVAL:bad base64")?;
    // `o=z`: zlib, which `kitty icat` uses for pixel data it sends over SSH.
    let bytes = match get('o') {
        None => raw,
        Some("z") => inflate(&raw).ok_or("EINVAL:bad zlib data")?,
        Some(_) => return Err("ENOTSUPPORTED:unknown compression".into()),
    };
    let format = num('f').unwrap_or(32);
    let (rgba, width, height) = match format {
        100 => decode_any(&bytes).ok_or("EBADPNG:can't decode")?,
        24 | 32 => {
            let (w, h) = (num('s').unwrap_or(0), num('v').unwrap_or(0));
            if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
                return Err("EINVAL:bad size".into());
            }
            let bpp = (format / 8) as usize;
            let need = w as usize * h as usize * bpp;
            if bytes.len() < need {
                return Err("ENODATA:short image data".into());
            }
            let rgba = if bpp == 4 {
                bytes[..need].to_vec()
            } else {
                bytes[..need]
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2], 255])
                    .collect()
            };
            (rgba, w, h)
        }
        _ => return Err("EINVAL:unknown format".into()),
    };
    Ok(Picture {
        rgba,
        width,
        height,
        cols: num('c').filter(|v| *v > 0).map(|v| v as usize),
        rows: num('r').filter(|v| *v > 0).map(|v| v as usize),
    })
}

// ---------- iTerm2 ----------

/// OSC 1337 `File=key=value;...:base64`. Only `inline=1` is shown.
pub fn iterm(rest: &str, cell: (f32, f32)) -> Outcome {
    let Some(args) = rest.strip_prefix("File=") else {
        return Outcome::Nothing;
    };
    let Some((params, data)) = args.split_once(':') else {
        return Outcome::Nothing;
    };
    let mut inline = false;
    let (mut width, mut height) = (None, None);
    for kv in params.split(';') {
        let Some((k, v)) = kv.split_once('=') else {
            continue;
        };
        match k {
            "inline" => inline = v == "1",
            "width" => width = Some(v.to_string()),
            "height" => height = Some(v.to_string()),
            _ => {}
        }
    }
    if !inline {
        return Outcome::Nothing;
    }
    let Some(bytes) = b64(data) else {
        return Outcome::Nothing;
    };
    let Some((rgba, w, h)) = decode_any(&bytes) else {
        return Outcome::Nothing;
    };
    // "N" cells, "Npx", "N%" (of a 80×24 screen, roughly), "auto".
    let cells = |v: &Option<String>, cell_px: f32, screen: f32| -> Option<usize> {
        let v = v.as_deref()?;
        if v == "auto" {
            return None;
        }
        if let Some(px) = v.strip_suffix("px") {
            return px
                .parse::<f32>()
                .ok()
                .map(|p| (p / cell_px).ceil().max(1.) as usize);
        }
        if let Some(pc) = v.strip_suffix('%') {
            return pc
                .parse::<f32>()
                .ok()
                .map(|p| (p / 100. * screen).ceil().max(1.) as usize);
        }
        v.parse::<usize>().ok().filter(|n| *n > 0)
    };
    Outcome::Place(Picture {
        rgba,
        width: w,
        height: h,
        cols: cells(&width, cell.0.max(1.), 80.),
        rows: cells(&height, cell.1.max(1.), 24.),
    })
}

// ---------- sixel ----------

/// The VT340 start palette.
const SIXEL_PALETTE: [[u8; 3]; 16] = [
    [0, 0, 0],
    [51, 51, 204],
    [204, 36, 36],
    [51, 204, 51],
    [204, 51, 204],
    [51, 204, 204],
    [204, 204, 51],
    [135, 135, 135],
    [66, 66, 66],
    [84, 84, 153],
    [153, 66, 66],
    [84, 153, 84],
    [153, 84, 153],
    [84, 153, 153],
    [153, 153, 84],
    [204, 204, 204],
];

fn hls_to_rgb(h: u32, l: u32, s: u32) -> [u8; 3] {
    // Sixel HLS: hue 0 = blue, 120 = red, 240 = green.
    let (h, l, s) = (((h + 240) % 360) as f32, l as f32 / 100., s as f32 / 100.);
    let c = (1. - (2. * l - 1.).abs()) * s;
    let x = c * (1. - ((h / 60.) % 2. - 1.).abs());
    let m = l - c / 2.;
    let (r, g, b) = match (h / 60.) as u32 {
        0 => (c, x, 0.),
        1 => (x, c, 0.),
        2 => (0., c, x),
        3 => (0., x, c),
        4 => (x, 0., c),
        _ => (c, 0., x),
    };
    [r, g, b].map(|v| ((v + m) * 255.).round().clamp(0., 255.) as u8)
}

/// A sixel DCS body: `P1;P2;P3q` then the picture.
pub fn sixel(body: &[u8]) -> Option<Picture> {
    let q = body.iter().position(|b| *b == b'q')?;
    if !body[..q].iter().all(|b| b.is_ascii_digit() || *b == b';') {
        return None;
    }
    let data = &body[q + 1..];
    let mut palette: Vec<[u8; 3]> = SIXEL_PALETTE.to_vec();
    palette.resize(256, [0, 0, 0]);
    let mut color = 0usize;
    let (mut x, mut y) = (0usize, 0usize);
    let (mut width, mut height) = (0usize, 0usize);
    // Pixels as palette-resolved RGB, grown as we go.
    let mut pixels: Vec<Option<[u8; 3]>> = Vec::new();
    let mut stride = 0usize;
    let mut i = 0;

    let read_nums = |i: &mut usize| -> Vec<u32> {
        let mut nums = vec![];
        let mut cur: Option<u32> = None;
        while *i < data.len() {
            let b = data[*i];
            if b.is_ascii_digit() {
                cur = Some(
                    cur.unwrap_or(0)
                        .saturating_mul(10)
                        .saturating_add((b - b'0') as u32),
                );
            } else if b == b';' {
                nums.push(cur.take().unwrap_or(0));
            } else {
                break;
            }
            *i += 1;
        }
        if let Some(c) = cur {
            nums.push(c);
        }
        nums
    };

    let put = |pixels: &mut Vec<Option<[u8; 3]>>,
               stride: &mut usize,
               x: usize,
               y: usize,
               bits: u8,
               rgb: [u8; 3]|
     -> bool {
        if x >= MAX_SIDE as usize || y + 6 > MAX_SIDE as usize {
            return false;
        }
        if x >= *stride {
            // Widen: re-lay rows.
            let new_stride = (x + 1).next_power_of_two().max(64).min(MAX_SIDE as usize);
            let rows = pixels.len().checked_div(*stride).unwrap_or(0);
            let mut grown = vec![None; new_stride * rows];
            for r in 0..rows {
                grown[r * new_stride..r * new_stride + *stride]
                    .copy_from_slice(&pixels[r * *stride..(r + 1) * *stride]);
            }
            *pixels = grown;
            *stride = new_stride;
        }
        let need_rows = y + 6;
        if pixels.len() < need_rows * *stride {
            pixels.resize(need_rows * *stride, None);
        }
        for bit in 0..6 {
            if bits & (1 << bit) != 0 {
                pixels[(y + bit) * *stride + x] = Some(rgb);
            }
        }
        true
    };

    while i < data.len() {
        let b = data[i];
        match b {
            b'"' => {
                i += 1;
                let n = read_nums(&mut i);
                if n.len() >= 4 {
                    width = width.max(n[2] as usize);
                    height = height.max(n[3] as usize);
                }
            }
            b'#' => {
                i += 1;
                let n = read_nums(&mut i);
                let reg = n.first().copied().unwrap_or(0) as usize % 256;
                if n.len() >= 5 {
                    let rgb = match n[1] {
                        1 => hls_to_rgb(n[2], n[3], n[4]),
                        _ => [n[2], n[3], n[4]].map(|v| ((v.min(100) * 255 + 50) / 100) as u8),
                    };
                    palette[reg] = rgb;
                }
                color = reg;
            }
            b'!' => {
                i += 1;
                let n = read_nums(&mut i);
                let count = n.first().copied().unwrap_or(1).max(1) as usize;
                if i < data.len() && (0x3f..=0x7e).contains(&data[i]) {
                    let bits = data[i] - 0x3f;
                    for _ in 0..count.min(MAX_SIDE as usize) {
                        if !put(&mut pixels, &mut stride, x, y, bits, palette[color]) {
                            break;
                        }
                        x += 1;
                    }
                    width = width.max(x);
                    i += 1;
                }
            }
            b'$' => {
                x = 0;
                i += 1;
            }
            b'-' => {
                x = 0;
                y += 6;
                i += 1;
            }
            0x3f..=0x7e => {
                put(&mut pixels, &mut stride, x, y, b - 0x3f, palette[color]);
                x += 1;
                width = width.max(x);
                i += 1;
            }
            _ => i += 1,
        }
    }
    let drawn_rows = pixels.len().checked_div(stride).unwrap_or(0);
    height = height.max(drawn_rows);
    width = width.min(MAX_SIDE as usize);
    height = height.min(MAX_SIDE as usize);
    if width == 0 || height == 0 {
        return None;
    }
    let mut rgba = vec![0u8; width * height * 4];
    for yy in 0..height.min(drawn_rows) {
        for xx in 0..width.min(stride) {
            if let Some([r, g, b]) = pixels[yy * stride + xx] {
                let o = (yy * width + xx) * 4;
                rgba[o..o + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
    }
    Some(Picture {
        rgba,
        width: width as u32,
        height: height as u32,
        cols: None,
        rows: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixel_red_square() {
        // 4 wide, 6 tall, red: "#1;2;100;0;0" then "!4~" (all six bits).
        let pic = sixel(b"0;1;0q\"1;1;4;6#1;2;100;0;0#1!4~").unwrap();
        assert_eq!((pic.width, pic.height), (4, 6));
        assert_eq!(&pic.rgba[..4], &[255, 0, 0, 255]);
        assert_eq!(&pic.rgba[pic.rgba.len() - 4..], &[255, 0, 0, 255]);
    }

    #[test]
    fn sixel_two_bands() {
        let pic = sixel(b"q#0;2;0;0;100~~-~").unwrap();
        assert_eq!((pic.width, pic.height), (2, 12));
        // Second band, second column was never drawn: transparent.
        let o = (11 * 2 + 1) * 4;
        assert_eq!(pic.rgba[o + 3], 0);
    }

    #[test]
    fn kitty_raw_rgb_and_chunks() {
        let mut store = ImageStore::default();
        // 2×1 RGB in two chunks.
        let data = base64::engine::general_purpose::STANDARD.encode([255, 0, 0, 0, 0, 255]);
        let (a, b) = data.split_at(4);
        let (o, r) = kitty(
            &mut store,
            format!("a=T,f=24,s=2,v=1,i=7,m=1;{a}").as_bytes(),
        );
        assert!(matches!(o, Outcome::Nothing) && r.is_none());
        let (o, r) = kitty(&mut store, format!("m=0;{b}").as_bytes());
        let Outcome::Place(pic) = o else {
            panic!("expected a picture")
        };
        assert_eq!(pic.rgba, vec![255, 0, 0, 255, 0, 0, 255, 255]);
        assert_eq!(r.as_deref(), Some("\x1b_Gi=7;OK\x1b\\"));
    }

    #[test]
    fn kitty_zlib() {
        use std::io::Write;
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&[0, 255, 0]).unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(z.finish().unwrap());
        let mut store = ImageStore::default();
        let (o, _) = kitty(
            &mut store,
            format!("a=T,f=24,o=z,s=1,v=1;{data}").as_bytes(),
        );
        let Outcome::Place(pic) = o else {
            panic!("expected a picture")
        };
        assert_eq!(pic.rgba, vec![0, 255, 0, 255]);
    }

    #[test]
    fn kitty_query_and_quiet() {
        let mut store = ImageStore::default();
        let (_, r) = kitty(&mut store, b"a=q,i=31,s=1,v=1,f=24,t=d;AAAA");
        assert_eq!(r.as_deref(), Some("\x1b_Gi=31;OK\x1b\\"));
        let (_, r) = kitty(&mut store, b"a=q,i=31,q=1,s=1,v=1,f=24;AAAA");
        assert!(r.is_none());
    }

    #[test]
    fn cell_sizes() {
        let pic = Picture {
            rgba: vec![],
            width: 100,
            height: 50,
            cols: None,
            rows: None,
        };
        assert_eq!(pic.cells((10., 20.)), (10, 3));
        let pic = Picture {
            cols: Some(20),
            ..pic
        };
        assert_eq!(pic.cells((10., 20.)), (20, 5));
    }

    #[test]
    fn image_uris() {
        assert_eq!(parse_image_uri("azalea-img:12:3"), Some((12, 3)));
        assert_eq!(parse_image_uri("azalea-mark:A:1"), None);
    }
}
