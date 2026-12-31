//! A player answer: which audio to play, at which URL, for how long.

use std::time::Duration;

use serde_json::Value;

/// One audio format of a video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Format {
    pub itag: u32,
    pub url: String,
    /// "audio/webm; codecs=\"opus\"", ...
    pub mime: String,
    pub bit_rate: u32,
    /// Bytes; None when YouTube does not say.
    pub length: Option<u64>,
}

impl Format {
    /// YouTube marks URLs served only up to the first minute with experiment 52227522.
    pub fn capped(&self) -> bool {
        self.url.split(['?', '&']).filter_map(|p| p.strip_prefix("fexp=")).any(|flags| {
            flags.split("%2C").flat_map(|f| f.split("%2c")).flat_map(|f| f.split(',')).any(|f| f == "52227522")
        })
    }


    pub(crate) fn audio(f: &Value, url: impl Into<String>) -> Option<Self> {
        let mime = f.get("mimeType")?.as_str()?;
        if !mime.starts_with("audio/") {
            return None;
        }
        Some(Self {
            itag: f.get("itag")?.as_u64()?.try_into().ok()?,
            url: url.into(),
            mime: mime.to_owned(),
            bit_rate: f.get("bitrate").and_then(Value::as_u64).unwrap_or(0) as u32,
            length: f.get("contentLength").and_then(Value::as_str).and_then(|l| l.parse().ok()),
        })
    }

    fn opus(&self) -> bool {
        self.mime.starts_with("audio/webm") && self.mime.contains("opus")
    }

    fn aac(&self) -> bool {
        self.mime.starts_with("audio/mp4")
    }
}

/// The format picked to play a video, and how long YouTube serves its URL from when it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    pub format: Format,
    /// Every plain audio format of the video, `format` among them, for a player that cannot play it
    /// (Opus in WebM).
    pub formats: Vec<Format>,
    pub expires_in: Duration,
    /// How long YouTube still refuses `format`'s URL after it was asked: its television player's URLs open
    /// only after the time of an advertisement.
    pub opens_in: Duration,
    /// Another URL for the first bytes of `format`, open at once.
    pub start: Option<Start>,
}

/// The beginning of a stream whose own URL opens later ([`Stream::opens_in`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub url: String,
    /// The bytes to take from it: a range that goes further may be refused whole.
    pub length: u64,
}

impl Start {
    /// YouTube Music serves an account without Premium about a minute of a song (2026-12-31); half of that
    /// leaves room for a song that begins quieter or louder than it goes on.
    #[cfg(feature = "premium")]
    const SECONDS: f64 = 30.0;

    /// The start of `whole` from `music`, another URL of the same encoding of the same upload.
    #[cfg(feature = "premium")]
    pub(crate) fn of(whole: &Format, music: Format) -> Option<Self> {
        let field = |f: &Format, name: &str| f.url.split(['?', '&']).find_map(|p| p.strip_prefix(name)?.strip_prefix('=')).map(str::to_owned);
        let length = whole.length.filter(|_| whole.itag == music.itag && whole.length == music.length)?;
        if field(whole, "lmt")? != field(&music, "lmt")? {
            return None;
        }
        let seconds: f64 = field(whole, "dur")?.parse().ok().filter(|&s| s > 0.0)?;
        Some(Self { url: music.url, length: ((length as f64 / seconds * Self::SECONDS) as u64).min(length) })
    }
}

/// The most bytes one request of a stream's URL asks for (a `Range` header with an end): YouTube sends
/// a longer range, or one without an end, at about the speed it plays.
pub const PART: u64 = 10 * 1024 * 1024;

/// Opus 160 kbps (itag 251), else AAC 128 kbps (140), else the richest Opus, else the richest AAC.
pub fn pick(formats: &[Format]) -> Option<&Format> {
    let richest = |f: fn(&Format) -> bool| formats.iter().filter(|x| f(x)).max_by_key(|x| x.bit_rate);
    formats.iter().find(|f| f.itag == 251).or_else(|| formats.iter().find(|f| f.itag == 140)).or_else(|| richest(Format::opus)).or_else(|| richest(Format::aac))
}

/// Whether a player answer refuses for want of a visitor id ("Sign in to confirm you're not a bot").
pub(crate) fn wants_visitor(v: &Value) -> bool {
    v.pointer("/playabilityStatus/status").and_then(Value::as_str) == Some("LOGIN_REQUIRED")
}

/// Whether an unplayable video's `reason` is YouTube's bot check, which refuses the listener and not the
/// video. The player is always asked in English.
pub(crate) fn bot_check(reason: &str) -> bool {
    reason.contains("not a bot")
}

/// Served URLs last this long when YouTube does not say (its usual 6 hours, less a margin).
const USUAL_EXPIRY: Duration = Duration::from_secs(5 * 3600);

/// Why a player answer gives no stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoStream {
    /// YouTube will not play the video; its reason.
    Refused(String),
    /// It would, but offers no plain audio URL.
    NoAudio,
}

/// The stream of a player answer.
pub(crate) fn stream(v: &Value) -> Result<Stream, NoStream> {
    let status = v.pointer("/playabilityStatus/status").and_then(Value::as_str).unwrap_or("");
    if status != "OK" {
        let reason = v.pointer("/playabilityStatus/reason").and_then(Value::as_str).unwrap_or(status);
        return Err(NoStream::Refused(reason.to_string()));
    }
    let formats: Vec<Format> =
        v.pointer("/streamingData/adaptiveFormats").and_then(Value::as_array).into_iter().flatten().filter_map(|f| Format::audio(f, f.get("url")?.as_str()?)).collect();
    let format = pick(&formats).cloned().ok_or(NoStream::NoAudio)?;
    Ok(Stream { format, formats, expires_in: expires_in(v), opens_in: Duration::ZERO, start: None })
}

pub(crate) fn playback_address(v: &Value) -> Option<&str> {
    v.pointer("/playbackTracking/videostatsPlaybackUrl/baseUrl")?.as_str()
}

pub(crate) fn expires_in(v: &Value) -> Duration {
    v.pointer("/streamingData/expiresInSeconds").and_then(Value::as_str).and_then(|s| s.parse().ok()).map_or(USUAL_EXPIRY, Duration::from_secs)
}

/// How long a television answer's URLs stay closed: its advertisements' lengths, or the time after which one
/// can be skipped (yt-dlp's `_get_available_at_timestamp`), and a second for the clocks.
#[cfg(feature = "premium")]
pub(crate) fn opens_in(v: &Value) -> Duration {
    fn seconds(v: &Value) -> f64 {
        match v {
            Value::Object(o) => match o.get("instreamVideoAdRenderer") {
                Some(ad) => {
                    let length = || {
                        let fields = ad.get("playerVars")?.as_str()?;
                        url::form_urlencoded::parse(fields.as_bytes()).find(|(k, _)| k == "length_seconds")?.1.parse().ok()
                    };
                    ad.get("skipOffsetMilliseconds").and_then(Value::as_f64).map(|ms| ms / 1000.0).or_else(length).unwrap_or(0.0)
                }
                None => o.values().map(seconds).sum(),
            },
            Value::Array(a) => a.iter().map(seconds).sum(),
            _ => 0.0,
        }
    }
    let before = |list: &str, at: &str, wanted: &str| -> f64 {
        v.get(list).and_then(Value::as_array).into_iter().flatten().filter(|ad| ad.pointer(at).is_some_and(|k| k == wanted)).map(seconds).sum()
    };
    let wait = before("adPlacements", "/adPlacementRenderer/config/adPlacementConfig/kind", "AD_PLACEMENT_KIND_START")
        + before("adSlots", "/adSlotRenderer/adSlotMetadata/triggerEvent", "SLOT_TRIGGER_EVENT_BEFORE_CONTENT");
    if wait > 0.0 { Duration::from_secs_f64((wait + 1.0).min(120.0)) } else { Duration::ZERO }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::fixture;

    fn answer(name: &str) -> Value {
        serde_json::from_str(&fixture(name)).unwrap()
    }

    fn f(itag: u32, mime: &str, bit_rate: u32) -> Format {
        Format { itag, url: format!("u{itag}"), mime: mime.into(), bit_rate, length: None }
    }

    #[test]
    fn a_playable_answer_gives_opus_251() {
        let s = stream(&answer("player")).unwrap();
        assert_eq!((s.format.itag, s.format.length, s.expires_in), (251, Some(3_433_755), Duration::from_secs(21_540)));
        assert!(s.format.url.starts_with("https://rr1---sn-fixture.googlevideo.com/videoplayback?") && s.format.url.contains("itag=251"));
        assert!(s.format.opus());
    }

    /// Every plain audio format is listed beside the pick: AAC for a player without Opus.
    #[test]
    fn a_stream_lists_every_plain_audio_format() {
        let s = stream(&answer("player")).unwrap();
        let itags: Vec<u32> = s.formats.iter().map(|f| f.itag).collect();
        assert!(itags.contains(&140) && itags.contains(&251), "{itags:?}");
        assert!(s.formats.iter().all(|f| f.mime.starts_with("audio/")));
        assert!(s.formats.contains(&s.format));
    }

    #[test]
    fn an_unplayable_answer_says_why() {
        assert_eq!(stream(&answer("unplayable")), Err(NoStream::Refused("This video is unavailable".into())));
    }

    /// Ciphered formats (no plain `url`) and video formats are never picked.
    #[test]
    fn only_plain_audio_is_picked() {
        let mut v = answer("player");
        for f in v.pointer_mut("/streamingData/adaptiveFormats").unwrap().as_array_mut().unwrap() {
            if f["itag"] == 251 || f["itag"] == 140 {
                f.as_object_mut().unwrap().remove("url");
            }
        }
        assert_eq!(stream(&v).unwrap().format.itag, 249, "the Opus left");
        v["streamingData"]["adaptiveFormats"].as_array_mut().unwrap().retain(|f| f["itag"] == 137);
        assert_eq!(stream(&v), Err(NoStream::NoAudio), "video only");
    }

    #[test]
    fn picks() {
        let opus = "audio/webm; codecs=\"opus\"";
        let aac = "audio/mp4; codecs=\"mp4a.40.2\"";
        let all = [f(249, opus, 50), f(140, aac, 130), f(251, opus, 137), f(250, opus, 65)];
        assert_eq!(pick(&all).map(|f| f.itag), Some(251));
        assert_eq!(pick(&all[..2]).map(|f| f.itag), Some(140), "AAC 140 before a poorer Opus");
        assert_eq!(pick(&[f(249, opus, 50), f(250, opus, 65)]).map(|f| f.itag), Some(250));
        assert_eq!(pick(&[f(139, aac, 48), f(141, aac, 256)]).map(|f| f.itag), Some(141));
        assert_eq!(pick(&[]), None);
    }
}
