# Make crates/cs-geo/data/towns.bin: the GeoNames towns (CC BY 4.0, geonames.org) as ExifTool lists them, packed.
# usage: python -I scripts/make-towns.py <exiftool program> crates/cs-geo/data/towns.bin
import subprocess, sys, zlib
exe, out = sys.argv[1:]
t = subprocess.run([exe, '-api', 'geolocation', '-listgeo'], capture_output=True, check=True).stdout.replace(b'\r\n', b'\n')
assert t.count(b'\n') > 10000, t[:500]
open(out, 'wb').write(zlib.compress(t, 9))
print(len(t), 'bytes,', t.count(b'\n'), 'lines, packed', len(zlib.compress(t, 9)))
