//! Reports about media streams, and wishes of those who get them (RTCP, RFC
//! 3550, RFC 4585, RFC 5104).

/// What one side says about a stream that it gets.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Block {
    pub ssrc: u32,
    /// The part of the packets that was lost lately, of 256.
    pub fraction: u8,
    pub lost: i32,
    pub last: u32,
    pub jitter: u32,
    /// Which report of the sender came last, and how long ago.
    pub report: u32,
    pub since: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Packet {
    /// A sender's clock (64 bits of NTP time) and place, and how much it has
    /// sent.
    Sender { ssrc: u32, clock: u64, time: u32, packets: u32, bytes: u32, blocks: Vec<Block> },
    Receiver { ssrc: u32, blocks: Vec<Block> },
    Names(Vec<(u32, String)>),
    Bye(Vec<u32>),
    /// These packets are missing.
    Missing { from: u32, ssrc: u32, seqs: Vec<u16> },
    /// A picture that needs no others is wanted.
    Picture { from: u32, ssrc: u32 },
    /// How many bits a second there is room for.
    Room { from: u32, bits: u64, ssrcs: Vec<u32> },
}

pub fn is_rtcp(p: &[u8]) -> bool {
    p.len() >= 8 && p[0] >> 6 == 2 && (192..=223).contains(&p[1])
}

fn head(out: &mut Vec<u8>, count: u8, kind: u8, body: &[u8]) {
    let n = body.len().div_ceil(4);
    out.extend([0x80 | count, kind]);
    out.extend((n as u16).to_be_bytes());
    out.extend(body);
    out.resize(out.len() + n * 4 - body.len(), 0);
}
fn blocks(body: &mut Vec<u8>, all: &[Block]) {
    for b in all {
        body.extend(b.ssrc.to_be_bytes());
        body.extend(((b.fraction as u32) << 24 | b.lost.clamp(-0x80_0000, 0x7f_ffff) as u32 & 0xff_ffff).to_be_bytes());
        for w in [b.last, b.jitter, b.report, b.since] {
            body.extend(w.to_be_bytes());
        }
    }
}

pub fn write(packets: &[Packet]) -> Vec<u8> {
    let mut out = Vec::new();
    for p in packets {
        let mut b = Vec::new();
        let words = |b: &mut Vec<u8>, w: &[u32]| w.iter().for_each(|w| b.extend(w.to_be_bytes()));
        match p {
            Packet::Sender { ssrc, clock, time, packets, bytes, blocks: list } => {
                words(&mut b, &[*ssrc, (clock >> 32) as u32, *clock as u32, *time, *packets, *bytes]);
                blocks(&mut b, &list[..list.len().min(31)]);
                head(&mut out, list.len().min(31) as u8, 200, &b);
            }
            Packet::Receiver { ssrc, blocks: list } => {
                words(&mut b, &[*ssrc]);
                blocks(&mut b, &list[..list.len().min(31)]);
                head(&mut out, list.len().min(31) as u8, 201, &b);
            }
            Packet::Names(list) => {
                for (ssrc, name) in list {
                    words(&mut b, &[*ssrc]);
                    b.extend([1, name.len() as u8]);
                    b.extend(name.as_bytes());
                    b.push(0);
                    b.resize(b.len().next_multiple_of(4), 0);
                }
                head(&mut out, list.len() as u8, 202, &b);
            }
            Packet::Bye(list) => {
                words(&mut b, list);
                head(&mut out, list.len() as u8, 203, &b);
            }
            Packet::Missing { from, ssrc, seqs } => {
                words(&mut b, &[*from, *ssrc]);
                let mut i = 0;
                while i < seqs.len() {
                    let (first, mut more) = (seqs[i], 0u16);
                    i += 1;
                    while let Some(d) = seqs.get(i).map(|s| s.wrapping_sub(first)).filter(|d| (1..=16).contains(d)) {
                        more |= 1 << (d - 1);
                        i += 1;
                    }
                    words(&mut b, &[(first as u32) << 16 | more as u32]);
                }
                head(&mut out, 1, 205, &b);
            }
            Packet::Picture { from, ssrc } => {
                words(&mut b, &[*from, *ssrc]);
                head(&mut out, 1, 206, &b);
            }
            Packet::Room { from, bits, ssrcs } => {
                words(&mut b, &[*from, 0]);
                b.extend(b"REMB");
                let shift = (64 - bits.leading_zeros()).saturating_sub(18);
                words(&mut b, &[(ssrcs.len() as u32) << 24 | shift << 18 | (bits >> shift) as u32]);
                words(&mut b, ssrcs);
                head(&mut out, 15, 206, &b);
            }
        }
    }
    out
}

pub fn read(mut p: &[u8]) -> Vec<Packet> {
    let mut out = Vec::new();
    while p.len() >= 4 && p[0] >> 6 == 2 {
        let n = u16::from_be_bytes([p[2], p[3]]) as usize * 4 + 4;
        let Some(all) = p.get(..n) else { break };
        read_one(all, &mut out);
        p = &p[n..];
    }
    out
}
fn read_one(p: &[u8], out: &mut Vec<Packet>) -> Option<()> {
    let count = (p[0] & 0x1f) as usize;
    let word = |i: usize| Some(u32::from_be_bytes(p.get(4 + i * 4..8 + i * 4)?.try_into().ok()?));
    let list = |mut at: usize| {
        let mut all = Vec::new();
        for _ in 0..count {
            let Some(last) = word(at + 5) else { break };
            let w = |i: usize| word(at + i).unwrap_or(0);
            let lost = ((w(1) << 8) as i32) >> 8;
            all.push(Block { ssrc: w(0), fraction: (w(1) >> 24) as u8, lost, last: w(2), jitter: w(3), report: w(4), since: last });
            at += 6;
        }
        all
    };
    match (p[1], count) {
        (200, _) => {
            let clock = (word(1)? as u64) << 32 | word(2)? as u64;
            out.push(Packet::Sender { ssrc: word(0)?, clock, time: word(3)?, packets: word(4)?, bytes: word(5)?, blocks: list(6) });
        }
        (201, _) => out.push(Packet::Receiver { ssrc: word(0)?, blocks: list(1) }),
        (202, _) => {
            let (mut at, mut names) = (4, Vec::new());
            for _ in 0..count {
                let ssrc = u32::from_be_bytes(p.get(at..at + 4)?.try_into().ok()?);
                at += 4;
                while *p.get(at)? != 0 {
                    let n = *p.get(at + 1)? as usize;
                    if p[at] == 1 {
                        names.push((ssrc, String::from_utf8_lossy(p.get(at + 2..at + 2 + n)?).into_owned()));
                    }
                    at += 2 + n;
                }
                at = (at + 1).next_multiple_of(4);
            }
            out.push(Packet::Names(names));
        }
        (203, _) => out.push(Packet::Bye((0..count).map_while(word).collect())),
        (205, 1) => {
            let mut seqs = Vec::new();
            for w in (2..).map_while(word) {
                let first = (w >> 16) as u16;
                seqs.push(first);
                seqs.extend((0..16).filter(|i| w >> i & 1 == 1).map(|i| first.wrapping_add(i + 1)));
            }
            out.push(Packet::Missing { from: word(0)?, ssrc: word(1)?, seqs });
        }
        (206, 1) => out.push(Packet::Picture { from: word(0)?, ssrc: word(1)? }),
        // The full request (FIR) says the same for all who are named.
        (206, 4) => out.extend((2..).step_by(2).map_while(word).map(|ssrc| Packet::Picture { from: word(0).unwrap_or(0), ssrc })),
        (206, 15) if p.get(12..16) == Some(b"REMB") => {
            let w = word(3)?;
            let bits = ((w & 0x3_ffff) as u64) << (w >> 18 & 0x3f);
            out.push(Packet::Room { from: word(0)?, bits, ssrcs: (4..).map_while(word).collect() });
        }
        _ => {}
    }
    Some(())
}
