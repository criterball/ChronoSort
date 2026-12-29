//! The screens of this PC: where they are, their colour profiles, and a picture of what they show.
//! Windows only for now; elsewhere there are none, and taking a picture says so.

use std::io;
use std::path::PathBuf;

/// A part of the desktop in real pixels. The main screen begins at 0, 0; others may lie left of it or above.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Area {
    pub fn has(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    /// The part of this area inside another one.
    pub fn inside(&self, o: &Area) -> Option<Area> {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (w, h) = ((self.x + self.w).min(o.x + o.w) - x, (self.y + self.h).min(o.y + o.h) - y);
        (w > 0 && h > 0).then_some(Area { x, y, w, h })
    }
}

/// One screen; the list is in the order of the system (that of `EnumDisplayMonitors`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub area: Area,
    pub main: bool,
    /// The ICC file chosen for it in the system's colour settings.
    pub profile: Option<PathBuf>,
}

/// Pixels as red, green, blue.
pub struct Shot {
    pub w: u32,
    pub h: u32,
    pub rgb: Vec<u8>,
}

/// Everything all screens show together.
pub fn whole(screens: &[Screen]) -> Option<Area> {
    let x = screens.iter().map(|s| s.area.x).min()?;
    let y = screens.iter().map(|s| s.area.y).min()?;
    let r = screens.iter().map(|s| s.area.x + s.area.w).max()?;
    let b = screens.iter().map(|s| s.area.y + s.area.h).max()?;
    Some(Area { x, y, w: r - x, h: b - y })
}

#[cfg(not(windows))]
mod os {
    use super::*;
    pub fn screens() -> Vec<Screen> {
        Vec::new()
    }
    pub fn capture(_: Area) -> io::Result<Shot> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "Pictures of the screen can only be taken on Windows for now."))
    }
    pub fn front_window() -> Option<Area> {
        None
    }
    pub fn step_aside() -> bool {
        false
    }
    pub fn come_back() {}
}

#[cfg(windows)]
mod os {
    use super::*;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::ColorSystem::GetICMProfileW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn area(r: RECT) -> Area {
        Area { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
    }

    pub fn screens() -> Vec<Screen> {
        unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> i32 {
            // SAFETY: `list` is the vector given to EnumDisplayMonitors below, which waits for us; the
            // structure is a local one that says how big it is.
            unsafe {
                let list = &mut *(list as *mut Vec<Screen>);
                let mut i: MONITORINFOEXW = std::mem::zeroed();
                i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
                if GetMonitorInfoW(m, (&raw mut i).cast()) != 0 {
                    list.push(Screen {
                        area: area(i.monitorInfo.rcMonitor),
                        main: i.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                        profile: profile(&i.szDevice),
                    });
                }
            }
            1
        }
        let mut list: Vec<Screen> = Vec::new();
        // SAFETY: the callback only runs during this call and gets a pointer to our vector.
        unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(each), &raw mut list as LPARAM) };
        list
    }

    fn profile(device: &[u16]) -> Option<PathBuf> {
        // SAFETY: the name ends with a zero, the buffer is as long as said, and the DC is given back.
        let name = unsafe {
            let dc = CreateDCW(device.as_ptr(), device.as_ptr(), std::ptr::null(), std::ptr::null());
            if dc.is_null() {
                return None;
            }
            let mut buf = [0u16; 1024];
            let mut n = buf.len() as u32;
            let ok = GetICMProfileW(dc, &mut n, buf.as_mut_ptr());
            DeleteDC(dc);
            let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
            (ok != 0 && end > 0).then(|| std::ffi::OsString::from_wide(&buf[..end]))?
        };
        Some(PathBuf::from(name))
    }

    pub fn capture(a: Area) -> io::Result<Shot> {
        let bad = || io::Error::other("Windows did not give the picture of the screen.");
        if a.w <= 0 || a.h <= 0 || i64::from(a.w) * i64::from(a.h) > 400_000_000 {
            return Err(bad());
        }
        let mut px = vec![0u8; a.w as usize * a.h as usize * 4];
        // SAFETY: every handle is checked and given back; GetDIBits writes `h` lines of `w` pixels with 4 bytes
        // each, which is the size of `px`.
        let done = unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let mem = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, a.w, a.h);
            let mut ok = false;
            if !screen.is_null() && !mem.is_null() && !bmp.is_null() {
                let old = SelectObject(mem, bmp);
                ok = BitBlt(mem, 0, 0, a.w, a.h, screen, a.x, a.y, SRCCOPY | CAPTUREBLT) != 0;
                SelectObject(mem, old);
                let mut i: BITMAPINFO = std::mem::zeroed();
                i.bmiHeader = BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: a.w,
                    biHeight: -a.h, // the top line first
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..i.bmiHeader
                };
                ok &= GetDIBits(mem, bmp, 0, a.h as u32, px.as_mut_ptr().cast(), &mut i, DIB_RGB_COLORS) == a.h;
            }
            if !bmp.is_null() {
                DeleteObject(bmp);
            }
            if !mem.is_null() {
                DeleteDC(mem);
            }
            if !screen.is_null() {
                ReleaseDC(std::ptr::null_mut(), screen);
            }
            ok
        };
        if !done {
            return Err(bad());
        }
        let rgb = px.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
        Ok(Shot { w: a.w as u32, h: a.h as u32, rgb })
    }

    /// The window the user works in (not one of ours), without its shadow.
    pub fn front_window() -> Option<Area> {
        // SAFETY: plain questions about a window; the structures are locals of the size given.
        unsafe {
            let w = GetForegroundWindow();
            let mut id = 0;
            GetWindowThreadProcessId(w, &mut id);
            if w.is_null() || id == GetCurrentProcessId() || w == GetDesktopWindow() || w == GetShellWindow() {
                return None;
            }
            let mut r: RECT = std::mem::zeroed();
            let n = size_of::<RECT>() as u32;
            if DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS as u32, (&raw mut r).cast(), n) != 0
                && GetWindowRect(w, &mut r) == 0
            {
                return None;
            }
            Some(area(r)).filter(|a| a.w > 0 && a.h > 0)
        }
    }

    /// The program's own main window.
    fn own() -> Option<HWND> {
        unsafe extern "system" fn each(w: HWND, out: LPARAM) -> i32 {
            // SAFETY: `out` points to the local below for as long as EnumWindows runs.
            unsafe {
                let mut id = 0;
                GetWindowThreadProcessId(w, &mut id);
                let mine = id == GetCurrentProcessId() && IsWindowVisible(w) != 0 && GetWindow(w, GW_OWNER).is_null();
                if mine && GetWindowTextLengthW(w) > 0 {
                    *(out as *mut HWND) = w;
                    return 0;
                }
            }
            1
        }
        let mut found: HWND = std::ptr::null_mut();
        // SAFETY: the callback only runs during this call.
        unsafe { EnumWindows(Some(each), &raw mut found as LPARAM) };
        (!found.is_null()).then_some(found)
    }

    /// Put our window down to the taskbar, so that it is not in the picture.
    pub fn step_aside() -> bool {
        // SAFETY: a window of our own.
        own().is_some_and(|w| unsafe { ShowWindow(w, SW_MINIMIZE) != 0 })
    }

    pub fn come_back() {
        if let Some(w) = own() {
            // SAFETY: a window of our own.
            unsafe {
                ShowWindow(w, SW_RESTORE);
                SetForegroundWindow(w);
            }
        }
    }
}

pub use os::{capture, come_back, front_window, screens, step_aside};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas() {
        let a = Area { x: 0, y: 0, w: 1920, h: 1080 };
        let left = Area { x: -1280, y: 200, w: 1280, h: 1024 };
        let s = |area| Screen { area, main: false, profile: None };
        assert_eq!(whole(&[s(a), s(left)]), Some(Area { x: -1280, y: 0, w: 3200, h: 1224 }));
        assert_eq!(whole(&[]), None);
        assert!(left.has(-1, 200) && !left.has(0, 200) && a.has(0, 0));
        // A maximised window is a little bigger than its screen.
        assert_eq!(Area { x: -8, y: -8, w: 1936, h: 1096 }.inside(&a), Some(a));
        assert_eq!(left.inside(&a), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_picture_of_this_screen() {
        let all = screens();
        // A build machine may have no screen at all.
        let Some(m) = all.iter().find(|s| s.main) else { return };
        assert_eq!((m.area.x, m.area.y), (0, 0));
        // It can fail while the screen is locked.
        if let Ok(s) = capture(Area { w: 64, h: 32, ..m.area }) {
            assert_eq!((s.w, s.h, s.rgb.len()), (64, 32, 64 * 32 * 3));
        }
        assert!(capture(Area { x: 0, y: 0, w: 0, h: 5 }).is_err());
    }
}
