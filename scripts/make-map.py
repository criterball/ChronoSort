"""Pack Natural Earth 1:10m layers (public domain) into crates/cs-map/data/world.bin.

Usage: python -I scripts/make-map.py <folder with ne_10m_*.geojson> <output file>
Source: https://github.com/nvkelso/natural-earth-vector (geojson folder).

File (then zlib): per layer: u8 kind, varint shapes; per shape: u8 rank, varint rings; per ring: varint points,
then zigzag varint steps of (lon, lat) in 1/2000 degree.
"""
import json, sys, zlib
from multiprocessing import Pool

Q = 2000
# (file, kind, simplify by this many degrees). The order is the drawing order.
LAYERS = [
    ("land", 0, 0.0015),
    ("urban_areas", 1, 0.003),
    ("lakes", 2, 0.0015),
    ("rivers_lake_centerlines", 3, 0.002),
    ("roads", 4, 0.002),
    ("admin_1_states_provinces_lines", 5, 0.002),
    ("admin_0_boundary_lines_land", 6, 0.0015),
]


def simplify(p, tol):
    """Douglas-Peucker without recursion."""
    if len(p) < 3:
        return p
    keep = [False] * len(p)
    keep[0] = keep[-1] = True
    todo = [(0, len(p) - 1)]
    t2 = tol * tol
    while todo:
        a, b = todo.pop()
        (ax, ay), (bx, by) = p[a], p[b]
        dx, dy = bx - ax, by - ay
        n = dx * dx + dy * dy
        best, at = t2, -1
        for i in range(a + 1, b):
            x, y = p[i][0] - ax, p[i][1] - ay
            if n:
                u = min(1.0, max(0.0, (x * dx + y * dy) / n))
                x, y = x - u * dx, y - u * dy
            d = x * x + y * y
            if d > best:
                best, at = d, i
        if at >= 0:
            keep[at] = True
            todo += [(a, at), (at, b)]
    return [q for q, k in zip(p, keep) if k]


def varint(out, n):
    while n > 127:
        out.append(n & 127 | 128)
        n >>= 7
    out.append(n)


def layer(job):
    folder, name, kind, tol = job
    with open(f"{folder}/ne_10m_{name}.geojson", encoding="utf-8") as f:
        feats = json.load(f)["features"]
    shapes = []
    for ft in feats:
        g = ft["geometry"]
        if not g or not g["coordinates"]:
            continue
        props = {k.lower(): v for k, v in ft["properties"].items()}
        rank = min(12, max(0, int(props.get("scalerank") or 0)))
        c, t = g["coordinates"], g["type"]
        # Every polygon is a shape of its own (its holes belong to it), and so is every line.
        parts = {"Polygon": lambda: [c], "MultiPolygon": lambda: c, "LineString": lambda: [[c]],
                 "MultiLineString": lambda: [[x] for x in c]}[t]()
        area = "Polygon" in t
        for rings in parts:
            done = []
            for r in rings:
                q = []
                for x, y, *_ in simplify([(p[0], p[1]) for p in r], tol):
                    pt = (round(x * Q), round(y * Q))
                    if not q or q[-1] != pt:
                        q.append(pt)
                if len(q) >= (4 if area else 2):
                    done.append(q)
                elif area and not done:
                    break  # the outline itself is too small to see
            if done:
                shapes.append((rank, done))
    shapes.sort(key=lambda s: s[0])
    out = bytearray([kind])
    varint(out, len(shapes))
    n = 0
    for rank, rings in shapes:
        out.append(rank)
        varint(out, len(rings))
        for r in rings:
            varint(out, len(r))
            n += len(r)
            px = py = 0
            for x, y in r:
                for d in (x - px, y - py):
                    varint(out, d * 2 if d >= 0 else -d * 2 - 1)
                px, py = x, y
    return bytes(out), f"{name}: {len(shapes)} shapes, {n} points, {len(out)} bytes"


if __name__ == "__main__":
    folder, target = sys.argv[1:3]
    with Pool(4) as pool:
        parts = pool.map(layer, [(folder, *l) for l in LAYERS], chunksize=1)
    for _, info in parts:
        print(info)
    data = zlib.compress(b"".join(p[0] for p in parts), 9)
    with open(target, "wb") as f:
        f.write(data)
    print(target, len(data), "bytes")
