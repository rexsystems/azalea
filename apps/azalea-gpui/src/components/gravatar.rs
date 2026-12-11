//! lib/gravatar.ts and the image half of `<UserAvatar>`: Gravatar pictures,
//! fetched only once the user turns them on in Settings.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{App, Image, ImageFormat};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

/// emailSha256: SHA-256 of the trimmed, lowercased email.
pub fn email_sha256(email: &str) -> String {
    let digest = Sha256::digest(email.trim().to_lowercase().as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// gravatarUrl with the default `identicon` fallback.
pub fn gravatar_url(email: &str, size: f32) -> String {
    let s = size.round().clamp(1., 2048.) as u32;
    format!(
        "https://www.gravatar.com/avatar/{}?s={s}&d=identicon&r=g",
        email_sha256(email)
    )
}

enum Entry {
    Loading,
    Ready(Arc<Image>),
    Failed,
}

static CACHE: Mutex<Option<HashMap<String, Entry>>> = Mutex::new(None);

fn format_of(bytes: &[u8]) -> Option<ImageFormat> {
    Some(match image::guess_format(bytes).ok()? {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::Gif => ImageFormat::Gif,
        image::ImageFormat::WebP => ImageFormat::Webp,
        image::ImageFormat::Bmp => ImageFormat::Bmp,
        _ => return None,
    })
}

/// The picture for `email` at `size` px (fetched at twice that, as the web
/// did). `None` while it loads or after it failed; the avatar shows initials
/// then. Starts the fetch the first time and redraws when it lands.
pub fn image(email: &str, size: f32, cx: &App) -> Option<Arc<Image>> {
    let url = gravatar_url(email, size * 2.);
    let mut cache = CACHE.lock();
    let cache = cache.get_or_insert_with(HashMap::new);
    match cache.get(&url) {
        Some(Entry::Ready(image)) => return Some(image.clone()),
        Some(_) => return None,
        None => {}
    }
    cache.insert(url.clone(), Entry::Loading);
    cx.spawn(async move |cx| {
        let fetch = url.clone();
        let bytes = crate::bridge::run(async move {
            let res = reqwest::get(&fetch).await.ok()?;
            if !res.status().is_success() {
                return None;
            }
            res.bytes().await.ok().map(|b| b.to_vec())
        })
        .await;
        let entry = bytes
            .and_then(|bytes| format_of(&bytes).map(|format| Image::from_bytes(format, bytes)))
            .map(|image| Entry::Ready(Arc::new(image)))
            .unwrap_or(Entry::Failed);
        if let Some(cache) = CACHE.lock().as_mut() {
            cache.insert(url, entry);
        }
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_matches_the_web() {
        assert_eq!(
            gravatar_url("  Someone@Example.com ", 56.),
            format!(
                "https://www.gravatar.com/avatar/{}?s=56&d=identicon&r=g",
                email_sha256("someone@example.com")
            )
        );
        assert_eq!(email_sha256("a").len(), 64);
        assert!(gravatar_url("a", 9000.).contains("s=2048"));
    }
}
