//! Right colours: photos carry a description of what their numbers mean (an ICC profile; phones use Display P3,
//! cameras often Adobe RGB), and a measured screen has one too. Here a picture goes from the one to the other.
//! Without this, wide-gamut photos look pale. The calculating is done by the `moxcms` crate.

use image::{DynamicImage, RgbImage};
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformExecutor, TransformOptions};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};

type Way = Option<Arc<dyn TransformExecutor<u8> + Send + Sync>>;

/// The colours of a screen. The default is sRGB, what every program and the web take for granted.
#[derive(Clone, Default)]
pub struct Screen(Option<Arc<(u64, ColorProfile)>>);

impl PartialEq for Screen {
    fn eq(&self, o: &Self) -> bool {
        self.id() == o.id()
    }
}

fn number(b: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    b.hash(&mut h);
    h.finish()
}

/// An RGB profile (others, like those of printers, do not fit the pixels we have).
fn profile(b: &[u8]) -> Option<ColorProfile> {
    std::panic::catch_unwind(|| ColorProfile::new_from_slice(b).ok())
        .ok()?
        .filter(|p| p.color_space == DataColorSpace::Rgb)
}

impl Screen {
    /// From the bytes of an ICC file; one that cannot be used counts as sRGB.
    pub fn new(icc: Option<&[u8]>) -> Self {
        Self(icc.and_then(|b| Some(Arc::new((number(b), profile(b)?)))))
    }

    fn id(&self) -> u64 {
        self.0.as_ref().map_or(0, |p| p.0)
    }

    /// Something else than sRGB.
    pub fn is_special(&self) -> bool {
        self.0.is_some()
    }
}

static NOW: LazyLock<RwLock<Screen>> = LazyLock::new(Default::default);

/// The screen the window is on.
pub fn screen() -> Screen {
    NOW.read().unwrap_or_else(PoisonError::into_inner).clone()
}

pub fn set_screen(s: Screen) {
    *NOW.write().unwrap_or_else(PoisonError::into_inner) = s;
}

/// The way from one to the other, or nothing when there is no visible difference.
fn way(from: Option<&[u8]>, to: &Screen) -> Way {
    static WAYS: LazyLock<Mutex<HashMap<(u64, u64), Way>>> = LazyLock::new(Default::default);
    if from.is_none() && !to.is_special() {
        return None;
    }
    let key = (from.map_or(0, number), to.id());
    let mut ways = WAYS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(w) = ways.get(&key) {
        return w.clone();
    }
    let srgb = ColorProfile::new_srgb();
    let a = from.and_then(profile);
    let b = to.0.as_ref().map_or(&srgb, |p| &p.1);
    let w = a
        .as_ref()
        .unwrap_or(&srgb)
        .create_transform_8bit(Layout::Rgb, b, Layout::Rgb, TransformOptions::default())
        .ok()
        .filter(|t| {
            // Try it on colours from everywhere.
            let step = |n: usize| (n * 51) as u8;
            let all: Vec<u8> = (0..216).flat_map(|i| [step(i / 36), step(i / 6 % 6), step(i % 6)]).collect();
            let mut out = vec![0; all.len()];
            t.transform(&all, &mut out).is_ok() && all.iter().zip(&out).any(|(a, b)| a.abs_diff(*b) > 2)
        });
    if ways.len() > 40 {
        ways.clear();
    }
    ways.insert(key, w.clone());
    w
}

/// `img`, whose numbers mean what the ICC profile `from` says (none: sRGB), for the screen `to`.
pub fn rgb(img: RgbImage, from: Option<&[u8]>, to: &Screen) -> RgbImage {
    let Some(w) = way(from, to) else { return img };
    let mut out = RgbImage::new(img.width(), img.height());
    match w.transform(img.as_raw(), &mut out) {
        Ok(()) => out,
        Err(_) => img,
    }
}

/// Like [`rgb`]; see-through parts stay.
pub fn convert(img: DynamicImage, from: Option<&[u8]>, to: &Screen) -> DynamicImage {
    if way(from, to).is_none() {
        return img;
    }
    if !img.color().has_alpha() {
        return DynamicImage::ImageRgb8(rgb(img.to_rgb8(), from, to));
    }
    let mut out = img.to_rgba8();
    let done = rgb(img.to_rgb8(), from, to);
    for (p, q) in out.pixels_mut().zip(done.pixels()) {
        p.0[..3].copy_from_slice(&q.0);
    }
    DynamicImage::ImageRgba8(out)
}

/// The profile for pictures that only say in numbers what they are (HEIC and AVIF): Display P3 is the common one.
pub fn of_heic(icc: Option<Vec<u8>>, primaries: Option<u16>) -> Option<Vec<u8>> {
    icc.or_else(|| if primaries == Some(12) { ColorProfile::new_display_p3().encode().ok() } else { None })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(c: [u8; 3], from: Option<&[u8]>, to: &Screen) -> [u8; 3] {
        rgb(RgbImage::from_pixel(2, 1, image::Rgb(c)), from, to).get_pixel(1, 0).0
    }

    #[test]
    fn colours_go_to_the_right_place() {
        let p3 = ColorProfile::new_display_p3().encode().unwrap();
        let srgb = ColorProfile::new_srgb().encode().unwrap();
        let normal = Screen::default();
        // Grey stays grey, and sRGB is left alone.
        for g in [0, 100, 255] {
            assert!(one([g; 3], Some(&p3), &normal).iter().all(|c| c.abs_diff(g) <= 1));
        }
        assert!(way(Some(&srgb), &normal).is_none() && way(None, &Screen::new(Some(&srgb))).is_none());
        // The known values of a P3 colour in sRGB: stronger numbers for the same colour.
        let c = one([200, 100, 100], Some(&p3), &normal);
        assert!(c[0] > 205 && c[1] < 98, "{c:?}");
        // On a P3 screen a P3 photo needs no change, and an sRGB photo gets weaker numbers.
        let wide = Screen::new(Some(&p3));
        assert_eq!(one([200, 100, 100], Some(&p3), &wide), [200, 100, 100]);
        let c = one([200, 100, 100], None, &wide);
        assert!(c[0] < 195 && c[1] > 100, "{c:?}");
        // There and back.
        let back = one(one([200, 100, 100], Some(&p3), &normal), None, &wide);
        assert!(back.iter().zip([200u8, 100, 100]).all(|(a, b)| a.abs_diff(b) <= 2), "{back:?}");
    }

    #[test]
    fn nonsense_changes_nothing() {
        let p3 = ColorProfile::new_display_p3().encode().unwrap();
        for n in 0..p3.len() {
            let mut bad = p3.clone();
            bad[n] ^= 0xff;
            let _ = one([1, 2, 3], Some(&bad), &Screen::default());
            if n < 128 {
                assert_eq!(one([1, 2, 3], Some(&p3[..n]), &Screen::default()), [1, 2, 3]);
            }
        }
        assert!(!Screen::new(Some(b"nonsense")).is_special());
    }

    #[test]
    fn see_through_stays() {
        let p3 = ColorProfile::new_display_p3().encode().unwrap();
        let img = image::RgbaImage::from_pixel(3, 3, image::Rgba([200, 100, 100, 7]));
        let out = convert(DynamicImage::ImageRgba8(img), Some(&p3), &Screen::default()).to_rgba8();
        assert_eq!(out.get_pixel(1, 1).0[3], 7);
        assert_ne!(out.get_pixel(1, 1).0[0], 200);
    }
}
