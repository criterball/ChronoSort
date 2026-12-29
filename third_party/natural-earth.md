# Natural Earth 1:110m land (v5.1.2)

- **Source:** https://github.com/nvkelso/natural-earth-vector, tag v5.1.2, `geojson/ne_110m_land.geojson` (138 160 bytes, SHA-256 `9e0729ee253ca7d7a5c4ae9395fb1902264c5377c52e224d13dd85010e2835d9`). Fetched 2026-11-24.
- **License:** public domain (https://www.naturalearthdata.com/about/terms-of-use/). No attribution required; credited here anyway.
- **Was used as** (until 2026-12-25, the older desktop app): one SVG path (equirectangular, 0.1° rounding, 55 KB) for the place preview. Data only, no code; nothing is loaded at run time, the app stays offline.
- **Regenerate:** convert the GeoJSON with a small script (x = lon + 180, y = 90 − lat, rings of fewer than 3 points dropped). The script is not kept; the conversion is 25 lines and described here.

## 1:10m data for the detailed map (2026-12-25)
- **Source:** https://github.com/nvkelso/natural-earth-vector, `geojson/ne_10m_*.geojson` (master, downloaded 2026-12-25):
  land, urban_areas, lakes, rivers_lake_centerlines, roads, admin_1_states_provinces_lines, admin_0_boundary_lines_land.
- **License:** public domain, as above.
- **How we use it:** `scripts/make-map.py` simplifies the lines (0.0015 to 0.003 degrees), and packs them into
  `crates/cs-map/data/world.bin` (about 4.4 MB, built into the program). No code from Natural Earth is used.
- **Checked:** the reader returns nothing (no crash) for damaged data; known land, sea and lake points have the right colour.
- **Limits:** made for a scale of 1:10 million, so coasts and roads are off by up to about a kilometre. No streets.
