//! What `desk` asks of Windows.

use super::*;
use std::time::Duration;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Devices::Geolocation::{GeolocationAccessStatus, Geolocator, PositionAccuracy};
use windows::core::BOOL;
use windows::Win32::Foundation::{GlobalFree, FILETIME, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::Media::Speech::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Power::*;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::XboxController::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn battery() -> Option<Battery> {
    let mut s = SYSTEM_POWER_STATUS::default();
    // SAFETY: a plain call that fills a structure.
    unsafe { GetSystemPowerStatus(&mut s) }.ok()?;
    // 128: there is none; 255: nothing is known.
    if s.BatteryFlag & 128 != 0 || s.BatteryLifePercent > 100 {
        return None;
    }
    let left = (s.ACLineStatus == 0 && s.BatteryLifeTime != u32::MAX).then_some(s.BatteryLifeTime as f64);
    Some(Battery { charging: s.ACLineStatus == 1, level: s.BatteryLifePercent as f64 / 100.0, left })
}

pub fn pads() -> [Option<Pad>; 4] {
    std::array::from_fn(|i| {
        let mut s = XINPUT_STATE::default();
        // SAFETY: a plain call that fills a structure.
        if unsafe { XInputGetState(i as u32, &mut s) } != 0 {
            return None;
        }
        let g = s.Gamepad;
        let b = |mask: XINPUT_GAMEPAD_BUTTON_FLAGS| if g.wButtons.0 & mask.0 != 0 { 1.0 } else { 0.0 };
        let axis = |v: i16| (v as f32 / 32767.0).max(-1.0);
        Some(Pad {
            buttons: [
                b(XINPUT_GAMEPAD_A),
                b(XINPUT_GAMEPAD_B),
                b(XINPUT_GAMEPAD_X),
                b(XINPUT_GAMEPAD_Y),
                b(XINPUT_GAMEPAD_LEFT_SHOULDER),
                b(XINPUT_GAMEPAD_RIGHT_SHOULDER),
                g.bLeftTrigger as f32 / 255.0,
                g.bRightTrigger as f32 / 255.0,
                b(XINPUT_GAMEPAD_BACK),
                b(XINPUT_GAMEPAD_START),
                b(XINPUT_GAMEPAD_LEFT_THUMB),
                b(XINPUT_GAMEPAD_RIGHT_THUMB),
                b(XINPUT_GAMEPAD_DPAD_UP),
                b(XINPUT_GAMEPAD_DPAD_DOWN),
                b(XINPUT_GAMEPAD_DPAD_LEFT),
                b(XINPUT_GAMEPAD_DPAD_RIGHT),
                // The button in the middle is kept by the system.
                0.0,
            ],
            axes: [axis(g.sThumbLX), -axis(g.sThumbLY), axis(g.sThumbRX), -axis(g.sThumbRY)],
        })
    })
}
pub fn rumble(pad: u32, strong: f32, weak: f32) {
    let n = |v: f32| (v.clamp(0.0, 1.0) * 65535.0) as u16;
    let v = XINPUT_VIBRATION { wLeftMotorSpeed: n(strong), wRightMotorSpeed: n(weak) };
    // SAFETY: a plain call.
    unsafe { XInputSetState(pad, &v) };
}

pub fn keep_awake(on: bool) {
    let what = if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
    // SAFETY: a plain call.
    unsafe { SetThreadExecutionState(what) };
}

pub fn idle() -> (f64, bool) {
    let mut l = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: plain calls; there is no window in front while it is locked.
    unsafe {
        let _ = GetLastInputInfo(&mut l);
        (GetTickCount().wrapping_sub(l.dwTime) as f64, GetForegroundWindow().is_invalid())
    }
}

pub fn key_at(scan: u32) -> Option<char> {
    // SAFETY: plain calls.
    let c = unsafe { MapVirtualKeyW(MapVirtualKeyW(scan, MAPVK_VSC_TO_VK), MAPVK_VK_TO_CHAR) };
    char::from_u32(c & 0x7fff_ffff).filter(|c| !c.is_control()).and_then(|c| c.to_lowercase().next())
}

/// The voices as the system has them.
fn tokens() -> windows::core::Result<Vec<(ISpObjectToken, Voice)>> {
    let mut l = Vec::new();
    // SAFETY: the strings that are given are freed after they are copied.
    unsafe {
        let take = |p: windows::core::PWSTR| {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            s
        };
        let c: ISpObjectTokenCategory = CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL)?;
        c.SetId(SPCAT_VOICES, false)?;
        let all = c.EnumTokens(PCWSTR::null(), PCWSTR::null())?;
        loop {
            let (mut t, mut n) = (None, 0);
            if all.Next(1, &mut t, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            let Some(t) = t else { break };
            let name = t.GetStringValue(PCWSTR::null()).map(take).unwrap_or_default();
            let lang = t.OpenKey(w!("Attributes")).and_then(|k| k.GetStringValue(w!("Language"))).map(take).unwrap_or_default();
            l.push((t, Voice { id: name.clone(), name, lang: language(&lang) }));
        }
    }
    Ok(l)
}
/// The name of a language that is known by its number, such as `409;9`.
fn language(l: &str) -> String {
    let n = u32::from_str_radix(l.split(';').next().unwrap_or(""), 16).unwrap_or(0x409);
    let mut b = [0u16; 85];
    // SAFETY: the buffer has the size that is given with it.
    let k = unsafe { windows::Win32::Globalization::LCIDToLocaleName(n, Some(&mut b), 0) };
    if k > 1 { String::from_utf16_lossy(&b[..k as usize - 1]) } else { "en-US".into() }
}
pub fn voices() -> Vec<Voice> {
    let _system = crate::enter();
    tokens().map(|l| l.into_iter().map(|(_, v)| v).collect()).unwrap_or_default()
}

pub fn speak(what: &Speech, talk: &Talk, say: &dyn Fn(Said)) {
    let _system = crate::enter();
    if try_speak(what, talk, say).is_err() {
        say(Said::Failed);
    }
}
fn try_speak(what: &Speech, talk: &Talk, say: &dyn Fn(Said)) -> windows::core::Result<()> {
    // The pitch can only be said in the text itself.
    let text: String = what.text.chars().map(|c| if c == '<' || c == '&' || c.is_control() { ' ' } else { c }).collect();
    let head = if what.pitch != 0 { format!("<pitch absmiddle=\"{}\"/>", what.pitch) } else { String::new() };
    let before = head.encode_utf16().count() as u32;
    // SAFETY: the text lives until the voice is gone, which ends it.
    unsafe {
        let v: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_ALL)?;
        if let Some((t, _)) = tokens()?.into_iter().find(|t| t.1.id == what.voice) {
            v.SetVoice(&t)?;
        }
        v.SetRate(what.rate)?;
        v.SetVolume(what.volume)?;
        let text = HSTRING::from(head + &text);
        let how = SPF_ASYNC.0 | if before > 0 { SPF_IS_XML.0 } else { SPF_IS_NOT_XML.0 };
        v.Speak(&text, how as u32, None)?;
        let (mut started, mut last, mut paused) = (false, None, false);
        loop {
            if talk.stop.load(Ordering::Relaxed) {
                let _ = v.Speak(PCWSTR::null(), SPF_PURGEBEFORESPEAK.0 as u32, None);
                return Ok(());
            }
            let want = talk.pause.load(Ordering::Relaxed);
            if want != paused {
                paused = want;
                if want { v.Pause()? } else { v.Resume()? }
            }
            let mut s = SPVOICESTATUS::default();
            v.GetStatus(&mut s, std::ptr::null_mut())?;
            if !started && s.dwRunningState != 0 {
                started = true;
                say(Said::Start);
            }
            let word = (s.ulInputWordPos.saturating_sub(before), s.ulInputWordLen);
            if started && s.ulInputWordLen > 0 && last != Some(word) {
                last = Some(word);
                say(Said::Word(word.0, word.1));
            }
            if s.dwRunningState == SPRS_DONE.0 as u32 {
                say(Said::End);
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

pub fn locate(exact: bool) -> Result<Place, bool> {
    let _system = crate::enter();
    if Geolocator::RequestAccessAsync().and_then(|a| a.join()).map_err(|_| false)? == GeolocationAccessStatus::Denied {
        return Err(true);
    }
    let find = || {
        let g = Geolocator::new()?;
        g.SetDesiredAccuracy(if exact { PositionAccuracy::High } else { PositionAccuracy::Default })?;
        let c = g.GetGeopositionAsync()?.join()?.Coordinate()?;
        let at = c.Point()?.Position()?;
        let v = |r: windows::core::Result<windows::Foundation::IReference<f64>>| r.and_then(|r| r.Value()).ok().filter(|v| v.is_finite());
        let up = v(c.AltitudeAccuracy());
        let place = [Some(at.Latitude), Some(at.Longitude), Some(c.Accuracy()?), up.map(|_| at.Altitude), up, v(c.Heading()), v(c.Speed())];
        windows::core::Result::Ok(place)
    };
    find().map_err(|_| false)
}

const NEWS: u32 = WM_APP + 1;
thread_local! {
    /// What the icon has told, for the thread that shows a note.
    static TOLD: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
}
unsafe extern "system" fn hear(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == NEWS {
        TOLD.with_borrow_mut(|t| t.push(l.0 as u32 & 0xffff));
        return LRESULT(0);
    }
    // SAFETY: what is not ours goes on to the system.
    unsafe { DefWindowProcW(h, m, w, l) }
}
pub fn note(title: &str, body: &str, gone: &AtomicBool, say: &dyn Fn(Noted)) {
    if try_note(title, body, gone, say).is_err() {
        say(Noted::Closed);
    }
}
fn try_note(title: &str, body: &str, gone: &AtomicBool, say: &dyn Fn(Noted)) -> windows::core::Result<()> {
    fn put(to: &mut [u16], s: &str) {
        let n = to.len() - 1;
        for (t, c) in to[..n].iter_mut().zip(s.encode_utf16()) {
            *t = c;
        }
    }
    // SAFETY: the window belongs to this thread, and is gone before it ends.
    unsafe {
        let class = WNDCLASSW { lpfnWndProc: Some(hear), lpszClassName: w!("RustiumNote"), ..Default::default() };
        RegisterClassW(&class);
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("RustiumNote"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None,
        )?;
        let mut d = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: h,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_INFO,
            uCallbackMessage: NEWS,
            hIcon: LoadIconW(None, IDI_INFORMATION)?,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        put(&mut d.szTip, title);
        put(&mut d.szInfoTitle, title);
        // Without a text the system shows nothing.
        put(&mut d.szInfo, if body.is_empty() { " " } else { body });
        if Shell_NotifyIconW(NIM_ADD, &d).as_bool() {
            say(Noted::Shown);
            let mut over = false;
            while !over && !gone.load(Ordering::Relaxed) {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
                for t in TOLD.take() {
                    match t {
                        NIN_BALLOONUSERCLICK => {
                            say(Noted::Clicked);
                            over = true;
                        }
                        NIN_BALLOONTIMEOUT | NIN_BALLOONHIDE => over = true,
                        _ => {}
                    }
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            let _ = Shell_NotifyIconW(NIM_DELETE, &d);
        }
        say(Noted::Closed);
        DestroyWindow(h)
    }
}

/// The clipboard, open for as long as this lives.
struct Open;
impl Open {
    fn new() -> Option<Open> {
        // Another program may have it for a moment. SAFETY: a plain call.
        (0..10).find_map(|_| unsafe { OpenClipboard(None) }.ok().or_else(|| {
            std::thread::sleep(Duration::from_millis(5));
            None
        }))?;
        Some(Open)
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: a plain call.
        let _ = unsafe { CloseClipboard() };
    }
}
const TEXT: u32 = 13;
fn format_of(mime: &str) -> u32 {
    match mime {
        "text/plain" => return TEXT,
        "text/html" => HSTRING::from("HTML Format"),
        "image/png" => HSTRING::from("PNG"),
        m => HSTRING::from(m),
    }
    .pipe(|s| unsafe { RegisterClipboardFormatW(&s) })
}
trait Pipe: Sized {
    fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
        f(self)
    }
}
impl Pipe for HSTRING {}

pub fn clip() -> Option<Clip> {
    let _open = Open::new()?;
    let get = |format: u32| -> Option<Vec<u8>> {
        // SAFETY: the memory is read while it is locked and the clipboard is open.
        unsafe {
            let g = HGLOBAL(GetClipboardData(format).ok()?.0);
            let p = GlobalLock(g) as *const u8;
            if p.is_null() {
                return None;
            }
            let b = std::slice::from_raw_parts(p, GlobalSize(g)).to_vec();
            let _ = GlobalUnlock(g);
            Some(b)
        }
    };
    let mut l = Clip::new();
    if let Some(b) = get(TEXT) {
        let s: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        l.push(("text/plain".into(), String::from_utf16_lossy(&s).into_bytes()));
    }
    if let Some(b) = get(format_of("text/html")) {
        let s = String::from_utf8_lossy(&b).into_owned();
        let at = |n: &str| s.find(n).and_then(|i| s[i + n.len()..].split(|c: char| !c.is_ascii_digit()).next()?.parse::<usize>().ok());
        let part = at("StartFragment:").zip(at("EndFragment:")).and_then(|(a, z)| b.get(a..z));
        l.push(("text/html".into(), part.unwrap_or(&b).to_vec()));
    }
    if let Some(b) = get(format_of("image/png")) {
        l.push(("image/png".into(), b));
    }
    // What pages have put there in forms of their own.
    let mut f = 0;
    loop {
        // SAFETY: plain calls; the buffer has the size that it is given with.
        let mut name = [0u16; 128];
        f = unsafe { EnumClipboardFormats(f) };
        if f == 0 {
            break;
        }
        let n = unsafe { GetClipboardFormatNameW(f, &mut name) };
        let name = String::from_utf16_lossy(&name[..n.max(0) as usize]);
        if name.starts_with("web ") {
            if let Some(b) = get(f) {
                l.push((name, b));
            }
        }
    }
    Some(l)
}
pub fn set_clip(c: &Clip) -> Option<()> {
    let _open = Open::new()?;
    // SAFETY: the memory is ours until the clipboard takes it.
    unsafe {
        EmptyClipboard().ok()?;
        for (mime, b) in c {
            let b = match &**mime {
                "text/plain" => String::from_utf8_lossy(b).encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect(),
                "text/html" => {
                    let (head, end) = ("<html><body>\r\n<!--StartFragment-->", "<!--EndFragment-->\r\n</body></html>");
                    let first = 105;
                    let (s, e) = (first + head.len(), first + head.len() + b.len());
                    let all = e + end.len();
                    let mut o = format!(
                        "Version:0.9\r\nStartHTML:{first:010}\r\nEndHTML:{all:010}\r\nStartFragment:{s:010}\r\nEndFragment:{e:010}\r\n"
                    );
                    debug_assert_eq!(o.len(), first);
                    o.push_str(head);
                    let mut o = o.into_bytes();
                    o.extend_from_slice(b);
                    o.extend_from_slice(end.as_bytes());
                    o.push(0);
                    o
                }
                _ => b.clone(),
            };
            let g = GlobalAlloc(GMEM_MOVEABLE, b.len().max(1)).ok()?;
            let p = GlobalLock(g) as *mut u8;
            std::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
            let _ = GlobalUnlock(g);
            if SetClipboardData(format_of(mime), Some(HANDLE(g.0))).is_err() {
                let _ = GlobalFree(Some(g));
            }
        }
    }
    Some(())
}

/// The window of ours that a question belongs to.
fn our_window() -> Option<HWND> {
    // SAFETY: plain calls.
    unsafe {
        let w = GetForegroundWindow();
        let mut process = 0;
        GetWindowThreadProcessId(w, Some(&mut process));
        (process == std::process::id()).then_some(w)
    }
}
pub fn pick(c: &Choice) -> Option<Vec<PathBuf>> {
    // Such windows need a thread with rules of its own.
    let c = c.clone();
    std::thread::spawn(move || {
        // SAFETY: the call is paired with its opposite once all is let go of.
        let inited = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let r = pick_here(&c).ok();
        if inited {
            // SAFETY: see above.
            unsafe { CoUninitialize() };
        }
        r
    })
    .join()
    .ok()?
}
fn pick_here(c: &Choice) -> windows::core::Result<Vec<PathBuf>> {
    let kinds: Vec<(HSTRING, HSTRING)> = c
        .kinds
        .iter()
        .map(|(name, ends)| {
            let l: Vec<String> = ends.iter().map(|e| format!("*{e}")).collect();
            (HSTRING::from(if name.is_empty() { l.join(", ") } else { name.clone() }), HSTRING::from(l.join(";")))
        })
        .chain((c.all || c.kinds.is_empty()).then(|| ("All files".into(), "*.*".into())))
        .collect();
    let specs: Vec<Common::COMDLG_FILTERSPEC> = kinds.iter().map(|k| Common::COMDLG_FILTERSPEC { pszName: PCWSTR(k.0.as_ptr()), pszSpec: PCWSTR(k.1.as_ptr()) }).collect();
    // SAFETY: all texts live until the window is gone, and those that come
    // from the system are given back.
    unsafe {
        let path = |i: &IShellItem| -> windows::core::Result<PathBuf> {
            let s = i.GetDisplayName(SIGDN_FILESYSPATH)?;
            let p = PathBuf::from(s.to_string().unwrap_or_default());
            CoTaskMemFree(Some(s.as_ptr() as _));
            Ok(p)
        };
        let d: IFileDialog = CoCreateInstance(if c.what == Pick::Save { &FileSaveDialog } else { &FileOpenDialog }, None, CLSCTX_ALL)?;
        let more = match c.what {
            Pick::File => FOS_FILEMUSTEXIST,
            Pick::Files => FOS_FILEMUSTEXIST | FOS_ALLOWMULTISELECT,
            Pick::Folder => FOS_PICKFOLDERS,
            Pick::Save => FOS_OVERWRITEPROMPT,
        };
        d.SetOptions(d.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | more)?;
        if c.what != Pick::Folder {
            d.SetFileTypes(&specs)?;
        }
        if c.what == Pick::Save {
            if let Some(e) = c.kinds.first().and_then(|k| k.1.first()) {
                d.SetDefaultExtension(&HSTRING::from(e.trim_start_matches('.')))?;
            }
        }
        if !c.name.is_empty() {
            d.SetFileName(&HSTRING::from(&c.name))?;
        }
        if let Some(s) = &c.start {
            if let Ok(i) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(s.as_os_str()), None) {
                d.SetFolder(&i)?;
            }
        }
        d.Show(our_window())?;
        if c.what != Pick::Files {
            return Ok(vec![path(&d.GetResult()?)?]);
        }
        let l = windows::core::Interface::cast::<IFileOpenDialog>(&d)?.GetResults()?;
        (0..l.GetCount()?).map(|i| path(&l.GetItemAt(i)?)).collect()
    }
}
pub fn colour(now: [u8; 3]) -> Option<[u8; 3]> {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::Controls::Dialogs::{ChooseColorW, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW};
    let mut own = [COLORREF(0xffffff); 16];
    let mut c = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: our_window().unwrap_or_default(),
        rgbResult: COLORREF(now[0] as u32 | (now[1] as u32) << 8 | (now[2] as u32) << 16),
        lpCustColors: own.as_mut_ptr(),
        Flags: CC_FULLOPEN | CC_RGBINIT,
        ..Default::default()
    };
    // SAFETY: the structure and its colours live through the call.
    unsafe { ChooseColorW(&mut c) }.as_bool().then(|| [0, 8, 16].map(|s| (c.rgbResult.0 >> s) as u8))
}

/// How long the processors have had nothing to do, and how long they have
/// been there, in units of 100 ns.
pub fn times() -> (u64, u64) {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: a plain call that fills three structures.
    if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
        return (0, 0);
    }
    let n = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
    // The kernel's time has that of idleness in it.
    (n(idle), n(kernel) + n(user))
}

pub fn screens() -> Vec<Screen> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> BOOL {
        let mut i = MONITORINFOEXW::default();
        i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: `l` is the list below, and `i` says how large it is.
        unsafe {
            if GetMonitorInfoW(m, &mut i.monitorInfo).as_bool() {
                let (mut x, mut y) = (96, 96);
                let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
                let r = |r: RECT| [r.left, r.top, r.right - r.left, r.bottom - r.top];
                let mut d = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
                let _ = EnumDisplayDevicesW(PCWSTR(i.szDevice.as_ptr()), 0, &mut d, 0);
                let end = d.DeviceString.iter().position(|&c| c == 0).unwrap_or(0);
                (*(l.0 as *mut Vec<Screen>)).push(Screen {
                    name: String::from_utf16_lossy(&d.DeviceString[..end]),
                    all: r(i.monitorInfo.rcMonitor),
                    free: r(i.monitorInfo.rcWork),
                    scale: x as f64 / 96.0,
                    first: i.monitorInfo.dwFlags & 1 != 0,
                });
            }
        }
        true.into()
    }
    let mut l: Vec<Screen> = Vec::new();
    // SAFETY: the list outlives the call.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut l as *mut _ as isize));
    }
    l
}

/// What the hooks below have seen: nothing yet, a click, or a wish to stop.
static SEEN: AtomicU32 = AtomicU32::new(0);
pub fn pixel(stop: &AtomicBool) -> Option<[u8; 3]> {
    unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        if code >= 0 && matches!(w.0 as u32, WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP) {
            if matches!(w.0 as u32, WM_LBUTTONUP | WM_RBUTTONUP) {
                SEEN.store(if w.0 as u32 == WM_LBUTTONUP { 1 } else { 2 }, Ordering::Relaxed);
            }
            // The click is only for us.
            return LRESULT(1);
        }
        // SAFETY: passes on what the system gave.
        unsafe { CallNextHookEx(None, code, w, l) }
    }
    unsafe extern "system" fn keys(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        // SAFETY: the system hands over such a structure with each key.
        unsafe {
            if code >= 0 && (*(l.0 as *const KBDLLHOOKSTRUCT)).vkCode == VK_ESCAPE.0 as u32 {
                SEEN.store(2, Ordering::Relaxed);
                return LRESULT(1);
            }
            CallNextHookEx(None, code, w, l)
        }
    }
    SEEN.store(0, Ordering::Relaxed);
    // SAFETY: the hooks are taken away again below, in the thread that set them.
    unsafe {
        let a = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), None, 0).ok()?;
        let b = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keys), None, 0).ok();
        while SEEN.load(Ordering::Relaxed) == 0 && !stop.load(Ordering::Relaxed) {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {}
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = UnhookWindowsHookEx(a);
        b.map(|b| UnhookWindowsHookEx(b));
        if SEEN.load(Ordering::Relaxed) != 1 {
            return None;
        }
        let mut p = POINT::default();
        GetCursorPos(&mut p).ok()?;
        let dc = GetDC(None);
        let c = GetPixel(dc, p.x, p.y).0;
        ReleaseDC(None, dc);
        (c != u32::MAX).then_some([c as u8, (c >> 8) as u8, (c >> 16) as u8])
    }
}
