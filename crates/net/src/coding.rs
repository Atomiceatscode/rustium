//! Packing and unpacking of data that comes in pieces: for bodies that are
//! passed on while they load, and for the Compression Streams API.

use crate::zstd::Zstd;
use brotli::enc::StandardAlloc;
use brotli::{BrotliDecompressStream, BrotliResult, BrotliState};
use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
use flate2::{Compression, Crc, Decompress, FlushDecompress, Status};
use std::io::Write;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Deflate,
    DeflateRaw,
    Gzip,
    Brotli,
    /// Only for unpacking.
    Zstd,
}

impl Format {
    /// By the name that scripts use.
    pub fn named(s: &str) -> Option<Format> {
        Some(match s {
            "deflate" => Format::Deflate,
            "deflate-raw" => Format::DeflateRaw,
            "gzip" => Format::Gzip,
            "brotli" => Format::Brotli,
            _ => return None,
        })
    }
}

const PIECE: usize = 64 * 1024;
/// No single piece of input may grow beyond this.
const MOST: usize = 1 << 30;

pub enum Packer {
    Zlib(ZlibEncoder<Vec<u8>>),
    Raw(DeflateEncoder<Vec<u8>>),
    Gzip(GzEncoder<Vec<u8>>),
    /// `None` once finished.
    Brotli(Option<Box<brotli::CompressorWriter<Vec<u8>>>>),
}

impl Packer {
    pub fn new(f: Format) -> Packer {
        let level = Compression::default();
        match f {
            Format::Deflate => Packer::Zlib(ZlibEncoder::new(Vec::new(), level)),
            Format::DeflateRaw => Packer::Raw(DeflateEncoder::new(Vec::new(), level)),
            Format::Gzip => Packer::Gzip(GzEncoder::new(Vec::new(), level)),
            Format::Brotli | Format::Zstd => Packer::Brotli(Some(Box::new(brotli::CompressorWriter::new(Vec::new(), PIECE, 5, 22)))),
        }
    }
    /// Takes input, and gives the output that is ready.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        // Writing to memory does not fail.
        let (_, out) = match self {
            Packer::Zlib(w) => (w.write_all(bytes), w.get_mut()),
            Packer::Raw(w) => (w.write_all(bytes), w.get_mut()),
            Packer::Gzip(w) => (w.write_all(bytes), w.get_mut()),
            Packer::Brotli(Some(w)) => (w.write_all(bytes), w.get_mut()),
            Packer::Brotli(None) => return Vec::new(),
        };
        std::mem::take(out)
    }
    /// The rest of the output.
    pub fn finish(&mut self) -> Vec<u8> {
        let (_, out) = match self {
            Packer::Zlib(w) => (w.try_finish(), w.get_mut()),
            Packer::Raw(w) => (w.try_finish(), w.get_mut()),
            Packer::Gzip(w) => (w.try_finish(), w.get_mut()),
            Packer::Brotli(w) => return w.take().map_or(Vec::new(), |w| w.into_inner()),
        };
        std::mem::take(out)
    }
}

/// The data is not what the format allows.
#[derive(Debug, PartialEq)]
pub struct Broken;

type Brotli = BrotliState<StandardAlloc, StandardAlloc, StandardAlloc>;

enum Kind {
    Zip(Decompress),
    /// What has come of the header, or of the end after the data. With the
    /// checksum and length of the output.
    Gzip { d: Decompress, part: Vec<u8>, inside: bool, sum: Crc },
    Brotli(Box<Brotli>),
    Zstd(Box<Zstd>),
}

pub struct Unpacker {
    kind: Kind,
    done: bool,
    /// Servers may send several gzip files in a row, or junk at the end.
    lenient: bool,
}

impl Unpacker {
    pub fn new(f: Format, lenient: bool) -> Unpacker {
        let kind = match f {
            Format::Deflate => Kind::Zip(Decompress::new(true)),
            Format::DeflateRaw => Kind::Zip(Decompress::new(false)),
            Format::Gzip => Kind::Gzip { d: Decompress::new(false), part: Vec::new(), inside: false, sum: Crc::new() },
            Format::Brotli => {
                let a = StandardAlloc::default;
                Kind::Brotli(Box::new(BrotliState::new(a(), a(), a())))
            }
            Format::Zstd => Kind::Zstd(Box::new(Zstd::new(Vec::new()))),
        };
        Unpacker { kind, done: false, lenient }
    }
    /// Whether the data was complete.
    pub fn is_done(&self) -> bool {
        if let Kind::Zstd(z) = &self.kind { z.is_done() } else { self.done }
    }

    /// Takes input and adds the output that is ready, in pieces. Those are
    /// good even if the input turns out to be broken.
    pub fn push(&mut self, mut bytes: &[u8], out: &mut Vec<Vec<u8>>) -> Result<(), Broken> {
        while !bytes.is_empty() {
            if self.done {
                match &mut self.kind {
                    Kind::Gzip { d, part, inside, sum } if self.lenient && bytes[0] == 0x1f => {
                        d.reset(false);
                        (*inside, self.done) = (false, false);
                        part.clear();
                        sum.reset();
                    }
                    _ => return if self.lenient { Ok(()) } else { Err(Broken) },
                }
            }
            let n = self.step(bytes, out)?;
            bytes = &bytes[n..];
        }
        Ok(())
    }

    fn step(&mut self, bytes: &[u8], out: &mut Vec<Vec<u8>>) -> Result<usize, Broken> {
        match &mut self.kind {
            Kind::Zip(d) => {
                let (n, end) = inflate(d, bytes, out)?;
                self.done = end;
                Ok(n)
            }
            Kind::Gzip { d, part, inside: true, sum } => {
                let from = out.len();
                let (n, end) = inflate(d, bytes, out)?;
                out[from..].iter().for_each(|p| sum.update(p));
                if end {
                    // Eight bytes follow, which are checked below.
                    *part = vec![0];
                    if let Kind::Gzip { inside, .. } = &mut self.kind {
                        *inside = false;
                    }
                }
                Ok(n)
            }
            Kind::Gzip { part, sum, .. } if part.first() == Some(&0) => {
                let n = bytes.len().min(9 - part.len());
                part.extend_from_slice(&bytes[..n]);
                if part.len() == 9 {
                    let word = |i: usize| u32::from_le_bytes([part[i], part[i + 1], part[i + 2], part[i + 3]]);
                    if (word(1), word(5)) != (sum.sum(), sum.amount()) {
                        return Err(Broken);
                    }
                    self.done = true;
                }
                Ok(n)
            }
            Kind::Gzip { part, inside, .. } => {
                let before = part.len();
                part.extend_from_slice(bytes);
                Ok(match gzip_header(part)? {
                    Some(n) => {
                        *inside = true;
                        n - before
                    }
                    None => bytes.len(),
                })
            }
            Kind::Zstd(z) => {
                z.push(bytes, out).map_err(|_| Broken)?;
                Ok(bytes.len())
            }
            Kind::Brotli(s) => {
                let (mut left, mut at, mut size, mut total) = (bytes.len(), 0, 0, 0);
                loop {
                    let mut buf = vec![0; PIECE];
                    let (mut room, mut end) = (PIECE, 0);
                    let r = BrotliDecompressStream(&mut left, &mut at, bytes, &mut room, &mut end, &mut buf, &mut total, s);
                    buf.truncate(end);
                    size += end;
                    if end > 0 {
                        out.push(buf);
                    }
                    match r {
                        BrotliResult::ResultSuccess => {
                            self.done = true;
                            return Ok(at);
                        }
                        BrotliResult::NeedsMoreInput => return Ok(bytes.len()),
                        BrotliResult::NeedsMoreOutput if size < MOST => {}
                        _ => return Err(Broken),
                    }
                }
            }
        }
    }
}

/// How much was read, and whether that was the end.
fn inflate(d: &mut Decompress, bytes: &[u8], out: &mut Vec<Vec<u8>>) -> Result<(usize, bool), Broken> {
    let (mut at, mut size) = (0, 0);
    loop {
        let mut buf = Vec::with_capacity(PIECE);
        let before = d.total_in();
        let r = d.decompress_vec(&bytes[at..], &mut buf, FlushDecompress::None);
        let read = (d.total_in() - before) as usize;
        let (n, full) = (buf.len(), buf.len() == buf.capacity());
        (at, size) = (at + read, size + n);
        if n > 0 {
            buf.shrink_to_fit();
            out.push(buf);
        }
        match r {
            Ok(Status::StreamEnd) => return Ok((at, true)),
            Err(_) => return Err(Broken),
            Ok(_) if size > MOST => return Err(Broken),
            Ok(_) if read == 0 && n == 0 || at == bytes.len() && !full => return Ok((bytes.len(), false)),
            Ok(_) => {}
        }
    }
}

/// The length of a header (RFC 1952 §2.3) if all of it is there.
fn gzip_header(b: &[u8]) -> Result<Option<usize>, Broken> {
    let start = [0x1f, 0x8b, 8];
    if b.iter().zip(start).any(|(&x, y)| x != y) || b.get(3).is_some_and(|f| f & 0xe0 != 0) {
        return Err(Broken);
    }
    if b.len() < 10 {
        return Ok(None);
    }
    let (flags, mut at) = (b[3], 10);
    if flags & 4 != 0 {
        let Some(n) = b.get(at..at + 2) else { return Ok(None) };
        at += 2 + u16::from_le_bytes([n[0], n[1]]) as usize;
    }
    // A name and a comment, each up to a zero.
    for bit in [8, 16] {
        if flags & bit != 0 {
            let Some(n) = b.get(at..).and_then(|b| b.iter().position(|&x| x == 0)) else { return Ok(None) };
            at += n + 1;
        }
    }
    if flags & 2 != 0 {
        let Some(n) = b.get(at..at + 2) else { return Ok(None) };
        let mut sum = Crc::new();
        sum.update(&b[..at]);
        if sum.sum() as u16 != u16::from_le_bytes([n[0], n[1]]) {
            return Err(Broken);
        }
        at += 2;
    }
    Ok((at <= b.len()).then_some(at))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Format; 4] = [Format::Deflate, Format::DeflateRaw, Format::Gzip, Format::Brotli];

    fn unpack(f: Format, bytes: &[u8], step: usize, lenient: bool) -> (Vec<u8>, bool) {
        let (mut u, mut out) = (Unpacker::new(f, lenient), Vec::new());
        let ok = bytes.chunks(step).all(|c| u.push(c, &mut out).is_ok());
        (out.concat(), ok && u.is_done())
    }

    #[test]
    fn pieces_of_any_size() {
        let text: Vec<u8> = (0..200_000u32).map(|i| (i * i >> 7) as u8).collect();
        for f in ALL {
            let mut p = Packer::new(f);
            let mut packed: Vec<u8> = text.chunks(70_000).flat_map(|c| p.push(c)).collect();
            packed.extend(p.finish());
            for step in [1, 7, 1000, 1 << 20] {
                assert!(unpack(f, &packed, step, false) == (text.clone(), true), "{f:?} {step}");
            }
            assert!(!unpack(f, &packed[..packed.len() - 1], 100, false).1, "{f:?} cut off");
            packed.push(0);
            assert_eq!(unpack(f, &packed, 100, false), (text.clone(), false), "{f:?} with junk");
            assert_eq!(unpack(f, &packed, 100, true), (text.clone(), true), "{f:?} with ignored junk");
        }
    }

    #[test]
    fn gzip_headers_and_members() {
        let mut head = vec![0x1f, 0x8b, 8, 4 | 8 | 16, 0, 0, 0, 0, 0, 3, 2, 0, 1, 2];
        head.extend(b"name\0comment\0");
        assert_eq!(gzip_header(&head), Ok(Some(head.len())));
        assert!((0..head.len()).all(|n| gzip_header(&head[..n]) == Ok(None)));
        assert_eq!(gzip_header(&[0x1f, 0x8c]), Err(Broken));
        let mut twice = Vec::new();
        for s in ["one ", "two"] {
            let mut p = Packer::new(Format::Gzip);
            twice.extend(p.push(s.as_bytes()));
            twice.extend(p.finish());
        }
        assert_eq!(unpack(Format::Gzip, &twice, 3, true), (b"one two".to_vec(), true));
        assert!(!unpack(Format::Gzip, &twice, 3, false).1);
    }
}
