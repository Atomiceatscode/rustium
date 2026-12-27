use crate::*;

fn video(id: u32) -> Arc<Track> {
    Arc::new(Track { id, codec: Codec::H264, shape: Shape::Video { width: 16, height: 16 }, config: Vec::new(), turn: 0, aspect: 1.0 })
}
fn packet(t: &Arc<Track>, at: f64, key: bool) -> Packet {
    Packet { track: t.clone(), dts: at, pts: at, duration: 0.1, key, lock: None, alpha: None, data: [0u8; 10].into() }
}
fn packets(out: &[Item]) -> impl Iterator<Item = &Packet> {
    out.iter().filter_map(|i| if let crate::Item::Packet(p) = i { Some(p) } else { None })
}

#[test]
fn buffered_ranges() {
    let t = video(1);
    let mut b = Buffer::default();
    b.begin_group();
    (0..10).for_each(|i| b.insert(packet(&t, i as f64 * 0.1, i % 5 == 0)));
    assert_eq!(b.ranges().len(), 1);
    assert!((b.ranges()[0].1 - 1.0).abs() < 1e-6);
    b.begin_group();
    (30..35).for_each(|i| b.insert(packet(&t, i as f64 * 0.1, i == 30)));
    assert_eq!(b.ranges().len(), 2);
    // New frames replace old ones, and those that depended on them go too.
    b.begin_group();
    b.insert(packet(&t, 0.1, true));
    let r = b.ranges();
    assert!(r.len() == 3 && (r[0].1 - 0.2).abs() < 1e-6 && (r[1].0 - 0.5).abs() < 1e-6, "{r:?}");
    b.remove(3.1, 3.2);
    assert!((b.ranges().last().unwrap().1 - 3.1).abs() < 1e-6);
    assert_eq!(b.start_for(0.95), Some(500_000));
    assert_eq!(b.bytes, 10 * (2 + 5 + 1));
}

#[test]
fn wav_in_pieces() {
    let mut file = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data".to_vec();
    file.extend(4000u32.to_le_bytes());
    file.extend([0u8; 4000]);
    let (mut d, mut out) = (Demuxer::new(), Vec::new());
    file.chunks(77).for_each(|c| d.push(c, &mut out).unwrap());
    assert!(matches!(&out[0], Item::Start { duration: Some(d), .. } if *d == 0.25));
    let total: f64 = packets(&out).map(|p| p.duration).sum();
    assert!((total - 0.25).abs() < 1e-9);
}

fn mp4_box(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    [&(body.len() as u32 + 8).to_be_bytes()[..], kind, &body].concat()
}
fn long(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_be_bytes()).collect()
}

#[test]
fn mp4_with_and_without_fragments() {
    let entry = mp4_box(b"avc1", &[&[0; 24], &[0, 16, 0, 8], &[0; 50], &mp4_box(b"avcC", &[&[1, 66, 0, 10, 255]])]);
    let file = |tables: &[Vec<u8>], extra: &[u8]| {
        let stsd = mp4_box(b"stsd", &[&long(&[0, 1]), &entry]);
        let stbl = mp4_box(b"stbl", &[&stsd, &tables.concat()]);
        let parts = [
            mp4_box(b"mdhd", &[&long(&[0, 0, 0, 100, 0, 0])]),
            mp4_box(b"hdlr", &[&long(&[0, 0]), b"vide", &[0; 13]]),
            mp4_box(b"minf", &[&stbl]),
        ];
        let mdia = mp4_box(b"mdia", &[&parts.concat()]);
        let trak = mp4_box(b"trak", &[&mp4_box(b"tkhd", &[&long(&[0, 0, 0, 1]), &[0; 68]]), &mdia]);
        let mvhd = mp4_box(b"mvhd", &[&long(&[0, 0, 0, 1000, 500]), &[0; 80]]);
        [mp4_box(b"ftyp", &[b"isom\0\0\0\0"]), mp4_box(b"moov", &[&mvhd, &trak, extra])].concat()
    };
    let tables = |offset: u32| {
        [
            mp4_box(b"stts", &[&long(&[0, 1, 3, 10])]),
            mp4_box(b"stss", &[&long(&[0, 1, 1])]),
            mp4_box(b"stsz", &[&long(&[0, 0, 3, 1, 2, 3])]),
            // Two samples in the first piece and one in the second.
            mp4_box(b"stsc", &[&long(&[0, 2, 1, 2, 1, 2, 1, 1])]),
            mp4_box(b"stco", &[&long(&[0, 2, offset, offset + 3])]),
        ]
    };
    let size = file(&tables(0), &[]).len() as u32;
    let mut whole = file(&tables(size + 8), &[]);
    whole.extend(mp4_box(b"mdat", &[b"abbccc"]));
    let trex = mp4_box(b"mvex", &[&mp4_box(b"trex", &[&long(&[0, 1, 1, 10, 0, 0])])]);
    let mut parts = file(&[], &trex);
    let moof = |offset: u32| {
        let trun = mp4_box(b"trun", &[&long(&[0x201, 3, offset, 1, 2, 3])]);
        let tfdt = mp4_box(b"tfdt", &[&long(&[0, 200])]);
        mp4_box(b"moof", &[&mp4_box(b"traf", &[&mp4_box(b"tfhd", &[&long(&[0x20000, 1])]), &tfdt, &trun])])
    };
    let size = moof(0).len() as u32;
    parts.extend(moof(size + 8));
    parts.extend(mp4_box(b"mdat", &[b"abbccc"]));
    for (file, begin) in [(whole, 0.0), (parts, 2.0)] {
        for step in [7, 100_000] {
            let (mut d, mut out) = (Demuxer::new(), Vec::new());
            file.chunks(step).for_each(|c| d.push(c, &mut out).unwrap());
            let got: Vec<(f64, &[u8])> = packets(&out).map(|p| (p.pts, &*p.data)).collect();
            assert_eq!(got, [(begin, &b"a"[..]), (begin + 0.1, b"bb"), (begin + 0.2, b"ccc")]);
            assert!(matches!(&out[0], Item::Start { tracks, .. } if tracks[0].shape == Shape::Video { width: 16, height: 8 }));
        }
    }
}

#[test]
fn webm_blocks() {
    let el = |id: &[u8], body: &[u8]| [id, &[0x80 | body.len() as u8], body].concat();
    let head = [&b"OpusHead\x01\x02"[..], &[0x38, 1, 0x80, 0xbb, 0, 0, 0, 0, 0]].concat();
    let audio = [el(&[0xb5], &48000f32.to_be_bytes()), el(&[0x9f], &[2])].concat();
    let entry = [el(&[0xd7], &[1]), el(&[0x86], b"A_OPUS"), el(&[0x63, 0xa2], &head), el(&[0xe1], &audio)].concat();
    let mut file = el(&[0x1a, 0x45, 0xdf, 0xa3], &[]);
    file.extend([0x18, 0x53, 0x80, 0x67, 0x01, 255, 255, 255, 255, 255, 255, 255]);
    file.extend(el(&[0x16, 0x54, 0xae, 0x6b], &el(&[0xae], &entry)));
    // The first byte of each frame says 20 ms.
    for time in [0u8, 20] {
        file.extend([0x1f, 0x43, 0xb6, 0x75, 0xff]);
        file.extend(el(&[0xe7], &[time]));
        file.extend(el(&[0xa3], &[0x81, 0, 0, 0x80, 0x08, time]));
    }
    file.extend([0xec, 0x80]);
    let (mut d, mut out) = (Demuxer::new(), Vec::new());
    file.chunks(5).for_each(|c| d.push(c, &mut out).unwrap());
    let times: Vec<(f64, f64)> = packets(&out).map(|p| (p.pts, p.duration)).collect();
    assert_eq!(times, [(0.0, 0.02), (0.02, 0.02)]);
}

#[test]
fn types() {
    let (t, c) = split_type("Video/MP4; codecs=\"avc1.42E01E, mp4a.40.2\"");
    assert_eq!((t.as_str(), c.unwrap().len()), ("video/mp4", 2));
    assert_eq!(can_play("video/mp4", false), Support::Maybe);
    assert_eq!(can_play("text/html", false), Support::No);
    assert_eq!(can_play("video/mp4; codecs=\"nothing\"", false), Support::No);
    assert_eq!(can_play("audio/wav; codecs=1", false), Support::Probably);
}

/// Junk must neither crash nor run on for ever.
#[test]
fn junk() {
    let mut seed = 1u32;
    for head in [&b"\0\0\0\x18ftypisom"[..], b"\x1a\x45\xdf\xa3\x80\x18\x53\x80\x67\xff", b"ID3", b"RIFF\0\0\0\0WAVEfmt "] {
        for _ in 0..200 {
            let mut file = head.to_vec();
            file.extend((0..500).map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                if seed >> 20 & 3 == 0 { 0 } else { (seed >> 16) as u8 }
            }));
            let (mut d, mut out) = (Demuxer::new(), Vec::new());
            for c in file.chunks(50) {
                if d.push(c, &mut out).is_err() {
                    break;
                }
            }
        }
    }
}

#[test]
fn ogg_pages() {
    let page = |flags: u8, end: u64, sizes: &[u8], body: &[u8]| {
        [&b"OggS\0"[..], &[flags], &end.to_le_bytes(), &7u32.to_le_bytes(), &[0; 8], &[sizes.len() as u8], sizes, body].concat()
    };
    let head = [&b"OpusHead\x01\x02"[..], &[0x38, 1, 0x80, 0xbb, 0, 0, 0, 0, 0]].concat();
    // A packet of 20 ms that goes on in a second page, and one that is cut.
    let long = [&[0x98u8][..], &[1; 299]].concat();
    let file = [
        page(2, 0, &[19], &head),
        page(0, 0, &[8], b"OpusTags"),
        page(0, u64::MAX, &[255], &long[..255]),
        page(5, 1440, &[45, 2], &[&long[255..], &[0x98, 1]].concat()),
    ];
    let (mut d, mut out) = (Demuxer::new(), Vec::new());
    file.concat().chunks(50).for_each(|c| d.push(c, &mut out).unwrap());
    assert!(matches!(&out[0], Item::Start { tracks, .. } if tracks[0].shape == Shape::Audio { rate: 48000, channels: 2 }));
    let got: Vec<_> = packets(&out).map(|p| (p.pts, (p.duration * 1000.0).round(), p.data.len())).collect();
    assert_eq!(got, [(0.0, 20.0, 300), (0.02, 10.0, 2)]);
}

/// What is recorded can be read again.
#[test]
fn recordings_can_be_read() {
    use crate::{Codec, Container, News, Plan, Recorder};
    for container in [Container::Webm, Container::Matroska] {
        let (tell, news) = std::sync::mpsc::channel();
        let plan = Plan {
            container,
            video: Some(Codec::Vp8),
            audio: Some(Codec::Opus),
            channels: 2,
            video_rate: 500_000,
            audio_rate: 64_000,
            constant: false,
            key_time: None,
            key_count: None,
        };
        let mut n = 0;
        let source = move |out: &mut Vec<f32>| {
            out.extend((n..n + 960).flat_map(|i| [(i as f32 * 0.05).sin() * 0.5; 2]));
            n += 960;
        };
        let r = Recorder::new(plan, Some(Box::new(source)), move |n| drop(tell.send(n))).unwrap();
        for i in 0..5u8 {
            r.picture(std::sync::Arc::new(rustium_paint::Bitmap::from_rgba(64, 48, &[i * 40, 0, 200, 255].repeat(64 * 48))));
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        r.stop();
        let mut bytes = Vec::new();
        loop {
            match news.recv_timeout(std::time::Duration::from_secs(20)).unwrap() {
                News::Bytes(b) => bytes.extend(b),
                News::Done => break,
                News::Failed => panic!("the recording failed"),
                News::Flushed(_) => {}
            }
        }
        assert!(bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]));
        let s = crate::decode_all(&bytes).expect("no sound");
        let loudest = s.samples.iter().fold(0.0f32, |a, b| a.max(b.abs()));
        assert!((0.4..0.6).contains(&loudest), "{loudest}");
    }
}
