# ExifTool 13.64

- **Source:** https://exiftool.org (Windows 64-bit zip via SourceForge). SHA-256 `72c29c44…804af` matches the official checksums.txt.
- **Installed:** `<workspace>\tools\exiftool\exiftool.exe` (+ `exiftool_files\` with bundled Perl).
- **License:** same as Perl (Artistic or GPL). It runs as a separate process, so it does not affect ChronoSort's license. Can be bundled.
- **How we use it (since 2026-12-25):** for the "All tags" list, and to change the information in videos, HEIC, TIFF and RAW files and in the few JPEG/PNG/WebP photos our own `cs-tags` finds too unusual (UTF-16 or two-part XMP, split EXIF, AFCP attachments). It starts only when one of these comes up. In our tests it is the independent judge of `cs-tags`.
- **Town list:** `crates/cs-geo/data/towns.bin` is the output of `exiftool -listgeo` (GeoNames data, CC BY 4.0, https://www.geonames.org), packed by `scripts/make-towns.py`.
- **Found while comparing (13.64):** `-TAG= -TAG+=x` keeps the old list entries (use `-TAG=x` for each entry); emoji in `XPKeywords` are written wrongly; the length of the first picture in an MPF list is not updated.

## Findings so far
- Correctly read every case in the synthetic corpus: EXIF, OffsetTime, scanner tags, NEF-as-TIFF, MP4/MOV `mvhd` (UTC), XMP sidecar, PNG-with-.jpg-extension (FileType=PNG), NFC/NFD names (with `-charset filename=utf8`).
- Hostile EXIF (`Damaged/evil_exif.jpg`: count 0xFFFFFFF0, self-referencing IFDs): rejected with
  `Warning: Invalid size (4294967280) for IFD0 tag 0x010f Make`. It did not hang and returned at once. Good.
- Note: without `-charset filename=utf8`, Windows non-ASCII filenames can be misread. Always pass it.
- Note: QuickTime dates are returned as UTC unless `-api QuickTimeUTC` is used. We must handle time zones ourselves (see ARCHITECTURE §4).

## Isolation plan
Runs out of process with a timeout per file and the source opened read-only. Its output is parsed as JSON (`-j`). We never use `-overwrite_original` on source files; the source is never a write target.

## Still to do
- Check the ExifTool changelog for security fixes before upgrading.
- Fuzz our JSON-parsing side with odd tag values.
