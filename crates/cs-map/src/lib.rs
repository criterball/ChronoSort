//! The offline map: Natural Earth 1:10m data (public domain, built in) drawn into a picture for any part of the world.
//! Land, towns' built-up areas, lakes, rivers, main roads, states and countries; the closer, the more of them.
//! Made by `scripts/make-map.py`. Streets come from separate files for the regions the user has added ([`streets`]).

mod pbf;
pub mod streets;

pub use pbf::Error;
use std::io::Read;
use std::sync::OnceLock;
use tiny_skia::{Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

/// Steps per degree in the data.
const Q: f64 = 2000.0;
/// The map ends here: Web Mercator grows without end towards the poles.
pub const MAX_LAT: f64 = 84.0;
/// The nearest and the farthest view, in degrees of longitude per pixel.
pub const NEAREST: f64 = 0.0005;
/// The same where there are streets.
pub const NEAREST_STREETS: f64 = 0.000_005;
pub const FARTHEST: f64 = 0.45;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Land,
    Urban,
    Lake,
    River,
    Road,
    State,
    Country,
}

struct Shape {
    rank: u8,
    /// x0, y0, x1, y1 on the map plane.
    bounds: [f32; 4],
    /// Points on the map plane ([`project`]).
    rings: Vec<Vec<(f32, f32)>>,
}

pub struct World {
    layers: Vec<(Kind, Vec<Shape>)>,
}

/// Longitude and latitude to the map plane: x and y in degrees, y downwards (Web Mercator).
pub fn project(lon: f64, lat: f64) -> (f64, f64) {
    let l = lat.clamp(-MAX_LAT, MAX_LAT).to_radians();
    (lon, -(std::f64::consts::FRAC_PI_4 + l / 2.0).tan().ln().to_degrees())
}

/// Back from the map plane to (longitude, latitude).
pub fn unproject(x: f64, y: f64) -> (f64, f64) {
    (x, (2.0 * (-y).to_radians().exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees())
}

/// The part of the map to show: its middle on the map plane, and degrees per pixel.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
}

impl View {
    pub fn at(lon: f64, lat: f64, scale: f64) -> Self {
        let (x, y) = project(lon, lat);
        Self { x, y, scale }
    }

    /// A view with all these (lon, lat) in it, for a picture of `w` × `h` pixels.
    pub fn around(points: &[(f64, f64)], w: f64, h: f64) -> Option<Self> {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for &(lon, lat) in points {
            let (x, y) = project(lon, lat);
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
        (!points.is_empty()).then(|| {
            let scale = ((b[2] - b[0]) / w).max((b[3] - b[1]) / h) * 1.25;
            // Never closer than about 100 km across: a single photo needs its surroundings.
            Self { x: (b[0] + b[2]) / 2.0, y: (b[1] + b[3]) / 2.0, scale: scale.max(1.0 / w) }.kept(w, h)
        })
    }

    /// The same view, moved and zoomed as little as needed to stay on the map.
    pub fn kept(self, w: f64, h: f64) -> Self {
        let top = -project(0.0, MAX_LAT).1;
        let nearest = if self.scale < NEAREST && streets::at(&self) { NEAREST_STREETS } else { NEAREST };
        let scale = self.scale.clamp(nearest, FARTHEST.min(360.0 / w).min(2.0 * top / h));
        let (mx, my) = ((180.0 - w * scale / 2.0).max(0.0), (top - h * scale / 2.0).max(0.0));
        Self { x: self.x.clamp(-mx, mx), y: self.y.clamp(-my, my), scale }
    }

    /// Where a (lon, lat) is in a picture of `w` × `h` pixels.
    pub fn pixel(&self, lon: f64, lat: f64, w: f64, h: f64) -> (f64, f64) {
        let (x, y) = project(lon, lat);
        ((x - self.x) / self.scale + w / 2.0, (y - self.y) / self.scale + h / 2.0)
    }

    /// The (lon, lat) at a pixel.
    pub fn place(&self, px: f64, py: f64, w: f64, h: f64) -> (f64, f64) {
        unproject(self.x + (px - w / 2.0) * self.scale, self.y + (py - h / 2.0) * self.scale)
    }

    /// Zoom by `f` (above 1 = closer) and keep what is at this pixel where it is.
    pub fn zoomed(self, f: f64, px: f64, py: f64, w: f64, h: f64) -> Self {
        let scale = Self { scale: self.scale / f, ..self }.kept(w, h).scale;
        let d = self.scale - scale;
        Self { x: self.x + (px - w / 2.0) * d, y: self.y + (py - h / 2.0) * d, scale }.kept(w, h)
    }

    /// Like the zoom levels of web maps: 0 = the whole world in 256 pixels.
    pub fn level(&self) -> f64 {
        (360.0 / 256.0 / self.scale).log2()
    }
}

struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (a, b) = self.0.split_first()?;
        self.0 = b;
        Some(*a)
    }
    fn num(&mut self) -> Option<u64> {
        let (mut n, mut shift) = (0u64, 0);
        loop {
            let b = self.byte()?;
            n |= u64::from(b & 127) << shift;
            if b < 128 {
                return Some(n);
            }
            shift += 7;
            if shift > 56 {
                return None;
            }
        }
    }
    fn step(&mut self) -> Option<i64> {
        let n = self.num()?;
        Some((n >> 1) as i64 ^ -((n & 1) as i64))
    }
}

fn read(data: &[u8]) -> Option<World> {
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(data).read_to_end(&mut raw).ok()?;
    let mut b = Bytes(&raw);
    let mut layers = Vec::new();
    while !b.0.is_empty() {
        use Kind::*;
        let kind = *[Land, Urban, Lake, River, Road, State, Country].get(b.byte()? as usize)?;
        let mut shapes = Vec::new();
        for _ in 0..b.num()? {
            let rank = b.byte()?;
            let mut bounds = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
            let mut rings = Vec::new();
            for _ in 0..b.num()? {
                let mut ring = Vec::new();
                let (mut lon, mut lat) = (0, 0);
                for _ in 0..b.num()? {
                    lon += b.step()?;
                    lat += b.step()?;
                    let (x, y) = project(lon as f64 / Q, lat as f64 / Q);
                    let (x, y) = (x as f32, y as f32);
                    bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x), bounds[3].max(y)];
                    ring.push((x, y));
                }
                rings.push(ring);
            }
            shapes.push(Shape { rank, bounds, rings });
        }
        layers.push((kind, shapes));
    }
    Some(World { layers })
}

/// The built-in map, unpacked on first use (a fraction of a second: ask for it on a worker thread).
pub fn world() -> &'static World {
    static W: OnceLock<World> = OnceLock::new();
    W.get_or_init(|| read(include_bytes!("../data/world.bin")).unwrap_or(World { layers: Vec::new() }))
}

/// From which zoom level on shapes of this kind and rank are drawn.
fn from_level(kind: Kind, rank: u8) -> f64 {
    let r = f64::from(rank);
    match kind {
        Kind::Land | Kind::Country => 0.0,
        Kind::Lake => r - 1.0,
        Kind::River => r.max(2.0) - 0.5,
        Kind::State => (r - 1.0).clamp(3.5, 6.0),
        Kind::Road => (r + 1.0).clamp(5.0, 8.5),
        Kind::Urban => r.clamp(5.0, 8.0),
    }
}

pub const SEA: [u8; 3] = [0x22, 0x33, 0x49];
const LAND: [u8; 3] = [0x4d, 0x59, 0x60];
const URBAN: [u8; 3] = [0x6c, 0x70, 0x73];

impl World {
    /// The map as RGBA pixels (no transparency), `w` × `h`. `points` = pixels per point of the screen (line widths).
    pub fn render(&self, v: &View, w: u32, h: u32, points: f32) -> Option<Vec<u8>> {
        let mut pic = Pixmap::new(w, h)?;
        pic.fill(Color::from_rgba8(SEA[0], SEA[1], SEA[2], 255));
        let level = v.level() + 0.5;
        let (hw, hh) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
        let seen = [v.x - hw * v.scale, v.y - hh * v.scale, v.x + hw * v.scale, v.y + hh * v.scale];
        let fine = streets::fine(v);
        for (kind, shapes) in &self.layers {
            if fine && matches!(kind, Kind::Lake | Kind::River | Kind::Road | Kind::State) {
                continue;
            }
            let (rgb, width) = match kind {
                Kind::Land => (LAND, 0.0),
                Kind::Urban => (URBAN, 0.0),
                Kind::Lake => (SEA, 0.0),
                Kind::River => ([0x34, 0x4d, 0x6d], 1.0),
                Kind::Road => ([0x8f, 0x84, 0x6c], 0.9),
                Kind::State => ([0x72, 0x80, 0x8a], 0.8),
                Kind::Country => ([0xc3, 0xcc, 0xd4], 1.3),
            };
            let area = width == 0.0;
            let mut path = PathBuilder::new();
            for s in shapes {
                let b = s.bounds.map(f64::from);
                let off = b[2] < seen[0] || b[0] > seen[2] || b[3] < seen[1] || b[1] > seen[3];
                // Areas and islands smaller than a pixel or so are left out.
                let tiny = area && (b[2] - b[0]).max(b[3] - b[1]) < v.scale * 0.7;
                if off || tiny || from_level(*kind, s.rank) > level {
                    continue;
                }
                for r in &s.rings {
                    add(&mut path, r, v, hw, hh, area);
                }
            }
            let Some(path) = path.finish() else { continue };
            let mut paint = Paint::default();
            paint.set_color_rgba8(rgb[0], rgb[1], rgb[2], 255);
            if area {
                pic.fill_path(&path, &paint, FillRule::EvenOdd, Transform::identity(), None);
            } else {
                let grow = if level > 8.0 { 1.4 } else { 1.0 };
                let stroke = Stroke {
                    width: width * grow * points,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                };
                pic.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        if fine {
            streets::coast(&mut pic, v, LAND, URBAN);
        }
        streets::draw(&mut pic, v, points);
        Some(pic.take())
    }
}

/// Add a line or an outline in pixels, without points that are closer together than half a pixel.
fn add(path: &mut PathBuilder, r: &[(f32, f32)], v: &View, hw: f64, hh: f64, close: bool) {
    let mut last = (f32::MAX, f32::MAX);
    for (i, &(x, y)) in r.iter().enumerate() {
        let p = (((f64::from(x) - v.x) / v.scale + hw) as f32, ((f64::from(y) - v.y) / v.scale + hh) as f32);
        if i == 0 {
            path.move_to(p.0, p.1);
        } else if (p.0 - last.0).abs().max((p.1 - last.1).abs()) >= 0.5 || i + 1 == r.len() {
            path.line_to(p.0, p.1);
        } else {
            continue;
        }
        last = p;
    }
    if close {
        path.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colour(v: &View, lon: f64, lat: f64) -> [u8; 3] {
        let (w, h) = (400u32, 300u32);
        let px = world().render(v, w, h, 1.0).unwrap();
        let (x, y) = v.pixel(lon, lat, f64::from(w), f64::from(h));
        let i = (y as usize * w as usize + x as usize) * 4;
        [px[i], px[i + 1], px[i + 2]]
    }

    #[test]
    fn there_and_back() {
        for (lon, lat) in [(0.0, 0.0), (138.6, -34.93), (-73.9, 40.7), (179.0, 83.0)] {
            let (x, y) = project(lon, lat);
            let (a, b) = unproject(x, y);
            assert!((a - lon).abs() < 1e-9 && (b - lat).abs() < 1e-9);
        }
        let v = View::at(138.6, -34.9, 0.01);
        let (x, y) = v.pixel(138.7, -34.8, 400.0, 300.0);
        assert!(x > 200.0 && y < 150.0, "east is right, north is up");
        let (lon, lat) = v.place(x, y, 400.0, 300.0);
        assert!((lon - 138.7).abs() < 1e-9 && (lat + 34.8).abs() < 1e-9);
        // Zooming keeps the place under the pointer.
        let z = v.zoomed(2.0, x, y, 400.0, 300.0);
        let (x2, y2) = z.pixel(138.7, -34.8, 400.0, 300.0);
        assert!((x - x2).abs() < 1e-6 && (y - y2).abs() < 1e-6 && z.scale < v.scale);
    }

    #[test]
    fn views_stay_on_the_map() {
        let v = View { x: 500.0, y: -900.0, scale: 9.0 }.kept(400.0, 300.0);
        assert!(v.scale <= FARTHEST && v.x.abs() <= 180.0 && v.y.abs() <= 180.0);
        let one = View::around(&[(138.6, -34.9)], 400.0, 300.0).unwrap();
        assert!(one.scale >= 1.0 / 400.0 - 1e-12, "a single photo is shown with its surroundings");
        let two = View::around(&[(138.6, -34.9), (151.2, -33.9)], 400.0, 300.0).unwrap();
        for (lon, lat) in [(138.6, -34.9), (151.2, -33.9)] {
            let (x, y) = two.pixel(lon, lat, 400.0, 300.0);
            assert!((0.0..400.0).contains(&x) && (0.0..300.0).contains(&y));
        }
        assert!(View::around(&[], 400.0, 300.0).is_none());
    }

    #[test]
    fn land_sea_and_lakes_near_and_far() {
        assert_eq!(world().layers.len(), 7);
        let far = View::at(20.0, 10.0, 0.4);
        assert_eq!(colour(&far, -30.0, 0.0), SEA, "the Atlantic");
        assert_ne!(colour(&far, 23.0, 25.0), SEA, "the Sahara");
        let near = View::at(138.3, -34.9, 0.01);
        assert_ne!(colour(&near, 138.75, -34.6), SEA, "north of Adelaide");
        assert_eq!(colour(&near, 138.2, -34.9), SEA, "Gulf St Vincent");
        let lake = View::at(-87.0, 43.5, 0.02);
        assert_eq!(colour(&lake, -87.0, 43.5), SEA, "Lake Michigan");
    }

    #[test]
    fn damaged_data_is_no_crash() {
        let good = include_bytes!("../data/world.bin");
        assert!(read(&good[..good.len() / 2]).is_none());
        assert!(read(b"nonsense").is_none());
    }
}
