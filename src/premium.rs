//! Signed-in Music playback with a standard player fallback.
mod script;
#[cfg(test)]
mod tests;

use crate::{channel_list_request, lock, parse::LiteChannels, player, Client, Error, Format, Http, InnerTube, Request, Stream, TV, WEB, WEB_REMIX};
use script::Script;
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::{form_urlencoded, Url};

/// Keep one per session. A signed-in caller can save [Self::cached_player] in
/// its local cache and restore it with [Self::from_cache] on the next launch.
#[derive(Default)]
pub struct Premium {
    saved: Option<Prepared>,
    failed: Cell<Option<Instant>>,
    /// Until the standard player should be tried again after a bot check.
    blocked_until: Option<Instant>,
    /// When a downloaded player script last turned out to be of no use.
    unreadable: Option<Instant>,
    /// When the television's player script was last downloaded.
    television: Option<Instant>,
    mask_rejected: Cell<bool>,
    /// Both account players were needed for the previous song.
    paired: bool,
    backups: VecDeque<(String, Backup)>,
    /// The URLs [Self::account] gave last: a refused one means a new player script.
    own: VecDeque<String>,
    /// Only AAC 140 is wanted ([Self::aac]).
    aac: bool,
}

// The caller can resolve the next song while the current one is opening.
const PENDING: usize = 2;

enum Backup {
    // Invalidating the prepared player also drops its backups.
    Ciphered(Value),
    NeedsPlayer(Option<String>),
}

/// One per sign-in. An outstanding request can only update the account that started it.
#[derive(Default)]
pub(super) struct Plans {
    lite: Mutex<Option<LiteChannels>>,
}

impl Plans {
    pub(super) fn update(&self, answer: &Value) {
        *lock(&self.lite) = Some(LiteChannels::from_switcher(answer));
    }
}

impl InnerTube {
    pub(super) fn plans(&self) -> Option<Arc<Plans>> {
        lock(&self.account).as_ref().filter(|a| a.cookies.signed_in()).map(|a| Arc::clone(&a.plans))
    }

    async fn try_premium<H: Http + Sync>(&self, http: &H) -> bool {
        let Some(plans) = self.plans() else { return false };
        if let Some(lite) = lock(&plans.lite).as_ref() {
            return !lite.contains(lock(&self.channel).as_deref());
        }
        // A channel list from the UI takes precedence over this best-effort lookup.
        let answer = self.call_once(&WEB, http, "account/accounts_list", channel_list_request()).await;
        if !self.plans().is_some_and(|current| Arc::ptr_eq(&current, &plans)) {
            return false;
        }
        let mut cache = lock(&plans.lite);
        let lite = cache.get_or_insert_with(|| answer.as_ref().map(LiteChannels::from_switcher).unwrap_or_default());
        !lite.contains(lock(&self.channel).as_deref())
    }
}

struct Prepared {
    timestamp: u32,
    program: String,
    script: Option<Script>,
}

impl Prepared {
    fn resolve(&mut self, media: &mut Media) -> bool {
        if self.script.is_none() {
            self.script = Script::load(&self.program);
        }
        self.script.as_ref().is_some_and(|js| media.transform(js))
    }
}

const MUSIC_FIELDS: &str = concat!(
    "responseContext(visitorData),playabilityStatus(status),playbackTracking(videostatsPlaybackUrl(baseUrl)),",
    "streamingData(adaptiveFormats(itag,url,signatureCipher,mimeType,bitrate,contentLength),expiresInSeconds)"
);
/// [MUSIC_FIELDS] of the television player, with what its URLs wait for ([player::opens_in]).
const TV_FIELDS: &str = concat!(
    "responseContext(visitorData),playabilityStatus(status),adPlacements,adSlots,",
    "streamingData(adaptiveFormats(itag,url,signatureCipher,mimeType,bitrate,contentLength),expiresInSeconds)"
);
/// The builds of a player's script. The television player takes only its own, whose timestamp ends in 001.
const WEB_SCRIPT: &str = "player_es6";
const TV_SCRIPT: &str = "player_es6_tcl";
const TV_TIMESTAMP: u32 = 1_000_000;
const MAX_CACHE: usize = 512 * 1024;
const MAX_SOURCE: usize = 4 * 1024 * 1024;
const COOLDOWN: Duration = Duration::from_secs(15 * 60);
/// How long the standard player is left alone after a bot check, so not every song waits for a refusal.
const BLOCKED: Duration = Duration::from_secs(60 * 60);
/// What a blocked listener's account is asked for, best first. An AAC backup is kept for Premium Opus only.
const ACCOUNT: [&[u32]; 3] = [&[774, 141], &[251], &[140]];
const ACCOUNT_AAC: [&[u32]; 1] = [&[140]];

/// Only the playing song and the next song can await a history report.
#[derive(Default)]
pub(super) struct PendingPlays {
    generation: u64,
    entries: VecDeque<Play>,
}

struct Play {
    video: String,
    address: String,
    until: Instant,
}

impl PendingPlays {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    fn remember(&mut self, generation: u64, video: &str, answer: &Value) {
        if self.generation != generation {
            return;
        }
        let Some(address) = player::playback_address(answer) else { return };
        let now = Instant::now();
        let Some(until) = now.checked_add(player::expires_in(answer)) else { return };
        self.entries.retain(|p| p.video != video && p.until > now);
        if self.entries.len() == PENDING {
            self.entries.pop_front();
        }
        self.entries.push_back(Play { video: video.to_owned(), address: address.to_owned(), until });
    }

    pub(super) fn take(&mut self, video: &str) -> Option<String> {
        let index = self.entries.iter().position(|p| p.video == video)?;
        let play = self.entries.remove(index)?;
        (Instant::now() < play.until).then_some(play.address)
    }
}

impl Premium {
    /// For a caller that needs standard AAC in MP4 (itag 140) and cannot play Opus. The standard player
    /// plays, its AAC in `Stream::formats`; the account's own AAC plays only when YouTube refuses that one.
    pub fn aac() -> Self {
        Self { aac: true, ..Self::default() }
    }

    /// Restore the timestamp and source returned by [Self::cached_player].
    /// The interpreter starts only if a stream needs it.
    pub fn from_cache(timestamp: u32, program: String) -> Self {
        let saved = (program.len() <= MAX_CACHE && timestamp != 0).then_some(Prepared { timestamp, program, script: None });
        Self { saved, ..Self::default() }
    }

    /// The current player's timestamp and the declarations used for playback.
    /// Discard the previous entry when this returns None.
    pub fn cached_player(&self) -> Option<(u32, &str)> {
        self.saved.as_ref().map(|p| (p.timestamp, p.program.as_str()))
    }

    /// How much longer to prefer the working pair of account players on this session.
    pub fn paired_for(&self) -> Duration {
        self.blocked_until.filter(|_| self.paired && self.reads_television())
            .map_or(Duration::ZERO, |end| end.saturating_duration_since(Instant::now()))
    }

    /// Restore the unexpired part of [Self::paired_for] for the same signed-in profile.
    pub fn resume_pair(&mut self, remaining: Duration) {
        if self.reads_television() && !remaining.is_zero() && remaining <= BLOCKED {
            self.blocked_until = Some(Instant::now() + remaining);
            self.paired = true;
        }
    }

    /// Prefer Premium Opus, then Premium AAC. Any failure to resolve them
    /// leaves the standard player in charge of the result. If YouTube refuses that one, the
    /// account's own audio plays, on every plan.
    pub async fn player<H: Http + Sync>(&mut self, yt: &InnerTube, http: &H, video: &str) -> crate::Result<Stream, H::Error> {
        let mut previous = None;
        if !self.aac && !self.is_blocked() && !self.failed.get().is_some_and(|t| t.elapsed() < COOLDOWN) && yt.try_premium(http).await {
            if let Ok(answer) = self.request(yt, http, video).await {
                if let Some(stream) = self.music(yt, http, video, &answer).await {
                    return Ok(stream);
                }
                // The fallback would ask Music with exactly the same timestamp.
                if self.reads_television() {
                    previous = Some(answer);
                }
            }
        }
        self.standard(yt, http, video, previous).await
    }

    fn is_blocked(&self) -> bool {
        self.blocked_until.is_some_and(|t| t > Instant::now())
    }

    /// The standard player, or the account's own audio for a video YouTube refuses it and while YouTube
    /// takes it for a bot.
    async fn standard<H: Http + Sync>(&mut self, yt: &InnerTube, http: &H, video: &str, previous: Option<Value>) -> crate::Result<Stream, H::Error> {
        let blocked = self.is_blocked();
        if blocked {
            if let Some(stream) = self.account(yt, http, video, None).await? {
                return Ok(stream);
            }
        }
        let answer = yt.player(http, video).await;
        match &answer {
            Ok(_) => self.blocked_until = None,
            Err(Error::Unplayable(reason)) => {
                // Any other refusal is about this video: some are not served to the standard player at all.
                if player::bot_check(reason) {
                    self.blocked_until = Some(Instant::now() + BLOCKED);
                }
                if !blocked {
                    if let Some(stream) = self.account(yt, http, video, previous).await? {
                        return Ok(stream);
                    }
                }
            }
            Err(_) => {}
        }
        answer
    }

    fn wanted(&self) -> &'static [&'static [u32]] {
        if self.aac {
            &ACCOUNT_AAC
        } else {
            &ACCOUNT
        }
    }

    /// The best audio the signed-in account is served, Premium or not. Nothing else plays then, so
    /// unlike [Self::music] it does not pause after a refused URL.
    async fn account<H: Http + Sync>(&mut self, yt: &InnerTube, http: &H, video: &str, previous: Option<Value>) -> crate::Result<Option<Stream>, H::Error> {
        let Some(plans) = yt.plans() else { return Ok(None) };
        let lite = lock(&plans.lite).as_ref().is_some_and(|l| l.contains(lock(&yt.channel).as_deref()));
        let mut learned = !self.reads_television() && self.learn_television(http).await;
        let mut checked = false;
        let mut previous = previous;
        let mut music = None;
        let stream = loop {
            let client = Client { fields: Some(TV_FIELDS), ..TV };
            let mut television = None;
            let mut unauthorized = false;
            if music.is_none() {
                let web = if let Some(answer) = previous.take() {
                    Ok(answer)
                } else if self.reads_television() && (learned || self.paired || self.aac || lite) {
                    let (web, tv) = crate::both(self.request(yt, http, video), self.ask(yt, http, video, client)).await;
                    television = Some(tv);
                    web
                } else {
                    self.request(yt, http, video).await
                };
                unauthorized = matches!(web, Err(Error::Status(401)));
                music = self.music_audio(yt, http, video, web.ok()).await;
                if music.as_ref().is_some_and(|s| matches!(s.format.itag, 774 | 141) && !s.format.capped()) {
                    self.paired = false;
                    break music;
                }
            }
            if !self.reads_television() {
                break music.filter(|s| !s.format.capped());
            }
            let answer = match television {
                Some(answer) => answer,
                None => self.ask(yt, http, video, client).await,
            };
            // Only account endpoints can confirm that a session has ended. A single player
            // refusal, even a 401, can be specific to the client or song.
            if unauthorized && matches!(answer, Err(Error::Status(401))) {
                if checked {
                    return Ok(None);
                }
                checked = true;
                let before = yt.cookies();
                match yt.channels(http).await {
                    Err(Error::SignedOut) => return Err(Error::SignedOut),
                    Ok(_) if before != yt.cookies() => continue,
                    _ => return Ok(None),
                }
            }
            if let Ok(answer) = answer {
                if let Some(mut whole) = self.account_stream(&answer) {
                    self.paired = true;
                    whole.opens_in = player::opens_in(&answer);
                    whole.start = music.and_then(|m| player::Start::of(&whole.format, m.format));
                    break Some(whole);
                }
            }
            // The television may retire a script before Music does. Keep a working start.
            if learned || !self.learn_television(http).await {
                break music.filter(|s| !s.format.capped());
            }
            learned = true;
        };
        if let Some(s) = &stream {
            if self.own.len() == PENDING {
                self.own.pop_front();
            }
            self.own.push_back(s.format.url.clone());
        }
        Ok(stream)
    }

    fn reads_television(&self) -> bool {
        self.saved.as_ref().is_some_and(|p| p.timestamp >= TV_TIMESTAMP)
    }

    /// Keeps the script saved before when the new one is of no use.
    async fn learn_television<H: Http + Sync>(&mut self, http: &H) -> bool {
        if self.television.is_some_and(|t| t.elapsed() < COOLDOWN) {
            return false;
        }
        let Some(source) = source(http, None, TV_SCRIPT).await else { return false };
        self.television = Some(Instant::now());
        let Some(prepared) = Self::prepare(&source).filter(|p| p.timestamp >= TV_TIMESTAMP) else { return false };
        self.saved = Some(prepared);
        self.backups.clear();
        true
    }

    async fn music_audio<H: Http + Sync>(&mut self, yt: &InnerTube, http: &H, video: &str, answer: Option<Value>) -> Option<Stream> {
        let mut answer = match answer {
            // Without the timestamp of a script YouTube Music may refuse every song.
            None if self.saved.is_none() && self.may_learn() => {
                self.learn(http, None).await?;
                self.request(yt, http, video).await.ok()?
            }
            answer => answer?,
        };
        if self.saved.is_some() {
            // Fails when the saved script is of no use, which also drops it.
            if let Some(stream) = self.account_stream(&answer) {
                return Some(stream);
            }
        }
        let scripted = self.wanted().iter().any(|itags| candidates(&answer, itags).iter().any(|(_, media)| media.needs_script()));
        if scripted && self.saved.is_none() && self.may_learn() && self.learn(http, asset(&answer)).await.is_some() {
            // Only an answer to the learned timestamp matches the script.
            answer = self.request(yt, http, video).await.ok()?;
            let stream = self.account_stream(&answer);
            if self.saved.is_none() {
                self.unreadable = Some(Instant::now());
            }
            if stream.is_some() {
                return stream;
            }
        }
        self.account_stream(&answer)
    }

    fn may_learn(&self) -> bool {
        !self.unreadable.is_some_and(|t| t.elapsed() < COOLDOWN)
    }

    fn account_stream(&mut self, answer: &Value) -> Option<Stream> {
        self.wanted().iter().find_map(|itags| self.stream(answer, candidates(answer, itags)))
    }

    /// After a server refuses a Premium URL, try AAC if available, then the
    /// standard player. Call again if the AAC URL also fails.
    pub async fn fallback<H: Http + Sync>(&mut self, yt: &InnerTube, http: &H, video: &str, mut failed: Stream) -> crate::Result<Stream, H::Error> {
        let own = self.is_blocked() || self.own.contains(&failed.format.url);
        if self.aac || !yt.try_premium(http).await {
            self.backups.clear();
            if own {
                // The account's own URL was refused: read YouTube's player script anew.
                self.invalidate();
                self.television = None;
            }
            return self.standard(yt, http, video, None).await;
        }
        if failed.format.itag == 774 {
            if let Some(aac) = failed.formats.iter().find(|f| f.itag == 141) {
                failed.format = aac.clone();
                return Ok(failed);
            }
            if let Some(aac) = self.backup(yt, http, video, &failed).await {
                return Ok(aac);
            }
        }
        if matches!(failed.format.itag, 774 | 141) || own {
            self.invalidate();
        }
        if own {
            self.television = None;
        }
        self.standard(yt, http, video, None).await
    }

    async fn backup<H: Http + Sync>(&mut self, yt: &InnerTube, http: &H, video: &str, failed: &Stream) -> Option<Stream> {
        let index = self.backups.iter().position(|(url, _)| url == &failed.format.url)?;
        match self.backups.remove(index)?.1 {
            Backup::Ciphered(aac) => {
                let mut media = Media::parse(&aac)?;
                if !self.saved.as_mut()?.resolve(&mut media) {
                    return None;
                }
                let format = Format::audio(&aac, media.url)?;
                return Some(Stream { formats: vec![format.clone()], format, expires_in: failed.expires_in, opens_in: Duration::ZERO, start: None });
            }
            Backup::NeedsPlayer(path) if self.saved.is_none() => self.learn(http, path.as_deref()).await?,
            Backup::NeedsPlayer(_) => {}
        }
        // A direct Opus URL may have arrived before we knew the player's timestamp.
        let answer = self.request(yt, http, video).await.ok()?;
        self.stream(&answer, candidates(&answer, &[141]))
    }

    fn invalidate(&mut self) {
        self.saved = None;
        self.backups.clear();
        self.failed.set(Some(Instant::now()));
    }

    async fn music<H: Http + Sync>(&mut self, yt: &InnerTube, http: &H, video: &str, answer: &Value) -> Option<Stream> {
        let choices = candidates(answer, &[774, 141]);
        let Some((_, preferred)) = choices.first() else {
            // A plain 251 is already the standard player's first choice.
            let plain = candidates(answer, &[251, 140]);
            if !matches!(plain.first(), Some((f, media)) if f["itag"] == 251 && !media.needs_script()) {
                return None;
            }
            return self.stream(answer, plain.into_iter().filter(|(_, media)| !media.needs_script())).filter(|s| !s.format.capped());
        };
        if preferred.needs_script() && self.saved.is_none() {
            if self.learn(http, asset(answer)).await.is_none() {
                self.invalidate();
            } else if let Ok(updated) = self.request(yt, http, video).await {
                // Only the second response matches the newly learned timestamp.
                if let Some(stream) = self.stream(&updated, candidates(&updated, &[774, 141])) {
                    return Some(stream);
                }
            }
            return self.stream(answer, choices.into_iter().filter(|(_, media)| !media.needs_script()));
        }
        self.stream(answer, choices)
    }

    fn stream<'a>(&mut self, answer: &Value, choices: impl IntoIterator<Item = (&'a Value, Media)>) -> Option<Stream> {
        let mut formats: Vec<Format> = Vec::new();
        for (f, mut media) in choices {
            if media.needs_script() {
                if let Some(opus) = formats.first() {
                    let backup = match self.saved {
                        Some(_) => Backup::Ciphered(f.clone()),
                        None => Backup::NeedsPlayer(asset(answer).map(str::to_owned)),
                    };
                    self.backups.retain(|(url, _)| url != &opus.url);
                    if self.backups.len() == PENDING {
                        self.backups.pop_front();
                    }
                    self.backups.push_back((opus.url.clone(), backup));
                    break;
                }
                let Some(player) = &mut self.saved else { continue };
                if !player.resolve(&mut media) {
                    self.invalidate();
                    continue;
                }
            }
            if let Some(format) = Format::audio(f, media.url) {
                formats.push(format);
            }
        }
        Some(Stream { format: formats.first()?.clone(), formats, expires_in: player::expires_in(answer), opens_in: Duration::ZERO, start: None })
    }

    async fn request<H: Http + Sync>(&self, yt: &InnerTube, http: &H, video: &str) -> crate::Result<Value, H::Error> {
        let generation = lock(&yt.plays).generation;
        let answer = self.ask(yt, http, video, Client { fields: Some(MUSIC_FIELDS), ..WEB_REMIX }).await?;
        lock(&yt.plays).remember(generation, video, &answer);
        Ok(answer)
    }

    /// `client`'s answer for `video`, when it plays there.
    async fn ask<H: Http + Sync>(&self, yt: &InnerTube, http: &H, video: &str, client: Client<'_>) -> crate::Result<Value, H::Error> {
        let mut fields = json!({"videoId":video});
        if let Some((timestamp, _)) = self.cached_player() {
            fields["playbackContext"] = json!({"contentPlaybackContext":{"signatureTimestamp":timestamp}});
        }
        // A playback refusal alone says nothing about the health of the session.
        let client = Client { fields: client.fields.filter(|_| !self.mask_rejected.get()), ..client };
        let answer = match yt.call_once(&client, http, "player", fields.clone()).await {
            Err(Error::Status(400)) if client.fields.is_some() => {
                self.mask_rejected.set(true);
                yt.call_once(&Client { fields: None, ..client }, http, "player", fields).await
            }
            result => result,
        };
        if matches!(answer, Err(Error::Status(429))) {
            self.failed.set(Some(Instant::now()));
        }
        let answer = answer?;
        if answer.pointer("/playabilityStatus/status").is_some_and(|s| s == "OK") {
            Ok(answer)
        } else {
            Err(Error::Unplayable(answer.pointer("/playabilityStatus/reason").and_then(Value::as_str).unwrap_or_default().into()))
        }
    }

    async fn learn<H: Http + Sync>(&mut self, http: &H, asset: Option<&str>) -> Option<()> {
        let source = source(http, asset, WEB_SCRIPT).await?;
        self.saved = Self::prepare(&source);
        self.unreadable = self.saved.is_none().then(Instant::now);
        self.saved.is_some().then_some(())
    }

    fn prepare(source: &str) -> Option<Prepared> {
        let (timestamp, full) = script::program(source)?;
        let script = Script::load(&full)?;
        // Exercise both branches before saving the reachable declarations.
        script.apply("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdefghijklmnopqrstuvwxyz", "0123456789abcdef")?;
        let program = script.prepared().filter(|s| s.len() <= MAX_CACHE)?;
        Some(Prepared { timestamp, program, script: None })
    }
}

fn candidates<'a>(answer: &'a Value, itags: &[u32]) -> Vec<(&'a Value, Media)> {
    let Some(formats) = answer.pointer("/streamingData/adaptiveFormats").and_then(Value::as_array) else { return Vec::new() };
    itags
        .iter()
        .filter_map(|&itag| {
            formats.iter().filter(|f| f["itag"] == itag && f["mimeType"].as_str().is_some_and(|m| m.starts_with("audio/"))).find_map(|f| Some((f, Media::parse(f)?)))
        })
        .collect()
}

async fn get<H: Http + Sync>(http: &H, url: String, limit: usize) -> Option<String> {
    let response = http.send(Request { url, ..Request::default() }).await.ok()?;
    if response.status != 200 || response.body.len() > limit {
        return None;
    }
    String::from_utf8(response.body).ok()
}

fn asset(answer: &Value) -> Option<&str> {
    answer.pointer("/assets/js")?.as_str()?.strip_prefix("/s/player/")
}

async fn source<H: Http + Sync>(http: &H, asset: Option<&str>, build: &str) -> Option<String> {
    // Use the same build for a player ID, even if a page advertises a different variant.
    let api;
    let path = match asset {
        Some(path) => path,
        None => {
            api = get(http, "https://www.youtube.com/iframe_api".into(), 64 * 1024).await?.replace("\\/", "/");
            api.split_once("/s/player/")?.1
        }
    };
    let id = path.split_once('/')?.0;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return None;
    }
    get(http, format!("https://www.youtube.com/s/player/{id}/{build}.vflset/en_US/base.js"), MAX_SOURCE).await
}

struct Media {
    url: Url,
    signature: Option<(String, String)>,
    n: Option<String>,
}

impl Media {
    fn parse(f: &Value) -> Option<Self> {
        let (url, signature) = if let Some(url) = f["url"].as_str() {
            (Url::parse(url).ok()?, None)
        } else {
            let encoded = f["signatureCipher"].as_str().or_else(|| f["cipher"].as_str())?;
            let mut fields: std::collections::HashMap<_, _> = form_urlencoded::parse(encoded.as_bytes()).into_owned().collect();
            let key = fields.remove("sp").unwrap_or_else(|| "signature".into());
            (Url::parse(fields.get("url")?).ok()?, Some((key, fields.remove("s").filter(|s| !s.is_empty())?)))
        };
        if url.scheme() != "https" || !url.host_str()?.ends_with(".googlevideo.com") {
            return None;
        }
        let n = url.query_pairs().find(|(k, _)| k == "n").map(|(_, v)| v.into_owned());
        Some(Self { url, signature, n })
    }

    fn needs_script(&self) -> bool {
        self.signature.is_some() || self.n.is_some()
    }

    fn transform(&mut self, script: &Script) -> bool {
        let s = self.signature.as_ref().map_or("", |(_, s)| s);
        let n = self.n.as_deref().unwrap_or("");
        let Some((sig, token)) = script.apply(s, n) else {
            return false;
        };
        if let (Some(_), Some(query)) = (&self.n, self.url.query()) {
            // Keep the original encoding of all other signed parameters.
            let field = form_urlencoded::Serializer::new(String::new()).append_pair("n", &token).finish();
            let updated = query.split('&').map(|part| if part.starts_with("n=") { field.as_str() } else { part }).collect::<Vec<_>>().join("&");
            self.url.set_query(Some(&updated));
        }
        if let Some((key, _)) = &self.signature {
            self.url.query_pairs_mut().append_pair(key, &sig);
        }
        true
    }
}
