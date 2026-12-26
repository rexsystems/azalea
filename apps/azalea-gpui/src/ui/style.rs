//! Tailwind-equivalent sizing for the classes the web front end used.
//!
//! The root font size is 18px (see globals.css) and the window's rem size is
//! set to match, so `rems()` and GPUI's spacing helpers (`p_4` = 1rem) line up
//! with Tailwind's. Text sizes and radii are Azalea's own scale.

use std::sync::atomic::{AtomicU32, Ordering};

use gpui::{px, rems, FontWeight, Pixels, Rems, Styled};

const REM: f32 = 18.0;

/// How big the interface is drawn, in percent.
static SCALE: AtomicU32 = AtomicU32::new(100);

pub fn set_scale(percent: u32) {
    SCALE.store(percent, Ordering::Relaxed);
}

pub fn scale() -> f32 {
    SCALE.load(Ordering::Relaxed) as f32 / 100.
}

pub fn rem() -> f32 {
    REM * scale()
}

pub fn r(v: f32) -> Rems {
    rems(v)
}

pub fn rpx(v: f32) -> Pixels {
    px(v * rem())
}

/// Pixels that grow with the interface, for what holds text.
pub fn spx(v: f32) -> Pixels {
    px(v * scale())
}

/// Text size and line height, as Tailwind v4 pairs them.
pub trait Tw: Styled + Sized {
    /// `text-[10px]`, `text-[11px]` …: size only, line height from the body (1.5).
    fn text_px(self, size: f32) -> Self {
        self.text_size(spx(size)).line_height(spx(size * 1.5))
    }
    fn text_xs_tw(self) -> Self {
        self.text_size(rems(0.8125))
            .line_height(rems(0.8125 / 0.75))
    }
    fn text_sm_tw(self) -> Self {
        self.text_size(rems(0.9375))
            .line_height(rems(0.9375 * 1.25 / 0.875))
    }
    fn text_base_tw(self) -> Self {
        self.text_size(rems(1.0625)).line_height(rems(1.0625 * 1.5))
    }
    fn text_lg_tw(self) -> Self {
        self.text_size(rems(1.1875))
            .line_height(rems(1.1875 * 1.75 / 1.125))
    }
    fn text_xl_tw(self) -> Self {
        self.text_size(rems(1.3125))
            .line_height(rems(1.3125 * 1.75 / 1.25))
    }
    fn text_2xl_tw(self) -> Self {
        self.text_size(rems(1.5)).line_height(rems(2.0))
    }
    fn text_3xl_tw(self) -> Self {
        self.text_size(rems(1.875)).line_height(rems(2.25))
    }
    /// `leading-*` overrides take an explicit multiple of the font size.
    fn leading(self, size_rem: f32, factor: f32) -> Self {
        self.line_height(rems(size_rem * factor))
    }
    fn medium(self) -> Self {
        self.font_weight(FontWeight::MEDIUM)
    }
    fn semibold(self) -> Self {
        self.font_weight(FontWeight::SEMIBOLD)
    }
    fn mono(self) -> Self {
        self.font_family("JetBrains Mono")
    }
    fn rounded_md_tw(self) -> Self {
        self.rounded(rems(0.3125))
    }
    fn rounded_lg_tw(self) -> Self {
        self.rounded(rems(0.4375))
    }
    fn rounded_xl_tw(self) -> Self {
        self.rounded(rems(0.5625))
    }
    fn rounded_2xl_tw(self) -> Self {
        self.rounded(rems(0.6875))
    }
    fn rounded_sm_tw(self) -> Self {
        self.rounded(rems(0.25))
    }
}

impl<T: Styled> Tw for T {}
