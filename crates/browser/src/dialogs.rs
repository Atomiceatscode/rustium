//! The boxes that `alert`, `confirm` and `prompt` open, and the one that asks
//! before a page with unsaved work goes.

use rustium_engine::Dialog;
use rustium_gate::{packs, Gate};
use std::sync::{Arc, OnceLock};

/// A `Dialog` on its way to the process that has the window.
pub struct Asked {
    kind: String,
    who: String,
    text: String,
    value: String,
}
packs! { Asked { kind, who, text, value } }
impl Asked {
    pub fn told(self) -> Dialog {
        let kind = ["alert", "confirm", "prompt", "leave"].into_iter().find(|k| *k == self.kind).unwrap_or("alert");
        Dialog { kind, who: self.who, text: self.text, value: self.value }
    }
}
static WAY: OnceLock<Arc<Gate>> = OnceLock::new();
/// Has the boxes shown by whoever has the window.
pub fn through(g: Arc<Gate>) {
    let _ = WAY.set(g);
    rustium_engine::ask_with(|d| {
        let a = Asked { kind: d.kind.into(), who: d.who.clone(), text: d.text.clone(), value: d.value.clone() };
        WAY.get()?.ask::<Option<String>>("window dialog", &a)?
    });
}

/// Shows a box and waits for the answer: the text for `prompt`, and anything
/// at all for `confirm`, or nothing if it was not agreed to.
#[cfg(windows)]
pub fn show(d: &Dialog) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::UI::{WindowsAndMessaging::*};
    let title = if d.who.is_empty() { "This page says".to_string() } else { format!("{} says", d.who) };
    // Nobody can read more than a screen.
    let mut text: String = d.text.chars().filter(|c| *c != '\0').take(3000).collect();
    let (buttons, title) = match d.kind {
        "prompt" => return prompt::ask(&title, &text, &d.value),
        "confirm" => (MB_OKCANCEL, title),
        "leave" => {
            text = "Changes that you made may not be saved.".into();
            (MB_OKCANCEL | MB_ICONWARNING, "Leave site?".into())
        }
        _ => (MB_OK, title),
    };
    // SAFETY: the texts live through the call, and the window is of this
    // thread.
    let r = unsafe { MessageBoxW(Some(GetForegroundWindow()), &HSTRING::from(text), &HSTRING::from(title), buttons | MB_SETFOREGROUND) };
    (r == IDOK).then(String::new)
}
#[cfg(not(windows))]
pub fn show(d: &Dialog) -> Option<String> {
    eprintln!("{}: {}", d.kind, d.text);
    None
}

#[cfg(windows)]
mod prompt {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::{WindowsAndMessaging::*};

    struct Work {
        value: HSTRING,
        answer: Option<String>,
    }
    const FIELD: i32 = 101;

    unsafe extern "system" fn run(w: HWND, message: u32, a: WPARAM, b: LPARAM) -> isize {
        // SAFETY: `ask` gives a `Work` that outlives the box, and all calls
        // are about windows of the box.
        unsafe {
            match message {
                WM_INITDIALOG => {
                    SetWindowLongPtrW(w, GWLP_USERDATA, b.0);
                    let work = &*(b.0 as *const Work);
                    let _ = SetDlgItemTextW(w, FIELD, &work.value);
                    SendDlgItemMessageW(w, FIELD, 0xb1, WPARAM(0), LPARAM(-1));
                    1
                }
                WM_COMMAND => {
                    let id = (a.0 & 0xffff) as i32;
                    if id == IDOK.0 || id == IDCANCEL.0 {
                        let work = GetWindowLongPtrW(w, GWLP_USERDATA) as *mut Work;
                        if id == IDOK.0 && !work.is_null() {
                            let mut text = vec![0u16; 32768];
                            let n = GetDlgItemTextW(w, FIELD, &mut text) as usize;
                            (*work).answer = Some(String::from_utf16_lossy(&text[..n]));
                        }
                        let _ = EndDialog(w, 0);
                        return 1;
                    }
                    0
                }
                _ => 0,
            }
        }
    }

    /// A box with a text field, described in memory as the system wants it.
    fn template(title: &str, text: &str) -> Vec<u32> {
        let mut out: Vec<u16> = Vec::new();
        let long = |out: &mut Vec<u16>, v: u32| out.extend([v as u16, (v >> 16) as u16]);
        let words = |out: &mut Vec<u16>, s: &str| out.extend(s.encode_utf16().chain([0]));
        // Units are a quarter of a letter wide and an eighth of one high.
        let lines: usize = text.lines().map(|l| 1 + l.chars().count() / 60).sum();
        let tall = 8 * lines.clamp(1, 30) as u16;
        let style = WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | (DS_MODALFRAME | DS_SETFONT | DS_CENTER | DS_SETFOREGROUND) as u32;
        long(&mut out, style);
        long(&mut out, 0);
        out.extend([4, 0, 0, 260, 60 + tall, 0, 0]);
        words(&mut out, title);
        out.push(9);
        words(&mut out, "Segoe UI");
        let mut item = |style: u32, place: [u16; 4], id: i32, class: u16, text: &str| {
            if out.len() % 2 == 1 {
                out.push(0);
            }
            long(&mut out, WS_CHILD.0 | WS_VISIBLE.0 | style);
            long(&mut out, 0);
            out.extend(place);
            out.extend([id as u16, 0xffff, class]);
            words(&mut out, text);
            out.push(0);
        };
        // `SS_NOPREFIX`; `ES_AUTOHSCROLL`; `BS_DEFPUSHBUTTON`.
        item(0x80, [8, 8, 244, tall], 100, 0x82, text);
        item(WS_BORDER.0 | WS_TABSTOP.0 | 0x80, [8, 14 + tall, 244, 13], FIELD, 0x81, "");
        item(WS_TABSTOP.0 | 1, [146, 38 + tall, 50, 14], IDOK.0, 0x80, "OK");
        item(WS_TABSTOP.0, [202, 38 + tall, 50, 14], IDCANCEL.0, 0x80, "Cancel");
        out.push(0);
        out.chunks(2).map(|p| p[0] as u32 | (p.get(1).copied().unwrap_or(0) as u32) << 16).collect()
    }

    pub fn ask(title: &str, text: &str, value: &str) -> Option<String> {
        let t = template(title, text);
        let mut work = Work { value: HSTRING::from(value), answer: None };
        // SAFETY: the description and `work` live until the box is closed.
        unsafe {
            DialogBoxIndirectParamW(None, t.as_ptr().cast::<DLGTEMPLATE>(), Some(GetForegroundWindow()), Some(run), LPARAM(&raw mut work as isize));
        }
        work.answer
    }
}
