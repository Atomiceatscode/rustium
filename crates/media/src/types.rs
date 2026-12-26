//! Which kinds of files can be played (RFC 6381 and RFC 4281).

use crate::{system, Codec};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Support {
    No,
    /// The container is known, but not what is in it.
    Maybe,
    Probably,
}

/// The type without its parameters, and the codecs in them.
pub fn split_type(t: &str) -> (String, Option<Vec<String>>) {
    let mut parts = Vec::new();
    let (mut quoted, mut from) = (false, 0);
    for (i, c) in t.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                parts.push(&t[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&t[from..]);
    let essence = parts[0].trim().to_ascii_lowercase();
    let codecs: Option<Vec<String>> = parts[1..].iter().find_map(|p| {
        let (name, value) = p.split_once('=')?;
        let value = value.trim().trim_matches('"');
        name.trim().eq_ignore_ascii_case("codecs").then(|| value.split(',').map(|c| c.trim().to_string()).collect())
    });
    (essence, codecs.filter(|c| c.iter().any(|c| !c.is_empty())))
}

/// Media sources (`source`) want to know exactly.
fn codec(name: &str, source: bool) -> Option<Codec> {
    let mut parts = name.split('.');
    Some(match parts.next()? {
        "avc1" | "avc3" => {
            // The profile, constraints and level as six hexadecimal digits.
            if let Some(p) = parts.next() {
                if p.len() != 6 || u32::from_str_radix(p, 16).is_err() {
                    return None;
                }
                // Only profiles with 8 bits and 4:2:0.
                if !matches!(&p[..2].to_ascii_lowercase()[..], "42" | "4d" | "58" | "64") {
                    return None;
                }
            } else if source {
                return None;
            }
            Codec::H264
        }
        "hvc1" | "hev1" => Codec::H265,
        "vp8" | "vp08" => Codec::Vp8,
        // Profile 0 has 8 bits and 4:2:0.
        "vp9" => Codec::Vp9,
        "vp09" => (parts.next()? == "00").then_some(Codec::Vp9)?,
        "av01" => {
            matches!(parts.next()?, "0" | "1").then_some(())?;
            (parts.next()?.len() == 3).then_some(())?;
            matches!(parts.next()?, "08" | "10").then_some(Codec::Av1)?
        }
        "mp4a" => match parts.next()?.to_ascii_lowercase().as_str() {
            "40" => match parts.next() {
                None if source => return None,
                None | Some("2" | "02" | "5" | "05" | "29") => Codec::Aac,
                _ => return None,
            },
            "66" | "67" | "68" if !source || parts.next().is_none() => Codec::Aac,
            "69" | "6b" => Codec::Mp3,
            _ => return None,
        },
        "mp3" if !source => Codec::Mp3,
        "opus" | "Opus" => Codec::Opus,
        "flac" | "fLaC" => Codec::Flac,
        "vorbis" => Codec::Vorbis,
        "1" => Codec::Pcm(16, false),
        _ => return None,
    })
}

/// Whether there is a list of codecs, even an empty one.
fn names_codecs(t: &str) -> bool {
    t.split(';').skip(1).any(|p| p.split('=').next().is_some_and(|n| n.trim().eq_ignore_ascii_case("codecs")))
}

/// What `canPlayType` and `isTypeSupported` answer. Media sources take fewer
/// kinds of files.
pub fn can_play(t: &str, source: bool) -> Support {
    let (essence, codecs) = split_type(t);
    use Codec::*;
    let known: &[Codec] = match essence.as_str() {
        "video/mp4" | "audio/mp4" | "video/x-m4v" | "audio/x-m4a" => &[H264, H265, Vp9, Av1, Aac, Mp3, Opus, Flac],
        "video/webm" | "audio/webm" => &[Vp8, Vp9, Av1, Opus, Vorbis],
        "audio/mpeg" | "audio/mp3" => &[Mp3],
        "audio/aac" => &[Aac],
        "audio/ogg" | "application/ogg" if !source => &[Vorbis, Opus, Flac],
        "video/ogg" if !source => &[Vorbis, Opus, Flac, Vp8],
        // It takes no list of codecs, not even the right one.
        "audio/flac" if !source => &[],
        "audio/wav" | "audio/x-wav" | "audio/wave" if !source => &[Pcm(16, false)],
        _ => return Support::No,
    };
    // Media sources want to know them, except where there is only one.
    let bare = source && codecs.is_none() && names_codecs(t);
    if bare || source && matches!(essence.as_str(), "audio/mpeg" | "audio/mp3" | "audio/aac") == (codecs.is_some() || names_codecs(t)) {
        return Support::No;
    }
    let Some(codecs) = codecs else {
        // These have only one thing in them.
        let plain = matches!(essence.as_str(), "audio/mpeg" | "audio/mp3" | "audio/aac" | "audio/flac");
        return if plain { Support::Probably } else { Support::Maybe };
    };
    let audio = essence.starts_with("audio/");
    let good = codecs.iter().all(|c| {
        codec(c, source).is_some_and(|c| {
            let video = matches!(c, H264 | H265 | Vp8 | Vp9 | Av1);
            known.contains(&c) && !(audio && video) && (matches!(c, Pcm(..)) || system::decodes(c))
        })
    });
    if good { Support::Probably } else { Support::No }
}
