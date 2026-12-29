//! From a map position to place names, offline: which town of the built-in list a photo was most likely taken in.
//!
//! The list only has a point and the number of people per town, no borders. So a big town reaches further than a small
//! one, a position far from every town gets only its area or country, and only when the towns around agree on it.

use crate::Place;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Beyond its own built-up area, a town still gives its name to photos this near (km).
const AROUND: f64 = 12.0;
/// Area and country names come from towns within this distance (km).
const FAR: f64 = 100.0;
const KM_PER_DEG: f64 = 111.2;

/// Distance in km (great circle).
pub fn km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (a, b, d) = (lat1.to_radians(), lat2.to_radians(), (lon2 - lon1).to_radians());
    let h = ((b - a) / 2.0).sin().powi(2) + a.cos() * b.cos() * (d / 2.0).sin().powi(2);
    2.0 * 6371.0 * h.sqrt().min(1.0).asin()
}

/// About how far a town with this many people reaches (km), at 3000 people per square km.
fn reach(population: u64) -> f64 {
    (population as f64 / 3000.0 / std::f64::consts::PI).sqrt()
}

/// What the position tells. Empty names are not known.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub struct Names {
    pub city: String,
    pub region: String,
    pub country: String,
    pub code: String,
}

impl Names {
    pub fn label(&self) -> String {
        let mut v: Vec<&str> = Vec::new();
        for s in [&self.city, &self.region, &self.country] {
            if !s.is_empty() && !v.contains(&s.as_str()) {
                v.push(s);
            }
        }
        v.join(", ")
    }
}

/// Towns by square degree.
#[derive(Default)]
pub struct Grid(HashMap<(i16, i16), Vec<u32>>);

fn cell(lat: f64, lon: f64) -> (i16, i16) {
    (lat.floor() as i16, lon.floor() as i16)
}

impl Grid {
    pub fn new(all: &[Place]) -> Self {
        let mut g: HashMap<(i16, i16), Vec<u32>> = HashMap::new();
        for (i, p) in all.iter().enumerate() {
            g.entry(cell(p.lat, p.lon)).or_default().push(i as u32);
        }
        Grid(g)
    }

    /// Towns with a point in this box (degrees; the box does not cross the date line).
    pub fn in_box(&self, lat: (f64, f64), lon: (f64, f64)) -> impl Iterator<Item = u32> + '_ {
        let (a, b) = (cell(lat.0, lon.0), cell(lat.1, lon.1));
        (a.0..=b.0).flat_map(move |y| (a.1..=b.1).filter_map(move |x| self.0.get(&(y, x)))).flatten().copied()
    }

    fn within(&self, all: &[Place], lat: f64, lon: f64, far: f64) -> Vec<(f64, u32)> {
        let dy = far / KM_PER_DEG;
        let dx = (dy / lat.to_radians().cos().max(0.02)).min(180.0);
        let mut out = Vec::new();
        // Around the date line the towns on the other side count too.
        for turn in [-360.0, 0.0, 360.0] {
            let (a, b) = (lon + turn - dx, lon + turn + dx);
            if b < -180.0 || a > 180.0 {
                continue;
            }
            for i in self.in_box((lat - dy, lat + dy), (a.max(-180.0), b.min(180.0))) {
                let p = &all[i as usize];
                let d = km(lat, lon, p.lat, p.lon);
                if d <= far {
                    out.push((d, i));
                }
            }
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        out.dedup();
        out
    }

    pub fn names(&self, all: &[Place], lat: f64, lon: f64) -> Option<Names> {
        // 0, 0 is what broken cameras write, and nobody lives there.
        if !(lat.abs() <= 90.0 && lon.abs() <= 180.0) || (lat == 0.0 && lon == 0.0) {
            return None;
        }
        let near = self.within(all, lat, lon, FAR);
        let town = near
            .iter()
            .map(|&(d, i)| (d, &all[i as usize]))
            .filter(|(d, p)| *d <= reach(p.population) + AROUND)
            .min_by(|a, b| {
                let far = |x: &(f64, &Place)| x.0 / (reach(x.1.population) + 2.0);
                far(a).total_cmp(&far(b))
            });
        if let Some((_, p)) = town {
            return Some(Names {
                city: p.city.clone(),
                region: p.region.clone(),
                country: p.country.clone(),
                code: p.country_code.clone(),
            });
        }
        // Out in the country (or at sea): only what the nearest towns agree on.
        let few: Vec<&Place> = near.iter().take(4).map(|x| &all[x.1 as usize]).collect();
        let p = few.first()?;
        if few.iter().any(|q| q.country_code != p.country_code) {
            return None;
        }
        let region = if few.iter().all(|q| q.region == p.region) { p.region.clone() } else { String::new() };
        Some(Names { city: String::new(), region, country: p.country.clone(), code: p.country_code.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(city: &str, region: &str, code: &str, population: u64, lat: f64, lon: f64) -> Place {
        Place {
            city: city.into(),
            region: region.into(),
            country_code: code.into(),
            country: format!("Land {code}"),
            time_zone: String::new(),
            population,
            lat,
            lon,
        }
    }

    #[test]
    fn towns_areas_and_nothing() {
        let all = vec![
            p("Paris", "IDF", "FR", 2_100_000, 48.8534, 2.3488),
            p("Levallois-Perret", "IDF", "FR", 64_000, 48.8939, 2.2879),
            p("Village", "Centre", "FR", 2_000, 48.40, 2.0),
            p("Nadi", "West", "FJ", 42_000, -17.8, 179.95),
            p("Left", "A", "XA", 5_000, 10.0, 10.0),
            p("Right", "B", "XB", 5_000, 10.0, 11.0),
        ];
        let g = Grid::new(&all);
        let city = |lat, lon| g.names(&all, lat, lon).map(|n| n.city);
        assert_eq!(city(48.8867, 2.3431).as_deref(), Some("Paris"), "Montmartre, though Levallois is about as near");
        assert_eq!(city(48.895, 2.285).as_deref(), Some("Levallois-Perret"), "a small town beside a big one");
        assert_eq!(city(48.41, 2.02).as_deref(), Some("Village"));
        let far = g.names(&all, 48.2, 1.75).unwrap();
        assert_eq!(
            (far.city.as_str(), far.region.as_str(), far.code.as_str()),
            ("", "", "FR"),
            "towns do not agree on the area"
        );
        assert_eq!(city(-17.8, -179.99).as_deref(), Some("Nadi"), "over the date line");
        assert_eq!(g.names(&all, 10.0, 10.5), None, "between two countries: no guess");
        assert_eq!(g.names(&all, 0.0, 0.0), None);
        assert_eq!(g.names(&all, 40.0, -40.0), None, "at sea");
        assert_eq!(g.names(&all, f64::NAN, 1.0), None);
        assert!((km(48.8534, 2.3488, 51.5074, -0.1278) - 343.0).abs() < 3.0, "Paris to London");
    }
}
