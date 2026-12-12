//! A small offline map with a mark for a place, like the Tauri app's `WorldMap.svelte`: the Natural Earth
//! outline (built in, public domain) is filled once into a picture (even-odd scanlines, 4 pixels per degree),
//! and a part around the place is shown. A town gets a pin at its position; an area or a country a dashed ring
//! around its rough middle — only a picture: nothing about the ring is written into photos.

use crate::colors;
use egui::{Color32, Pos2, Rect, Sense, Stroke, pos2, vec2};
use std::sync::OnceLock;

const PX_PER_DEG: usize = 4;

#[derive(Clone, Copy, PartialEq)]
pub enum Mark {
    Town,
    Area,
    Country,
}

/// The land outline: rings of (x = lon + 180, y = 90 − lat) points.
fn rings() -> &'static Vec<Vec<(f32, f32)>> {
    static R: OnceLock<Vec<Vec<(f32, f32)>>> = OnceLock::new();
    R.get_or_init(|| {
        let text = include_str!("../assets/worldmap.txt");
        let path = text.lines().nth(1).unwrap_or("");
        let mut out: Vec<Vec<(f32, f32)>> = Vec::new();
        let mut cur: Vec<(f32, f32)> = Vec::new();
        let mut nums: Vec<f32> = Vec::new();
        let flush = |nums: &mut Vec<f32>, cur: &mut Vec<(f32, f32)>| {
            for p in nums.as_chunks::<2>().0 {
                cur.push((p[0], p[1]));
            }
            nums.clear();
        };
        let mut tok = String::new();
        for c in path.chars().chain(std::iter::once(' ')) {
            match c {
                'M' | 'Z' | ' ' => {
                    if let Ok(v) = tok.parse::<f32>() {
                        nums.push(v);
                    }
                    tok.clear();
                    if c == 'M' || c == 'Z' {
                        flush(&mut nums, &mut cur);
                        if cur.len() > 2 {
                            out.push(std::mem::take(&mut cur));
                        }
                        cur.clear();
                    }
                }
                _ => tok.push(c),
            }
        }
        flush(&mut nums, &mut cur);
        if cur.len() > 2 {
            out.push(cur);
        }
        out
    })
}

/// The filled map picture (land / sea), made on first use.
fn picture() -> &'static egui::ColorImage {
    static P: OnceLock<egui::ColorImage> = OnceLock::new();
    P.get_or_init(|| {
        let (w, h) = (360 * PX_PER_DEG, 180 * PX_PER_DEG);
        let sea = Color32::from_rgb(0x2c, 0x3d, 0x55);
        let land = Color32::from_rgb(0x6e, 0x76, 0x80);
        let mut px = vec![sea; w * h];
        let s = PX_PER_DEG as f32;
        let edges: Vec<((f32, f32), (f32, f32))> = rings()
            .iter()
            .flat_map(|r| r.iter().zip(r.iter().cycle().skip(1)).map(|(a, b)| ((a.0 * s, a.1 * s), (b.0 * s, b.1 * s))))
            .collect();
        let mut xs: Vec<f32> = Vec::new();
        for y in 0..h {
            let yc = y as f32 + 0.5;
            xs.clear();
            for &((x0, y0), (x1, y1)) in &edges {
                if (y0 <= yc) != (y1 <= yc) {
                    xs.push(x0 + (yc - y0) / (y1 - y0) * (x1 - x0));
                }
            }
            xs.sort_by(|a, b| a.total_cmp(b));
            for pair in xs.as_chunks::<2>().0 {
                let a = (pair[0].round().max(0.0) as usize).min(w);
                let b = (pair[1].round().max(0.0) as usize).min(w);
                px[y * w + a..y * w + b].fill(land);
            }
        }
        egui::ColorImage::new([w, h], px)
    })
}

/// Draw the map (about 360 × 180 points) centred on the place. `caption` goes under it.
pub fn show(ui: &mut egui::Ui, lat: f64, lon: f64, mark: Mark, caption: &str) {
    let tex_id = egui::Id::unique("worldmap-texture");
    let tex: egui::TextureHandle = match ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(tex_id)) {
        Some(t) => t,
        None => {
            let t = ui.ctx().load_texture("worldmap", picture().clone(), egui::TextureOptions::LINEAR);
            ui.ctx().data_mut(|d| d.insert_temp(tex_id, t.clone()));
            t
        }
    };
    // The shown window in degrees (height is half of the width).
    let span = match mark {
        Mark::Town => 36.0,
        Mark::Area => 60.0,
        Mark::Country => 110.0,
    };
    let (w, h) = (span, span / 2.0);
    let x = (lon as f32 + 180.0 - w / 2.0).clamp(0.0, 360.0 - w);
    let y = (90.0 - lat as f32 - h / 2.0).clamp(0.0, 180.0 - h);
    let (rect, _) = ui.allocate_exact_size(vec2(360.0, 180.0), Sense::hover());
    let uv = Rect::from_min_max(pos2(x / 360.0, y / 180.0), pos2((x + w) / 360.0, (y + h) / 180.0));
    let p = ui.painter_at(rect);
    p.image(tex.id(), rect, uv, Color32::WHITE);
    p.rect_stroke(rect, 6.0, Stroke::new(1.0, colors::CELL_HOVER), egui::StrokeKind::Inside);
    let to_screen = |lon: f32, lat: f32| -> Pos2 {
        let (gx, gy) = (lon + 180.0, 90.0 - lat);
        rect.min + vec2((gx - x) / w * rect.width(), (gy - y) / h * rect.height())
    };
    let at = to_screen(lon as f32, lat as f32);
    let u = rect.width() / 100.0;
    match mark {
        Mark::Town => {
            p.circle_filled(at, u * 4.0, colors::RED.gamma_multiply(0.25));
            p.circle(at, u * 1.6, colors::RED, Stroke::new(1.5, colors::PANEL));
        }
        Mark::Area | Mark::Country => {
            let r = u * if mark == Mark::Country { 10.0 } else { 8.0 };
            p.circle_filled(at, r, colors::RED.gamma_multiply(0.18));
            // Dashed ring.
            let n = 28;
            for k in (0..n).step_by(2) {
                let a0 = k as f32 / n as f32 * std::f32::consts::TAU;
                let a1 = (k + 1) as f32 / n as f32 * std::f32::consts::TAU;
                p.line_segment(
                    [at + vec2(a0.cos(), a0.sin()) * r, at + vec2(a1.cos(), a1.sin()) * r],
                    Stroke::new(u * 0.8, colors::RED),
                );
            }
            p.circle_filled(at, u * 0.9, colors::RED);
        }
    }
    let note = if mark == Mark::Town {
        caption.to_string()
    } else {
        format!("{caption} · rough middle shown; no map position is written")
    };
    ui.label(egui::RichText::new(note).color(colors::MUTED).small());
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_outline_fills_land_and_sea() {
        assert!(super::rings().len() > 100);
        let pic = super::picture();
        let at = |lon: f32, lat: f32| {
            let s = super::PX_PER_DEG as f32;
            pic.pixels[((90.0 - lat) * s) as usize * pic.size[0] + ((lon + 180.0) * s) as usize]
        };
        let sea = at(-30.0, 0.0); // middle of the Atlantic
        let land = at(20.0, 10.0); // Chad
        assert_ne!(sea, land);
        assert_eq!(at(135.0, -25.0), land, "central Australia is land");
        assert_eq!(at(-150.0, 20.0), sea, "the Pacific is sea");
    }
}
