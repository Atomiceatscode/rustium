//! Turning things into bytes and back, for the way between two processes.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

pub trait Pack: Sized {
    fn put(&self, out: &mut Vec<u8>);
    /// `None` if the bytes make no sense: the other side may be up to no good.
    fn get(from: &mut &[u8]) -> Option<Self>;
    fn put_all(all: &[Self], out: &mut Vec<u8>) {
        for v in all {
            v.put(out);
        }
    }
    fn get_all(from: &mut &[u8], n: usize) -> Option<Vec<Self>> {
        // Not believed before there is something to show for it.
        let mut all = Vec::with_capacity(n.min(1024));
        for _ in 0..n {
            all.push(Self::get(from)?);
        }
        Some(all)
    }
}
pub fn pack<T: Pack>(v: &T) -> Vec<u8> {
    let mut out = Vec::new();
    v.put(&mut out);
    out
}
pub fn unpack<T: Pack>(mut b: &[u8]) -> Option<T> {
    T::get(&mut b)
}

macro_rules! numbers {
    ($($t:ty)*) => { $(impl Pack for $t {
        fn put(&self, out: &mut Vec<u8>) {
            out.extend_from_slice(&self.to_le_bytes());
        }
        fn get(from: &mut &[u8]) -> Option<Self> {
            let (b, rest) = from.split_first_chunk()?;
            *from = rest;
            Some(Self::from_le_bytes(*b))
        }
    })* };
}
numbers!(u16 u32 u64 u128 i32 i64 f32 f64);
impl Pack for i16 {
    fn put(&self, out: &mut Vec<u8>) {
        (*self as u16).put(out);
    }
    fn get(from: &mut &[u8]) -> Option<i16> {
        u16::get(from).map(|v| v as i16)
    }
}
impl Pack for u8 {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(*self);
    }
    fn get(from: &mut &[u8]) -> Option<u8> {
        from.split_off_first().copied()
    }
    fn put_all(all: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(all);
    }
    fn get_all(from: &mut &[u8], n: usize) -> Option<Vec<u8>> {
        from.split_off(..n).map(<[u8]>::to_vec)
    }
}
impl Pack for usize {
    fn put(&self, out: &mut Vec<u8>) {
        (*self as u64).put(out);
    }
    fn get(from: &mut &[u8]) -> Option<usize> {
        u64::get(from)?.try_into().ok()
    }
}
impl Pack for bool {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn get(from: &mut &[u8]) -> Option<bool> {
        Some(u8::get(from)? != 0)
    }
}
impl Pack for () {
    fn put(&self, _: &mut Vec<u8>) {}
    fn get(_: &mut &[u8]) -> Option<()> {
        Some(())
    }
}
impl<T: Pack> Pack for Vec<T> {
    fn put(&self, out: &mut Vec<u8>) {
        self.len().put(out);
        T::put_all(self, out);
    }
    fn get(from: &mut &[u8]) -> Option<Vec<T>> {
        let n = usize::get(from)?;
        T::get_all(from, n)
    }
}
impl<T: Pack, const N: usize> Pack for [T; N] {
    fn put(&self, out: &mut Vec<u8>) {
        T::put_all(self, out);
    }
    fn get(from: &mut &[u8]) -> Option<[T; N]> {
        T::get_all(from, N)?.try_into().ok()
    }
}
impl Pack for String {
    fn put(&self, out: &mut Vec<u8>) {
        self.len().put(out);
        out.extend_from_slice(self.as_bytes());
    }
    fn get(from: &mut &[u8]) -> Option<String> {
        String::from_utf8(Vec::get(from)?).ok()
    }
}
impl Pack for char {
    fn put(&self, out: &mut Vec<u8>) {
        (*self as u32).put(out);
    }
    fn get(from: &mut &[u8]) -> Option<char> {
        char::from_u32(u32::get(from)?)
    }
}
impl<T: Pack> Pack for Option<T> {
    fn put(&self, out: &mut Vec<u8>) {
        self.is_some().put(out);
        if let Some(v) = self {
            v.put(out);
        }
    }
    fn get(from: &mut &[u8]) -> Option<Option<T>> {
        Some(if bool::get(from)? { Some(T::get(from)?) } else { None })
    }
}
impl<T: Pack, E: Pack> Pack for Result<T, E> {
    fn put(&self, out: &mut Vec<u8>) {
        self.is_ok().put(out);
        match self {
            Ok(v) => v.put(out),
            Err(e) => e.put(out),
        }
    }
    fn get(from: &mut &[u8]) -> Option<Result<T, E>> {
        Some(if bool::get(from)? { Ok(T::get(from)?) } else { Err(E::get(from)?) })
    }
}
impl<T: Pack> Pack for Box<T> {
    fn put(&self, out: &mut Vec<u8>) {
        (**self).put(out);
    }
    fn get(from: &mut &[u8]) -> Option<Box<T>> {
        T::get(from).map(Box::new)
    }
}
impl<T: Pack> Pack for Arc<T> {
    fn put(&self, out: &mut Vec<u8>) {
        (**self).put(out);
    }
    fn get(from: &mut &[u8]) -> Option<Arc<T>> {
        T::get(from).map(Arc::new)
    }
}
macro_rules! tuples {
    ($($($t:ident $n:tt),+;)*) => { $(impl<$($t: Pack),+> Pack for ($($t,)+) {
        fn put(&self, out: &mut Vec<u8>) {
            $(self.$n.put(out);)+
        }
        fn get(from: &mut &[u8]) -> Option<Self> {
            Some(($($t::get(from)?,)+))
        }
    })* };
}
tuples! { A 0; A 0, B 1; A 0, B 1, C 2; A 0, B 1, C 2, D 3; A 0, B 1, C 2, D 3, E 4; A 0, B 1, C 2, D 3, E 4, F 5; }

impl Pack for SocketAddr {
    fn put(&self, out: &mut Vec<u8>) {
        (self.ip(), self.port()).put(out);
    }
    fn get(from: &mut &[u8]) -> Option<SocketAddr> {
        <(IpAddr, u16)>::get(from).map(Into::into)
    }
}
impl Pack for IpAddr {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            IpAddr::V4(a) => (4u8, a.octets()).put(out),
            IpAddr::V6(a) => (6u8, a.octets()).put(out),
        }
    }
    fn get(from: &mut &[u8]) -> Option<IpAddr> {
        Some(if u8::get(from)? == 4 { <[u8; 4]>::get(from)?.into() } else { <[u8; 16]>::get(from)?.into() })
    }
}
/// As UTF-8: other names are rare enough to be left alone.
impl Pack for PathBuf {
    fn put(&self, out: &mut Vec<u8>) {
        self.to_string_lossy().into_owned().put(out);
    }
    fn get(from: &mut &[u8]) -> Option<PathBuf> {
        String::get(from).map(Into::into)
    }
}
impl Pack for Duration {
    fn put(&self, out: &mut Vec<u8>) {
        (self.as_nanos() as u64).put(out);
    }
    fn get(from: &mut &[u8]) -> Option<Duration> {
        u64::get(from).map(Duration::from_nanos)
    }
}
impl Pack for SystemTime {
    fn put(&self, out: &mut Vec<u8>) {
        match self.duration_since(SystemTime::UNIX_EPOCH) {
            Ok(d) => (true, d).put(out),
            Err(e) => (false, e.duration()).put(out),
        }
    }
    fn get(from: &mut &[u8]) -> Option<SystemTime> {
        let (after, d) = Pack::get(from)?;
        if after { SystemTime::UNIX_EPOCH.checked_add(d) } else { SystemTime::UNIX_EPOCH.checked_sub(d) }
    }
}
/// By a clock that all processes share.
impl Pack for Instant {
    fn put(&self, out: &mut Vec<u8>) {
        let (now, count) = clock();
        let away = match self.checked_duration_since(now) {
            Some(d) => d.as_nanos() as i64,
            None => -(now.duration_since(*self).as_nanos() as i64),
        };
        (count + away).put(out);
    }
    fn get(from: &mut &[u8]) -> Option<Instant> {
        let (now, count) = clock();
        let away = i64::get(from)?.checked_sub(count)?;
        let d = Duration::from_nanos(away.unsigned_abs());
        if away < 0 { now.checked_sub(d) } else { now.checked_add(d) }
    }
}
/// The same moment for this process and for all of them, in nanoseconds.
fn clock() -> (Instant, i64) {
    static BOTH: std::sync::OnceLock<(Instant, i64)> = std::sync::OnceLock::new();
    *BOTH.get_or_init(|| (Instant::now(), count()))
}
#[cfg(windows)]
fn count() -> i64 {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let (mut n, mut per) = (0, 1);
    // SAFETY: both only write to the number that they are given.
    let _ = unsafe { (QueryPerformanceFrequency(&mut per), QueryPerformanceCounter(&mut n)) };
    (n as i128 * 1_000_000_000 / per as i128) as i64
}
#[cfg(not(windows))]
fn count() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i64)
}

/// Has a struct packed field by field: `packs!(Name { a, b });`.
#[macro_export]
macro_rules! packs {
    ($($name:path { $($field:ident),* $(,)? })*) => { $(impl $crate::Pack for $name {
        fn put(&self, out: &mut Vec<u8>) {
            $($crate::Pack::put(&self.$field, out);)*
        }
        fn get(from: &mut &[u8]) -> Option<Self> {
            $(let $field = $crate::Pack::get(from)?;)*
            Some(Self { $($field),* })
        }
    })* };
}
/// Has the kinds of an enum without data packed: `names!(Name { A, B });`.
#[macro_export]
macro_rules! names {
    ($($name:path { $($kind:ident),* $(,)? })*) => { $(impl $crate::Pack for $name {
        fn put(&self, out: &mut Vec<u8>) {
            let all = [$(Self::$kind),*];
            out.push(all.iter().position(|k| std::mem::discriminant(k) == std::mem::discriminant(self)).unwrap_or(0) as u8);
        }
        fn get(from: &mut &[u8]) -> Option<Self> {
            let i: u8 = $crate::Pack::get(from)?;
            [$(Self::$kind),*].into_iter().nth(i as usize)
        }
    })* };
}
/// Has an enum packed whose kinds have data in brackets, which get names here:
/// `choices!(Name { A(x, y), B() });`.
#[macro_export]
macro_rules! choices {
    ($($name:ident { $($kind:ident($($field:ident),*)),* $(,)? })*) => { $(impl $crate::Pack for $name {
        #[allow(unused_assignments)]
        fn put(&self, out: &mut Vec<u8>) {
            let mut n = 0u8;
            $(if let $name::$kind($($field),*) = self {
                out.push(n);
                $($crate::Pack::put($field, out);)*
                return;
            }
            n += 1;)*
        }
        #[allow(unused_assignments)]
        fn get(from: &mut &[u8]) -> Option<Self> {
            let which: u8 = $crate::Pack::get(from)?;
            let mut n = 0u8;
            $(if which == n {
                $(let $field = $crate::Pack::get(from)?;)*
                return Some($name::$kind($($field),*));
            }
            n += 1;)*
            None
        }
    })* };
}
