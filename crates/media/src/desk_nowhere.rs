//! What `desk` can do where nothing is known about the system.

use super::*;

pub fn battery() -> Option<Battery> {
    None
}
pub fn pads() -> [Option<Pad>; 4] {
    [None; 4]
}
pub fn rumble(_: u32, _: f32, _: f32) {}
pub fn keep_awake(_: bool) {}
pub fn idle() -> (f64, bool) {
    (0.0, false)
}
pub fn key_at(_: u32) -> Option<char> {
    None
}
pub fn voices() -> Vec<Voice> {
    Vec::new()
}
pub fn speak(_: &Speech, _: &Talk, say: &dyn Fn(Said)) {
    say(Said::Failed);
}
pub fn locate(_: bool) -> Result<Place, bool> {
    Err(false)
}
pub fn note(_: &str, _: &str, _: &AtomicBool, say: &dyn Fn(Noted)) {
    say(Noted::Closed);
}
pub fn clip() -> Option<Clip> {
    None
}
pub fn set_clip(_: &Clip) -> Option<()> {
    None
}
pub fn pick(_: &Choice) -> Option<Vec<PathBuf>> {
    None
}
pub fn colour(_: [u8; 3]) -> Option<[u8; 3]> {
    None
}
pub fn times() -> (u64, u64) {
    (0, 0)
}
pub fn screens() -> Vec<Screen> {
    Vec::new()
}
pub fn pixel(_: &AtomicBool) -> Option<[u8; 3]> {
    None
}
