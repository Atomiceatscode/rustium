//! OpenGL ES contexts from the graphics driver of Windows. They belong to
//! hidden windows, as the system gives them to nothing else.

use std::ffi::CString;
use windows::core::{w, PCSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC, HDC};
use windows::Win32::Graphics::OpenGL::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WS_POPUP};

pub struct Handle {
    window: HWND,
    dc: HDC,
    rc: HGLRC,
}

type Make = unsafe extern "system" fn(HDC, HGLRC, *const i32) -> HGLRC;

/// The address of a function of the driver, for the current context.
pub fn address(name: &str) -> Option<usize> {
    let c = CString::new(name).ok()?;
    // SAFETY: the name is a string that ends in zero, and the library stays.
    unsafe {
        let p = wglGetProcAddress(PCSTR(c.as_ptr() as *const u8)).map_or(0, |f| f as usize);
        // Some drivers answer with small numbers for what they lack.
        if p > 3 && p != usize::MAX {
            return Some(p);
        }
        let l = LoadLibraryW(w!("opengl32.dll")).ok()?;
        GetProcAddress(l, PCSTR(c.as_ptr() as *const u8)).map(|f| f as usize)
    }
}

impl Handle {
    pub fn new() -> Option<Handle> {
        // SAFETY: everything that is made here is released in `drop`.
        unsafe {
            let window = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP, 0, 0, 1, 1, Some(HWND_MESSAGE), None, None, None).ok()?;
            let mut h = Handle { window, dc: GetDC(Some(window)), rc: HGLRC::default() };
            let mut format = PIXELFORMATDESCRIPTOR {
                nSize: size_of::<PIXELFORMATDESCRIPTOR>() as u16,
                nVersion: 1,
                dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL,
                cColorBits: 24,
                cAlphaBits: 8,
                ..Default::default()
            };
            let i = ChoosePixelFormat(h.dc, &format);
            if i == 0 || DescribePixelFormat(h.dc, i, size_of::<PIXELFORMATDESCRIPTOR>() as u32, Some(&mut format)) == 0 {
                return None;
            }
            // Without a driver there is only a very old OpenGL.
            if format.dwFlags.0 & PFD_GENERIC_FORMAT.0 != 0 {
                return None;
            }
            SetPixelFormat(h.dc, i, &format).ok()?;
            let plain = wglCreateContext(h.dc).ok()?;
            let made = wglMakeCurrent(h.dc, plain).ok().and_then(|_| {
                let make: Make = std::mem::transmute(address("wglCreateContextAttribsARB")?);
                // OpenGL ES 3, with checked access to buffers, that tells
                // when the device was reset.
                let safe = [0x2091, 3, 0x2092, 0, 0x9126, 4, 0x2094, 4, 0x8256, 0x8252, 0];
                let rc = make(h.dc, HGLRC::default(), safe.as_ptr());
                (!rc.is_invalid()).then_some(rc)
            });
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
            let _ = wglDeleteContext(plain);
            h.rc = made?;
            h.enter().then_some(h)
        }
    }
    pub fn enter(&self) -> bool {
        // SAFETY: both handles are valid as long as `self`.
        unsafe { wglMakeCurrent(self.dc, self.rc).is_ok() }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: see `new`; each is released once.
        unsafe {
            if !self.rc.is_invalid() {
                let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
                let _ = wglDeleteContext(self.rc);
            }
            ReleaseDC(Some(self.window), self.dc);
            let _ = DestroyWindow(self.window);
        }
    }
}
