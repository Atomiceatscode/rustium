//! What sites store and find again after the browser was closed. Everything
//! is in memory while it is used (see `core::Storage`, `idb`, `caches`,
//! `files` and `service`), and each change is also written to the end of a
//! log (`rustium_gate::keep`). A log that has become much longer than what it
//! stands for is written anew.

use crate::post::Item;
use rustium_gate::{keep, pack, unpack, Pack};
use rustium_js::bigint::BigInt;

/// Whether an origin, or a part of its storage, can have anything saved.
/// Those that are like no other never come again.
pub(crate) fn is_kept(origin: &str) -> bool {
    !origin.starts_with("null") && !origin.contains('!') && keep::is_on()
}

pub(crate) struct Log {
    name: String,
    /// How long it was when it was written anew, and how much it has grown.
    size: usize,
    grown: usize,
}

impl Log {
    /// The log with a name, which may not exist yet, and what is in it.
    /// Nothing if nothing is stored.
    pub fn open<T: Pack>(name: String) -> Option<(Log, Vec<T>)> {
        Log::new(name.clone())?;
        let all = keep::read(&name).unwrap_or_default();
        let size = all.iter().map(Vec::len).sum();
        Some((Log { name, size, grown: 0 }, all.iter().filter_map(|b| unpack(b)).collect()))
    }
    /// The same if what is in it does not matter.
    pub fn new(name: String) -> Option<Log> {
        is_kept(name.split('\t').nth(1).unwrap_or("")).then_some(Log { name, size: 0, grown: 0 })
    }
    /// Notes a change. `whole` gives all that there is now.
    pub fn add(&mut self, change: &impl Pack, whole: impl FnOnce() -> Vec<Vec<u8>>) {
        let b = pack(change);
        self.grown += b.len() + 8;
        if self.grown > (self.size * 2).max(1 << 18) {
            return self.renew(whole());
        }
        keep::write(&self.name, vec![b], false);
    }
    /// Writes it anew.
    pub fn renew(&mut self, whole: Vec<Vec<u8>>) {
        (self.size, self.grown) = (whole.iter().map(Vec::len).sum(), 0);
        keep::write(&self.name, whole, true);
    }
    pub fn remove(self) {
        keep::remove(&self.name);
    }
}

impl Pack for Item {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            // Shared memory is never stored.
            Item::Undefined | Item::Shared(_) => out.push(0),
            Item::Null => out.push(1),
            Item::Bool(b) => out.push(2 + *b as u8),
            Item::Num(n) => {
                out.push(4);
                n.put(out);
            }
            Item::Latin(b) => {
                out.push(5);
                b.len().put(out);
                out.extend_from_slice(b);
            }
            Item::Text(t) => {
                out.push(6);
                t.len().put(out);
                u16::put_all(t, out);
            }
            Item::Big(b) => {
                out.push(7);
                b.to_string_radix(16).put(out);
            }
            Item::Bytes(b) => {
                out.push(8);
                b.put(out);
            }
        }
    }
    fn get(from: &mut &[u8]) -> Option<Item> {
        Some(match u8::get(from)? {
            0 => Item::Undefined,
            1 => Item::Null,
            2 => Item::Bool(false),
            3 => Item::Bool(true),
            4 => Item::Num(f64::get(from)?),
            5 => Item::Latin(Vec::get(from)?.into()),
            6 => Item::Text(Vec::get(from)?.into()),
            7 => {
                let s = String::get(from)?;
                let n = BigInt::parse_radix(s.trim_start_matches('-'), 16)?;
                Item::Big(if s.starts_with('-') { n.neg() } else { n })
            }
            8 => Item::Bytes(Vec::get(from)?),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items() {
        let big = BigInt::parse("-123456789012345678901234567890").unwrap();
        let l = vec![
            Item::Undefined, Item::Null, Item::Bool(true), Item::Bool(false), Item::Num(-0.5), Item::Latin([b'a', 0xe9].into()),
            Item::Text([0xd800, 0x263a].into()), Item::Big(big), Item::Bytes(vec![1, 2]),
        ];
        assert_eq!(unpack::<Vec<Item>>(&pack(&l)), Some(l));
    }
}
