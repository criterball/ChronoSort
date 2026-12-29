//! Changing the information in a photo or video. JPEG, PNG, WebP, HEIC, TIFF, most RAW files, MP4 and MOV are done
//! here, in this program (cs-tags). For the other file types, and for files that are too unusual, ExifTool is started, once and only when it is needed.

use crate::exiftool::ExifTool;
use std::io::{Error, Read, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Changed,
    /// It was like this already; the file was not touched.
    Same,
    Failed(String),
}

pub struct Writer {
    exe: Option<PathBuf>,
    tool: Option<ExifTool>,
}

impl Writer {
    /// `exe`: where ExifTool is, if it is there.
    pub fn new(exe: Option<PathBuf>) -> Self {
        Self { exe, tool: None }
    }

    /// The running ExifTool.
    pub fn tool(&mut self) -> Result<&mut ExifTool> {
        if self.tool.is_none() {
            let exe =
                self.exe.as_deref().ok_or_else(|| Error::other("ExifTool is missing from ChronoSort's folder."))?;
            self.tool = Some(ExifTool::start(exe)?);
        }
        self.tool.as_mut().ok_or_else(|| Error::other("ExifTool did not start"))
    }

    /// Was ExifTool needed so far?
    pub fn used_tool(&self) -> bool {
        self.tool.is_some()
    }

    /// Change one file as described by `args` (without the file). The caller keeps a copy.
    pub fn write(&mut self, file: &Path, args: &[String]) -> Result<Outcome> {
        let why = match own(file, args)? {
            Ok(o) => return Ok(o),
            Err(why) => why,
        };
        if let (None, Some(why)) = (&self.exe, why) {
            return Ok(Outcome::Failed(why));
        }
        let all: Vec<String> = args.iter().cloned().chain([file.to_string_lossy().into_owned()]).collect();
        let out = self.tool()?.run(&all)?;
        let says = |t: &str| out.iter().find(|l| l.contains(t));
        Ok(if says("1 image files updated").is_some() {
            Outcome::Changed
        } else if says("1 image files unchanged").is_some() && says("Error").is_none() {
            Outcome::Same
        } else {
            let why = says("Error").or_else(|| says("Warning")).cloned();
            Outcome::Failed(why.unwrap_or_else(|| "nothing was written".into()))
        })
    }
}

/// Our own way. The inner error: this file is one for ExifTool (and why, if it is of a kind we know).
fn own(file: &Path, args: &[String]) -> Result<std::result::Result<Outcome, Option<String>>> {
    let Some(edit) = cs_tags::Edit::from_args(args) else { return Ok(Err(None)) };
    let meta = std::fs::symlink_metadata(file)?;
    if !meta.is_file() {
        return Ok(Err(None));
    }
    let mut f = std::fs::File::open(file)?;
    let mut b = Vec::new();
    (&mut f).take(16).read_to_end(&mut b)?;
    let video = cs_tags::video::is(&b);
    if cs_tags::kind(&b).is_none() && !video {
        return Ok(Err(None));
    }
    let new = if video {
        cs_tags::video::apply(&mut f, &edit)?
    } else {
        b.reserve_exact(meta.len() as usize);
        f.read_to_end(&mut b)?;
        cs_tags::apply(&b, &edit).map(|n| n.map(|n| vec![cs_tags::video::Piece::New(n)]))
    };
    let new = match new {
        Ok(Some(n)) => n,
        Ok(None) => return Ok(Ok(Outcome::Same)),
        Err(e) => return Ok(Err(Some(e.to_string()))),
    };
    if meta.permissions().readonly() {
        return Ok(Ok(Outcome::Failed("the file is write-protected".into())));
    }
    // The whole new photo is on the disk before it takes the place of the old one.
    let name = file.file_name().ok_or_else(|| Error::other("no name"))?.to_string_lossy();
    let tmp = file.with_file_name(format!("{name}.chronosort-new"));
    let times = cs_platform::read_times(file)?;
    let done = (|| {
        let mut o = std::fs::File::create_new(&tmp)?;
        cs_tags::video::write(&mut f, &new, &mut o)?;
        drop(f);
        cs_platform::apply_times(&o, &times)?;
        o.set_permissions(meta.permissions())?;
        o.sync_all()?;
        drop(o);
        std::fs::rename(&tmp, file)
    })();
    if let Err(e) = done {
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            let _ = std::fs::remove_file(&tmp);
        }
        return Err(e);
    }
    Ok(Ok(Outcome::Changed))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The smallest thing that is built like a JPEG photo.
    const PHOTO: &[u8] =
        &[0xFF, 0xD8, 0xFF, 0xDB, 0, 3, 1, 0xFF, 0xC0, 0, 7, 8, 0, 1, 0, 1, 0xFF, 0xDA, 0, 2, 7, 0xFF, 0xD9];

    #[test]
    fn our_own_way_keeps_the_dates_and_needs_no_exiftool() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("ä photo.jpg");
        std::fs::write(&f, PHOTO).unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(old).unwrap();
        let mut w = Writer::new(None);
        let args = ["-overwrite_original".to_string(), "-XMP-dc:Title=Beach".into()];
        assert_eq!(w.write(&f, &args).unwrap(), Outcome::Changed);
        assert_eq!(w.write(&f, &args).unwrap(), Outcome::Same);
        assert_eq!(std::fs::metadata(&f).unwrap().modified().unwrap(), old);
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1, "nothing is left behind");
        assert_eq!(w.write(&f, &["-XMP-dc:Title=".to_string()]).unwrap(), Outcome::Changed);
        assert_eq!(std::fs::read(&f).unwrap(), PHOTO);
        // Damaged, and no ExifTool: an answer, and the file stays.
        std::fs::write(&f, &PHOTO[..12]).unwrap();
        assert!(matches!(w.write(&f, &args).unwrap(), Outcome::Failed(_)));
        assert_eq!(std::fs::read(&f).unwrap(), &PHOTO[..12]);
        // Write-protected: left alone.
        std::fs::write(&f, PHOTO).unwrap();
        let mut p = std::fs::metadata(&f).unwrap().permissions();
        p.set_readonly(true);
        std::fs::set_permissions(&f, p.clone()).unwrap();
        assert!(matches!(w.write(&f, &args).unwrap(), Outcome::Failed(_)));
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(false);
        std::fs::set_permissions(&f, p).unwrap();
        assert!(!w.used_tool());
    }
}
