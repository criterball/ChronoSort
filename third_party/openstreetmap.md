# OpenStreetMap streets (optional download)

- **Source:** regional extracts (`.osm.pbf`) prepared by Geofabrik, https://download.geofabrik.de. The list of regions comes from their
  `index-v1` file. Nothing is loaded before the user clicks, and each download is asked for first, with its size.
- **License:** Open Database License 1.0 (ODbL), https://www.openstreetmap.org/copyright. The credit "© OpenStreetMap contributors" is
  shown on the map whenever streets are on it, and in Settings. ChronoSort ships no OpenStreetMap data.
- **What we make of it:** a small `.streets` file in `ChronoSortData/maps` with streets, their names, water and coast. It is a derived database:
  whoever passes such a file on must do so under the ODbL. The download itself is removed afterwards.
- **Code:** our own reader (`crates/cs-map/src/pbf.rs`, `streets.rs`), written from the public description of the format; no code was copied.
- **Privacy:** the server sees the internet address of the PC and the region. No other data is sent. Only `download.geofabrik.de` is allowed.
- **Checked:** damaged files give an error (test `damaged_maps_give_an_error`); downloads over 1.2 GB are refused.
