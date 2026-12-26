use super::*;
use crate::rtp::Format;
use std::sync::mpsc::Receiver;
use std::time::Duration;

fn peer() -> (Peer, Receiver<News>) {
    let (tx, rx) = channel();
    let tx = std::sync::Mutex::new(tx);
    let tell: Tell = Arc::new(move |_, n| drop(tx.lock().unwrap().send(n)));
    (Peer::new(tell), rx)
}
fn wait<T>(rx: &Receiver<News>, mut f: impl FnMut(News) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let n = rx.recv_timeout(end.saturating_duration_since(Instant::now())).expect("no news");
        if let Some(t) = f(n) {
            return t;
        }
    }
}

#[test]
fn md5_is_right() {
    let hex: String = md5::md5(b"message digest").iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, "f96b697d7cb7938d525a2f31aaf161d0");
}

#[test]
fn formats_survive_packets() {
    let long: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8 | 1).collect();
    let mut h264 = vec![0, 0, 0, 1, 0x67, 1, 2, 3, 0, 0, 0, 1, 0x68, 9, 0, 0, 0, 1, 0x65];
    h264.extend(&long);
    let mut av1 = vec![0x12, 0, 0x0a, 3, 1, 2, 3, 0x32];
    rtp_groups(long.len(), &mut av1);
    av1.extend(&long);
    let mut vp8 = vec![0, 0, 0, 0x9d, 1, 0x2a, 64, 0, 48, 0];
    vp8.extend(&long);
    for (format, data) in [(Format::H264, h264), (Format::Av1, av1), (Format::Vp8, vp8), (Format::Vp9, long.clone())] {
        let at = rtp::Place { picture: 7, key: true, width: 64, height: 48 };
        let parts = rtp::split(format, &data, at);
        assert!(parts.len() > 3 && parts.iter().all(|p| p.len() < 1200));
        assert!(rtp::begins(format, &parts[0]));
        let joined = rtp::join(format, &parts.iter().map(|p| &p[..]).collect::<Vec<_>>()).unwrap();
        assert_eq!(joined.data, data, "{format:?}");
        assert!(joined.key, "{format:?}");
    }
}
fn rtp_groups(mut v: usize, out: &mut Vec<u8>) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

#[test]
fn reports_survive() {
    let b = rtcp::Block { ssrc: 5, fraction: 3, lost: -2, last: 70000, jitter: 9, report: 1, since: 2 };
    let all = vec![
        rtcp::Packet::Sender { ssrc: 1, clock: 1 << 40, time: 3, packets: 4, bytes: 5, blocks: vec![b] },
        rtcp::Packet::Names(vec![(1, "abc".into())]),
        rtcp::Packet::Missing { from: 1, ssrc: 2, seqs: vec![10, 11, 26, 40] },
        rtcp::Packet::Picture { from: 1, ssrc: 2 },
        rtcp::Packet::Room { from: 1, bits: 1 << 20, ssrcs: vec![2] },
        rtcp::Packet::Bye(vec![1]),
    ];
    assert_eq!(rtcp::read(&rtcp::write(&all)), all);
}

/// Two peers find each other, and send messages and media.
#[test]
fn two_peers() {
    let now = 1_700_000_000;
    let (a, from_a) = peer();
    let (b, from_b) = peer();
    let certs = [certificate::make(now, now + 86400 * 365).unwrap(), certificate::make(now, now + 86400 * 365).unwrap()];
    let print = |c: &Certificate| vec![("sha-256".to_string(), certificate::fingerprint("sha-256", &c.certificate).unwrap())];
    for (p, u, hide) in [(&a, "aaaa", true), (&b, "bbbb", false)] {
        p.tell(0, Do::Gather { ufrag: u.into(), password: format!("{u}-password-password"), servers: vec![], relay_only: false, hide });
    }
    a.tell(0, Do::Role(true));
    b.tell(0, Do::Role(true));
    a.tell(0, Do::Remote { ufrag: "bbbb".into(), password: "bbbb-password-password".into(), lite: false });
    b.tell(0, Do::Remote { ufrag: "aaaa".into(), password: "aaaa-password-password".into(), lite: false });
    a.tell(0, Do::Dtls { client: false, certificate: certs[0].clone(), prints: print(&certs[1]) });
    b.tell(0, Do::Dtls { client: true, certificate: certs[1].clone(), prints: print(&certs[0]) });
    for p in [&a, &b] {
        p.tell(0, Do::Sctp { ports: (5000, 5000), max: 262144 });
    }
    for (rx, to) in [(&from_a, &b), (&from_b, &a)] {
        wait(rx, |n| match n {
            News::Candidate(c, _) => {
                to.tell(0, Do::Candidate(c));
                None
            }
            News::Gathered => Some(to.tell(0, Do::NoMoreCandidates)),
            _ => None,
        });
    }
    for rx in [&from_a, &from_b] {
        wait(rx, |n| matches!(n, News::Data(Told::Open)).then_some(()));
    }
    a.tell(0, Do::Open(1, Channel { label: "x".into(), ..Channel::default() }));
    a.tell(0, Do::Say(1, true, b"hello".to_vec()));
    a.tell(0, Do::Say(1, false, vec![7; 200_000]));
    wait(&from_b, |n| matches!(n, News::Data(Told::Channel(1, c)) if c.label == "x").then_some(()));
    wait(&from_b, |n| matches!(n, News::Data(Told::Message(1, true, d)) if d == b"hello").then_some(()));
    wait(&from_b, |n| matches!(n, News::Data(Told::Message(1, false, d)) if d == vec![7; 200_000]).then_some(()));
    a.tell(0, Do::Shut(1));
    wait(&from_b, |n| matches!(n, News::Data(Told::Closed(1))).then_some(()));
    wait(&from_a, |n| matches!(n, News::Data(Told::Closed(1))).then_some(()));

    let coming = streams::Coming { format: Format::Vp8, clock: 90000 };
    b.tell(0, Do::Listen(vec![Ear { id: 3, mid: "0".into(), kinds: vec![(96, coming)], mid_extra: 1, nack: true, ..Ear::default() }]));
    let plan = streams::Plan { ssrc: 99, kind: 96, format: Format::Vp8, clock: 90000, again: None, extras: vec![(1, b"0".to_vec())], level: 0, name: "n".into() };
    a.tell(0, Do::Stream(Box::new(plan)));
    let mut data = vec![0, 0, 0, 0x9d, 1, 0x2a, 64, 0, 48, 0];
    data.extend(vec![5; 9000]);
    a.tell(0, Do::Frame(99, Box::new(streams::Frame { data: data.clone(), time: 1, key: true, ..Default::default() })));
    let got = wait(&from_b, |n| if let News::Frame(3, g) = n { Some(g) } else { None });
    assert_eq!((got.data, got.width, got.height, got.key), (data, 64, 48, true));
}
