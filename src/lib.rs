//! YouTube Music over InnerTube. Search, browse and the home feed use music.youtube.com.
//! [`InnerTube::player`] plays through visionOS without JavaScript. The optional `premium`
//! feature adds a separate signed-in player. See [`auth`] for browser sign-in.
//!
//! The crate does no I/O of its own. It builds each [`Request`] and parses each [`Response`]; the
//! caller sends them with any HTTP client by implementing [`Http`], on any async runtime (or none, with a
//! blocking client behind a ready future). Answers become plain records ([`Song`], [`Album`], ...)
//! carrying YouTube's own ids.
//!
//! Best effort: YouTube changes either client without notice.

pub mod auth;
pub mod link;
pub mod live;
mod parse;
mod player;
mod relevance;
#[cfg(feature = "premium")]
mod premium;
#[cfg(feature = "premium")]
pub use premium::Premium;

use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

pub use auth::Cookies;
pub use parse::{thumbnail_url, Album, AlbumLink, AlbumPage, Artist, ArtistLink, ArtistPage, Channel, Item, Playlist, PlaylistPage, SearchMore, SearchResults, Shelf, Song};
pub use player::{pick, Format, Start, Stream, PART};

/// The folder of trimmed real answers this crate's tests parse (`tests/fixtures`), for a dependent's tests.
#[cfg(feature = "fixtures")]
pub const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

/// One HTTP request: a POST of `body` as `application/json` when it is set, a GET otherwise.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Request {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

impl Request {
    /// The value of header `name` (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// The status and whole body of an answer, and its `Set-Cookie` values (a visitor's session and a
/// signed-in session's rotated cookies come in them). Error statuses are answers
/// too, not transport errors.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub set_cookies: Vec<String>,
}

/// The caller's HTTP client.
pub trait Http {
    /// Why a request did not come back.
    type Error;

    fn send(&self, request: Request) -> impl Future<Output = std::result::Result<Response, Self::Error>> + Send;
}

/// Why a call gave nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error<E> {
    /// The request did not come back.
    Transport(E),
    /// YouTube answered this error status.
    Status(u16),
    /// The answer was not what was expected.
    Parse(String),
    /// YouTube will not play the video; its reason.
    Unplayable(String),
    /// The call needs an account and there is none, or YouTube ended the session (its cookies were
    /// refused right after a rotation it accepted): sign in again.
    SignedOut,
    /// Answered as to a visitor while the cookies could not be rotated (too soon, or an error status):
    /// the session stands, and the next call tries again.
    Refused,
    /// YouTube answered a change without making it (a playlist that is not the account's); its status.
    Unchanged(String),
}

impl<E> Error<E> {
    /// Whether YouTube took the listener for a bot: it plays nothing here signed out, and an account plays on.
    pub fn bot_check(&self) -> bool {
        matches!(self, Error::Unplayable(reason) if player::bot_check(reason))
    }
}

pub type Result<T, E> = std::result::Result<T, Error<E>>;

enum ArtistView { Full, Releases }

enum Search<F> {
    Tracks,
    All(Option<F>),
    Listing(F),
}

/// One InnerTube client as YouTube knows it.
#[derive(Clone, Copy)]
struct Client<'a> {
    name: &'static str,
    version: &'static str,
    /// `X-YouTube-Client-Name`.
    number: &'static str,
    host: &'static str,
    /// None: the HTTP client's own.
    user_agent: Option<&'static str>,
    /// More `context.client` fields.
    extra: &'a [(&'static str, &'a str)],
    /// Only browser clients receive a signed-in session.
    signs_in: bool,
    /// Signed in, served as the channel chosen ([`InnerTube::set_channel`]).
    as_channel: bool,
    /// Sends the visitor's session ([`Guest`]).
    as_guest: bool,
    /// The fields its answers are to hold (`X-Goog-FieldMask`); None: all of them.
    fields: Option<&'static str>,
}

/// music.youtube.com's web client (yt-dlp `web_music`): search, browse and the account.
const WEB_REMIX: Client = Client { name: "WEB_REMIX", version: "1.20260707.12.00", number: "67", host: "music.youtube.com", user_agent: None, extra: &[], signs_in: true, as_channel: true, as_guest: false, fields: None };

/// youtube.com's web client: only its channel switcher lists the account's channels, all of them.
/// The `params` of a youtube.com channel's videos tab.
const VIDEOS_TAB: &str = "EgZ2aWRlb3PyBgQKAjoA";

const WEB: Client = Client { name: "WEB", version: "2.20260707.01.00", number: "1", host: "www.youtube.com", user_agent: None, extra: &[], signs_in: true, as_channel: false, as_guest: false, fields: None };

/// The television's player, at yt-dlp's `tv_downgraded` version: the one player that serves a signed-in
/// listener whole songs without an attestation token.
#[cfg(feature = "premium")]
const TV: Client = Client { name: "TVHTML5", version: "5.20260707", number: "7", host: "www.youtube.com", user_agent: Some("Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version"), extra: &[], signs_in: true, as_channel: true, as_guest: false, fields: None };

/// A playlist's id as its changes name it: its browse id without the `VL`.
fn listed(id: &str) -> &str {
    id.strip_prefix("VL").unwrap_or(id)
}

fn library_tracks(items: Vec<Item>) -> Vec<Song> {
    items.into_iter().filter_map(|i| if let Item::Song(s) = i { Some(s) } else { None }).collect()
}

/// The most pages of the home feed asked for, each one request: a signed-in feed runs to about eight.
pub const HOME_PAGES: usize = 10;

/// The most pages of a playlist asked for, each one request of a hundred songs: a playlist holds at most
/// 5000.
pub const PLAYLIST_PAGES: usize = 50;

/// The most pages a library list (playlists, albums, artists, songs) is read to, each a request.
pub const LIBRARY_PAGES: usize = 40;

/// The most pages of a channel's videos asked for, from YouTube Music and from youtube.com each.
pub const CHANNEL_PAGES: usize = 20;

/// The most videos YouTube Music lists of a channel; youtube.com lists the older ones.
const MUSIC_CHANNEL_VIDEOS: usize = 180;

/// The browser a signed-in session's requests say they come from.
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0";

const VISIONOS_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
const VISIONOS_DEVICE: &[(&str, &str)] = &[("deviceMake", "Apple"), ("deviceModel", "RealityDevice17,1"), ("osName", "visionOS"), ("osVersion", "26.5.23O471")];

// Keep the sign-in status and visitor id even on small replies. A field named twice in
// different renderers must include the same data in each.
macro_rules! reply {
    ($($part:expr),+) => { concat!("responseContext(visitorData,serviceTrackingParams),", $($part),+) };
}

macro_rules! column_text {
    () => { concat!(
        "text(runs(text,navigationEndpoint(watchEndpoint(videoId,watchEndpointMusicSupportedConfigs(watchEndpointMusicConfig(musicVideoType))),",
        "browseEndpoint(browseId,browseEndpointContextSupportedConfigs(browseEndpointContextMusicConfig(pageType))))))"
    ) };
}

macro_rules! rows {
    ($($menu:literal)?) => { concat!(
        "musicResponsiveListItemRenderer(playlistItemData,flexColumns(musicResponsiveListItemFlexColumnRenderer(", column_text!(), ")),",
        "fixedColumns(musicResponsiveListItemFixedColumnRenderer(", column_text!(), ")),",
        "thumbnail(musicThumbnailRenderer(thumbnail(thumbnails(url)))),badges,navigationEndpoint,",
        "overlay(musicItemThumbnailOverlayRenderer(content(musicPlayButtonRenderer(playNavigationEndpoint(",
        "watchEndpoint(watchEndpointMusicSupportedConfigs(watchEndpointMusicConfig(musicVideoType)))))))),",
        "menu(menuRenderer(", $($menu,)? "topLevelButtons(likeButtonRenderer(likeStatus)))))"
    ) };
}

macro_rules! video_items {
    () => { concat!(
        "continuationItems(richItemRenderer(content(lockupViewModel(contentId,contentType,metadata(lockupMetadataViewModel(title)),",
        "contentImage(thumbnailViewModel(image,overlays(thumbnailBottomOverlayViewModel(badges))))))),continuationItemRenderer)"
    ) };
}

const ARTIST_FIELDS: &str = reply!("header(musicImmersiveHeaderRenderer(title,thumbnail),musicVisualHeaderRenderer(title,thumbnail,foregroundThumbnail))");
macro_rules! queue_rows {
    ($($more:literal)?) => { concat!(
        "queueDatas(content(playlistPanelVideoRenderer(videoId,title,lengthText,longBylineText,shortBylineText,badges", $($more,)? "),",
        "playlistPanelVideoWrapperRenderer(primaryRenderer(playlistPanelVideoRenderer(videoId,title,lengthText,longBylineText,shortBylineText,badges", $($more,)? ")))))"
    ) };
}
const QUEUE_FIELDS: &str = reply!(queue_rows!());
const SONG_LIST_FIELDS: &str = reply!(queue_rows!(",thumbnail(thumbnails(url))"));
const VIDEO_FIELDS: &str = reply!("onResponseReceivedActions(reloadContinuationItemsCommand(", video_items!(), "),appendContinuationItemsAction(", video_items!(), "))");
const ALBUM_TARGET: &str = reply!(
    "contents(twoColumnBrowseResultsRenderer(tabs(tabRenderer(content(sectionListRenderer(contents(musicResponsiveHeaderRenderer(buttons)))))),",
    "secondaryContents(sectionListRenderer(contents(musicShelfRenderer(contents(musicResponsiveListItemRenderer(",
    "flexColumns(musicResponsiveListItemFlexColumnRenderer(text(runs(navigationEndpoint(watchEndpoint(playlistId))))))))))))))"
);
const SUBSCRIPTION: &str = reply!("header(musicImmersiveHeaderRenderer(subscriptionButton),musicVisualHeaderRenderer(subscriptionButton))");
const RECORD_FIELDS: &str = reply!(
    "contents(twoColumnBrowseResultsRenderer(tabs(tabRenderer(content(sectionListRenderer(contents(musicResponsiveHeaderRenderer,musicEditablePlaylistDetailHeaderRenderer))))),",
    "secondaryContents(sectionListRenderer(contents(musicShelfRenderer(contents(",
    rows!("items(menuNavigationItemRenderer(navigationEndpoint(browseEndpoint(browseId)))),"), ")),musicPlaylistShelfRenderer(continuations,contents(continuationItemRenderer,", rows!(), ")))))))"
);
const PLAYLIST_MORE_FIELDS: &str = reply!("continuationContents,onResponseReceivedActions(appendContinuationItemsAction(continuationItems(continuationItemRenderer,", rows!(), ")))");
macro_rules! suggestion_rows {
    () => { concat!(
        "searchSuggestionRenderer(navigationEndpoint(searchEndpoint(query))),",
        "musicResponsiveListItemRenderer(musicItemRendererDisplayPolicy),", rows!()
    ) };
}
const SUGGESTION_FIELDS: &str = reply!(
    "contents(searchSuggestionsSectionRenderer(contents(", suggestion_rows!(), ")),",
    "sectionListRenderer(contents(musicShelfRenderer(contents(", suggestion_rows!(), ")))))"
);
const SEARCH_FIELDS: &str = reply!(
    "contents(tabbedSearchResultsRenderer(tabs(tabRenderer(content(sectionListRenderer(contents(",
    "itemSectionRenderer(contents(", rows!(), ")),musicShelfRenderer(continuations,contents(continuationItemRenderer,", rows!(), ")),",
    "musicCardShelfRenderer(title,subtitle,thumbnail,subtitleBadges,buttons,menu,onTap,thumbnailOverlay,contents(", rows!(), ")))))))))"
);
/// A filtered search's next page (`search` of a shelf's continuation).
const SEARCH_MORE_FIELDS: &str = reply!("continuationContents(musicShelfContinuation(continuations,contents(continuationItemRenderer,", rows!(), ")))");
const RELEASE_FIELDS: &str = reply!(
    "contents(singleColumnBrowseResultsRenderer(tabs(tabRenderer(content(sectionListRenderer(contents(gridRenderer(items(",
    "musicTwoRowItemRenderer(title,subtitle,thumbnailRenderer(musicThumbnailRenderer(thumbnail(thumbnails(url)))),",
    "navigationEndpoint(browseEndpoint(browseId,browseEndpointContextSupportedConfigs(browseEndpointContextMusicConfig(pageType))))),continuationItemRenderer)))))))))"
);
const ARTIST_PAGE_FIELDS: &str = reply!(
    "microformat(microformatDataRenderer(urlCanonical)),header(musicImmersiveHeaderRenderer(title,thumbnail,",
    "subscriptionButton(subscribeButtonRenderer(channelId,subscribed))),musicVisualHeaderRenderer(title,thumbnail,foregroundThumbnail,",
    "subscriptionButton(subscribeButtonRenderer(channelId,subscribed)))),contents(singleColumnBrowseResultsRenderer(tabs(tabRenderer(content(sectionListRenderer(contents(",
    "musicShelfRenderer(bottomEndpoint(browseEndpoint(browseId)),contents(", rows!(), ")),musicCarouselShelfRenderer(header(musicCarouselShelfBasicHeaderRenderer(",
    "moreContentButton(buttonRenderer(navigationEndpoint(browseEndpoint(browseId,params)))))),contents(musicTwoRowItemRenderer(",
    "title(runs(text)),subtitle(runs(text,navigationEndpoint(browseEndpoint(browseId,browseEndpointContextSupportedConfigs(browseEndpointContextMusicConfig(pageType)))))),",
    "thumbnailRenderer(musicThumbnailRenderer(thumbnail(thumbnails(url)))),navigationEndpoint(watchEndpoint(videoId),",
    "browseEndpoint(browseId,browseEndpointContextSupportedConfigs(browseEndpointContextMusicConfig(pageType)))),",
    "subtitleBadges,menu(menuRenderer(topLevelButtons(likeButtonRenderer(likeStatus))))))),",
    "musicDescriptionShelfRenderer(description))))))))"
);

/// The fields of a browse answer that hold an album's or a playlist's header (and whether the answer
/// was given signed in).
const HEADER_FIELDS: &str = "responseContext(visitorData,serviceTrackingParams),contents(twoColumnBrowseResultsRenderer(tabs(tabRenderer(content(sectionListRenderer(contents(musicResponsiveHeaderRenderer,musicEditablePlaylistDetailHeaderRenderer)))))))";

/// The fields of a player answer [`player::stream`] reads, and the visitor id: about a third of the
/// answer (26 of 61 KB on 2026-11-24). YouTube refuses an unknown field with 400.
const PLAYER_FIELDS: &str = "responseContext(visitorData),playabilityStatus(status,reason),streamingData(adaptiveFormats(itag,url,mimeType,bitrate,contentLength),expiresInSeconds)";

/// The visionOS builds asked for streams, in order (yt-dlp `visionos` is 1.02; 1.03 and 1.01 are its
/// siblings that zemer-app found serving whole songs when 0.1 was retired on 2026-10-07).
const VISIONOS: [Client; 3] = [
    Client { name: "VISIONOS", version: "1.02", number: "101", host: "www.youtube.com", user_agent: Some(VISIONOS_UA), extra: VISIONOS_DEVICE, signs_in: false, as_channel: false, as_guest: false, fields: Some(PLAYER_FIELDS) },
    Client { name: "VISIONOS", version: "1.03", number: "101", host: "www.youtube.com", user_agent: Some(VISIONOS_UA), extra: VISIONOS_DEVICE, signs_in: false, as_channel: false, as_guest: false, fields: Some(PLAYER_FIELDS) },
    Client { name: "VISIONOS", version: "1.01", number: "101", host: "www.youtube.com", user_agent: Some(VISIONOS_UA), extra: VISIONOS_DEVICE, signs_in: false, as_channel: false, as_guest: false, fields: Some(PLAYER_FIELDS) },
];

/// Where a youtube.com session's cookies are rotated, and the body it expects.
const ROTATE_URL: &str = "https://accounts.youtube.com/RotateCookies";
const ROTATE_BODY: &str = r#"[000,"-0000000000000000000"]"#;

/// A small file of music.youtube.com's that opens a visitor's session: its answer sets the cookies.
const GUEST_SESSION_URL: &str = "https://music.youtube.com/sw.js_data";
/// How long a visitor's searches go straight to the account once a new session was refused too.
const GUEST_REFUSED: Duration = Duration::from_secs(10 * 60);

/// Statuses with which YouTube refuses a visitor.
fn refused(status: u16) -> bool {
    matches!(status, 401 | 403 | 429)
}

/// Statuses with which YouTube refuses a retired client build (400 "Precondition check failed", 404).
fn retired(status: u16) -> bool {
    matches!(status, 400 | 404)
}

/// The search filters (`params`) of songs, albums and artists, as music.youtube.com sends them; None
/// asks the unfiltered search, every kind ranked together.
const SONGS: Option<&str> = Some("EgWKAQIIAWoKEAkQBRAKEAMQBA==");
const ALBUMS: Option<&str> = Some("EgWKAQIYAWoKEAkQBRAKEAMQBA==");
const ARTISTS: Option<&str> = Some("EgWKAQIgAWoKEAkQBRAKEAMQBA==");
/// The artists of a name within a query whose pages are read for its song.
const NAMED_ARTISTS: usize = 3;
const EVERY_KIND: Option<&str> = None;

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Client<'_> {
    /// The request of `endpoint` with `fields` beside the client's context, as `visitor` if known, signed
    /// in with `cookies` when given, then served as `channel` (a page id) when named; else in the visitor's
    /// session of `guest`.
    fn request(&self, endpoint: &str, fields: Value, visitor: Option<&str>, cookies: Option<&Cookies>, channel: Option<&str>, guest: Option<&Cookies>) -> Request {
        let origin = format!("https://{}", self.host);
        let user_agent = self.user_agent.or(cookies.map(|_| BROWSER_UA));
        let mut client = json!({ "clientName": self.name, "clientVersion": self.version, "hl": "en" });
        for (k, v) in self.extra {
            client[*k] = (*v).into();
        }
        if let Some(ua) = self.user_agent {
            client["userAgent"] = ua.into();
        }
        if let Some(v) = visitor {
            client["visitorData"] = v.into();
        }
        let mut body = json!({ "context": { "client": client } });
        if let (Some(id), Some(_)) = (channel, cookies) {
            body["context"]["user"] = json!({ "onBehalfOfUser": id });
        }
        if let (Some(b), Value::Object(f)) = (body.as_object_mut(), fields) {
            b.extend(f);
        }
        let mut headers = vec![
            ("X-YouTube-Client-Name".to_string(), self.number.to_string()),
            ("X-YouTube-Client-Version".to_string(), self.version.to_string()),
            ("Origin".to_string(), origin.clone()),
        ];
        if let Some(ua) = user_agent {
            headers.push(("User-Agent".into(), ua.into()));
        }
        if let Some(v) = visitor {
            headers.push(("X-Goog-Visitor-Id".into(), v.into()));
        }
        if let Some(f) = self.fields {
            headers.push(("X-Goog-FieldMask".into(), f.into()));
        }
        if let Some(c) = guest {
            headers.push(("Cookie".into(), c.header()));
        }
        if let Some(c) = cookies {
            if let Some(a) = auth::authorization(c, &origin, unix_now()) {
                headers.push(("Authorization".into(), a));
            }
            headers.push(("Cookie".into(), c.header()));
            headers.push(("X-Goog-AuthUser".into(), "0".into()));
            headers.push(("X-Origin".into(), origin.clone()));
        }
        Request { url: format!("{origin}/youtubei/v1/{endpoint}?prettyPrint=false"), headers, body: Some(body.to_string()) }
    }
}

fn search_body(query: &str, filter: Option<&str>) -> Value {
    let mut body = json!({ "query": relevance::asked(query) });
    if let Some(f) = filter {
        body["params"] = f.into();
    }
    body
}

/// Marks those of `songs` as liked that the account's answer to the same search does.
fn mark_liked(songs: &mut [Song], account: Option<Vec<Song>>) {
    let liked: std::collections::HashSet<String> = account.into_iter().flatten().filter(|s| s.liked).map(|s| s.video_id).collect();
    for s in songs.iter_mut().filter(|s| liked.contains(&s.video_id)) {
        s.liked = true;
    }
}

fn missing_details(s: &Song) -> bool {
    s.duration == 0 || (!s.video && s.album.is_none())
}

fn missing_ids<'a>(songs: impl Iterator<Item = &'a Song>) -> Vec<String> {
    songs.filter(|s| missing_details(s)).map(|s| s.video_id.clone()).collect()
}

fn queue_body<T: AsRef<str>>(ids: &[T]) -> Value {
    if let [only] = ids {
        return json!({ "videoIds": [only.as_ref()] });
    }
    let mut seen = std::collections::HashSet::new();
    let unique: Vec<_> = ids.iter().map(AsRef::as_ref).filter(|id| seen.insert(*id)).collect();
    json!({ "videoIds": unique })
}

fn apply_details<'a>(songs: impl IntoIterator<Item = &'a mut Song>, details: &[Song]) {
    if details.is_empty() {
        return;
    }
    let by_id: std::collections::HashMap<_, _> = details.iter().map(|s| (&s.video_id, s)).collect();
    for song in songs.into_iter().filter(|s| missing_details(s)) {
        let Some(known) = by_id.get(&song.video_id) else { continue };
        if song.duration == 0 {
            song.duration = known.duration;
        }
        if song.album.is_none() {
            song.album = known.album.clone();
        }
        song.live |= known.live;
    }
}

/// The song among `found` (the album's playlist's) that `video` is the music video of: a song, not a video,
/// of the same title by the same artist.
fn song_of_video<'a>(video: &Song, found: &'a [Song]) -> Option<&'a Song> {
    let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
    found.iter().find(|s| !s.video && same(&s.title, &video.title) && same(&s.artist, &video.artist))
}

/// Polls `futures` side by side until all are done; their answers in the same order.
async fn join_all<F: Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut futures: Vec<_> = futures.into_iter().map(Box::pin).collect();
    let mut answers: Vec<Option<F::Output>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(move |cx| {
        for (f, answer) in futures.iter_mut().zip(answers.iter_mut()).filter(|(_, a)| a.is_none()) {
            if let std::task::Poll::Ready(v) = f.as_mut().poll(cx) {
                *answer = Some(v);
            }
        }
        if answers.iter().all(Option::is_some) {
            std::task::Poll::Ready(answers.iter_mut().filter_map(Option::take).collect())
        } else {
            std::task::Poll::Pending
        }
    })
    .await
}

fn advance<F: Future>(f: std::pin::Pin<&mut F>, answer: &mut Option<F::Output>, cx: &mut std::task::Context<'_>) {
    if answer.is_none() {
        if let std::task::Poll::Ready(v) = f.poll(cx) {
            *answer = Some(v);
        }
    }
}

/// Polls `a` and `b` side by side until both are done.
async fn both<A: Future, B: Future>(a: A, b: B) -> (A::Output, B::Output) {
    let (mut a, mut b) = (std::pin::pin!(a), std::pin::pin!(b));
    let (mut x, mut y) = (None, None);
    std::future::poll_fn(move |cx| {
        advance(a.as_mut(), &mut x, cx);
        advance(b.as_mut(), &mut y, cx);
        if x.is_some() && y.is_some() {
            std::task::Poll::Ready((x.take().unwrap(), y.take().unwrap()))
        } else {
            std::task::Poll::Pending
        }
    })
    .await
}

/// Goes on from an artist page's first few `songs` with the rest of `all` the artist's songs. They stay
/// where they are, so a page already showing them only grows. One that `all` lacks by id is another copy
/// of the song it has under that title, which then says its length and is left out.
fn continued(songs: &mut Vec<Song>, all: &[Song]) {
    apply_details(songs.iter_mut(), all);
    let mut rest: Vec<&Song> = all.iter().filter(|a| !songs.iter().any(|s| s.video_id == a.video_id)).collect();
    for copy in songs.iter_mut().filter(|s| !all.iter().any(|a| a.video_id == s.video_id)) {
        let mut named = rest.iter().enumerate().filter(|(_, a)| a.title.to_lowercase() == copy.title.to_lowercase()).map(|(at, _)| at);
        // Of several with its title (two albums' "Intro") none is known to be it.
        if let (Some(at), None) = (named.next(), named.next()) {
            let listed = Song { video_id: copy.video_id.clone(), ..rest.remove(at).clone() };
            apply_details([copy], &[listed]);
        }
    }
    songs.extend(rest.into_iter().cloned().collect::<Vec<_>>());
}

/// `ranked` in its order, each item as `detailed` has it where it does (a filtered search says more: a
/// song's album and length), then the rest of `detailed`; each `key` once.
fn merged<T>(ranked: Vec<T>, detailed: Vec<T>, key: impl Fn(&T) -> &str) -> Vec<T> {
    let mut detailed: Vec<Option<T>> = detailed.into_iter().map(Some).collect();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(ranked.len() + detailed.len());
    for item in ranked {
        let twin = detailed.iter_mut().find(|d| d.as_ref().is_some_and(|d| key(d) == key(&item))).and_then(Option::take);
        out.push(twin.unwrap_or(item));
    }
    out.extend(detailed.into_iter().flatten());
    out.retain(|x| seen.insert(key(x).to_string()));
    out
}

/// Whether fewer than half of the ids YouTube `listed` were `kept`.
fn mostly_dropped<'a>(listed: &std::collections::HashSet<String>, kept: impl Iterator<Item = &'a String>) -> bool {
    kept.filter(|id| listed.contains(*id)).count() * 2 < listed.len()
}

/// The artists and profiles `songs` credit, each once, in the songs' order.
fn credited(songs: &[Song]) -> Vec<Artist> {
    let mut seen = std::collections::HashSet::new();
    let links = songs.iter().flat_map(|s| &s.artists).filter(|a| !a.id.is_empty() && seen.insert(a.id.as_str()));
    links.map(|a| Artist { id: a.id.clone(), name: a.name.clone(), thumbnail: None }).collect()
}

/// A single swapped pair in a name, corroborated by two suggested searches.
fn corrected_name(query: &str, suggestions: &[String]) -> Option<String> {
    let mut letters: Vec<_> = query.trim().to_lowercase().chars().collect();
    if letters.len() < 5 || !letters.iter().all(|c| c.is_alphanumeric()) {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    let mut corrected = None;
    for name in suggestions.iter().filter_map(|s| s.split_whitespace().next()) {
        let name = name.to_lowercase();
        let Some(i) = letters.iter().copied().zip(name.chars()).position(|(a, b)| a != b) else { continue };
        if i + 1 == letters.len() {
            continue;
        }
        letters.swap(i, i + 1);
        let swapped = letters.iter().copied().eq(name.chars());
        letters.swap(i, i + 1);
        if swapped && !seen.insert(name.clone()) {
            if corrected.as_ref().is_some_and(|other| other != &name) {
                return None;
            }
            corrected = Some(name);
        }
    }
    corrected
}

/// Whether `name` is `query` with at most one edit (two from eight letters on; none below four),
/// ignoring case, spaces and punctuation.
fn close(query: &str, name: &str) -> bool {
    let plain = |s: &str| -> Vec<char> { s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() };
    let (q, n) = (plain(query), plain(name));
    let allowed = match q.len() {
        0..=3 => 0,
        4..=7 => 1,
        _ => 2,
    };
    !q.is_empty() && q.len().abs_diff(n.len()) <= allowed && edits(&q, &n) <= allowed
}

/// The fewest insertions, deletions, substitutions and swaps of neighbors that make `a` into `b`.
fn edits(a: &[char], b: &[char]) -> usize {
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// The signed-in session: its cookies, and whether they changed since the caller last took them.
struct Account {
    cookies: Cookies,
    changed: bool,
    #[cfg(feature = "premium")]
    plans: Arc<premium::Plans>,
}

fn channel_list_request() -> Value {
    json!({ "requestType": "ACCOUNTS_LIST_REQUEST_TYPE_CHANNEL_SWITCHER", "callCircumstance": "SWITCHING_USERS_FULL" })
}

/// How a rotation went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rotated {
    /// The session's cookies are fresh.
    Fresh,
    /// Asked too soon after the last one (429): nothing changed, the session stands.
    TooSoon,
}

/// An artist's page as YouTube's first answer shows it ([`InnerTube::artist_overview`]).
pub struct ArtistOverview(Arc<Overview>);

impl ArtistOverview {
    /// The description and similar artists, which are all there, and the first few releases and songs.
    pub fn page(&self) -> &ArtistPage {
        &self.0.page
    }
}

/// The first page and the requests for its remaining shelves. No raw response is kept.
struct Overview {
    official_channel: bool,
    page: ArtistPage,
    releases: Releases,
    songs: Option<String>,
    /// The songs of the playlist `songs` names, once read.
    listed: Arc<OnceLock<Vec<Song>>>,
    videos: Option<Value>,
}

// Keep the first page intact so a preview cannot change the evidence for matching channels.
enum Releases {
    Shelves(Vec<Value>),
    Grid(Vec<Album>),
}

impl Overview {
    fn parse(v: &Value, id: &str) -> Self {
        Self { official_channel: parse::official_channel(v, id), page: parse::artist(v, id), releases: Releases::Shelves(parse::all_releases(v)), songs: parse::all_songs(v), listed: Arc::default(), videos: parse::all_videos(v) }
    }

    /// The page as far as it is known while the rest is asked: nothing on it moves once the rest comes.
    /// None when that leaves nothing to look at.
    fn first_part(&self) -> Option<ArtistPage> {
        let mut page = self.page.clone();
        if let Releases::Grid(grid) = &self.releases {
            page.albums.clone_from(grid);
        }
        if self.songs.is_some() {
            if let Some(all) = self.listed.get() {
                continued(&mut page.top_songs, all);
            }
            parse::by(&page.artist, &mut page.top_songs);
        } else if self.videos.is_some() {
            // All the channel's videos, newest first, take the place of these.
            page.top_songs.clear();
        }
        (!page.albums.is_empty() || !page.top_songs.is_empty()).then_some(page)
    }
}

const LOOKUP_LIFETIME: Duration = Duration::from_secs(120);

struct Lookup {
    at: Instant,
    overview: Arc<Overview>,
    /// Set only after the release titles confirm the link.
    owner: Option<String>,
}

impl Lookup {
    fn id(&self) -> &str {
        &self.overview.page.artist.id
    }

    fn fresh(&self) -> bool {
        self.at.elapsed() < LOOKUP_LIFETIME
    }
}

#[derive(Default)]
struct ArtistLookups {
    /// Exact artist searches include the two filters used to find namesake channels.
    channels: std::collections::VecDeque<(Instant, String, Vec<Artist>)>,
    pages: std::collections::VecDeque<Lookup>,
    generation: u64,
}

impl ArtistLookups {
    fn clear(&mut self) {
        self.pages.clear();
        self.channels.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    fn get(&self, id: &str) -> Option<Arc<Overview>> {
        self.pages.iter().rev().find(|p| p.id() == id && p.fresh()).map(|p| Arc::clone(&p.overview))
    }

    fn related(&self, id: &str) -> Option<Arc<Overview>> {
        let page = self.pages.iter().rev().find(|p| p.id() == id && p.fresh())?;
        if let Some(owner) = &page.owner {
            return self.get(owner);
        }
        self.pages.iter().find(|p| p.owner.as_deref() == Some(id) && p.fresh()).map(|p| Arc::clone(&p.overview))
    }
}

/// Suggested queries and the matching music on the same response.
#[derive(Clone)]
pub struct Suggestions {
    pub queries: Vec<String>,
    matches: SearchResults,
    query: String,
}

/// What a session's requests share: YouTube's visitor id, without which music videos answer "Sign in to
/// confirm you're not a bot", learned from the first answer; and the account, when signed in.
#[derive(Default)]
pub struct InnerTube {
    country: Option<String>,
    lookups: Mutex<ArtistLookups>,
    #[cfg(feature = "premium")]
    plays: Mutex<premium::PendingPlays>,
    visitor: Mutex<Visitor>,
    guest: Mutex<Guest>,
    account: Mutex<Option<Account>>,
    /// The page id of the channel served as; None for the account's own.
    channel: Mutex<Option<String>>,
}

/// A visitor's session, as a browser that is signed out has one. YouTube refuses searches sent without
/// it from an address it has seen many of (403, after some seconds) and answers those with it.
#[derive(Default)]
struct Guest {
    cookies: Option<Cookies>,
    /// Asked for already, answered or not.
    opened: bool,
    /// When YouTube last refused a new session too.
    refused: Option<Instant>,
}

#[derive(Default)]
struct Visitor {
    id: Option<String>,
    /// Learned from an answer and not yet taken ([`InnerTube::take_new_visitor`]).
    new: bool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl InnerTube {
    /// Sets the two-letter country code for Home, searches and search suggestions.
    /// Use a separate client for each country so cached results stay local to it.
    pub fn with_country(country: &str) -> Self {
        Self { country: Some(country.to_owned()), ..Self::default() }
    }

    fn clear_session_caches(&self) {
        lock(&self.lookups).clear();
        #[cfg(feature = "premium")]
        lock(&self.plays).clear();
    }

    fn visitor(&self) -> Option<String> {
        lock(&self.visitor).id.clone()
    }

    /// Sends `id`, a visitor id YouTube gave before ([`InnerTube::take_new_visitor`]), from the first
    /// request on: the same visitor is served the same feeds.
    pub fn set_visitor(&self, id: Option<String>) {
        *lock(&self.visitor) = Visitor { id, new: false };
        self.clear_session_caches();
    }

    /// The visitor id YouTube gave since the last take, to be kept for the next session's
    /// [`InnerTube::set_visitor`].
    pub fn take_new_visitor(&self) -> Option<String> {
        let mut v = lock(&self.visitor);
        std::mem::take(&mut v.new).then(|| v.id.clone()).flatten()
    }

    /// Signs in with a session's `cookies` (see [`auth`]); None signs out. Nothing is asked: a later
    /// call finds out whether YouTube takes them.
    pub fn set_cookies(&self, cookies: Option<Cookies>) {
        *lock(&self.account) = cookies.map(|cookies| Account {
            cookies,
            changed: false,
            #[cfg(feature = "premium")]
            plans: Arc::default(),
        });
        self.clear_session_caches();
    }

    /// Serves the session as the account's channel with `page_id` ([`Channel::page_id`]); None for its own.
    pub fn set_channel(&self, page_id: Option<String>) {
        *lock(&self.channel) = page_id;
        self.clear_session_caches();
    }

    /// The session's cookies as they are now; None when signed out.
    pub fn cookies(&self) -> Option<Cookies> {
        lock(&self.account).as_ref().map(|a| a.cookies.clone())
    }

    /// The session's cookies when YouTube changed them since the last take: they are to be kept in
    /// place of the old ones at once, or the session may be lost.
    pub fn take_changed(&self) -> Option<Cookies> {
        lock(&self.account).as_mut().filter(|a| a.changed).map(|a| {
            a.changed = false;
            a.cookies.clone()
        })
    }

    fn take_set_cookies(&self, set_cookies: &[String]) {
        if let Some(a) = lock(&self.account).as_mut() {
            a.changed |= a.cookies.merge(set_cookies);
        }
    }

    /// `client`'s answer to `endpoint` once, parsed; an error status is [`Error::Status`]. Learns the
    /// visitor id and, signed in, the rotated cookies.
    async fn call_once<H: Http + Sync>(&self, client: &Client<'_>, http: &H, endpoint: &str, fields: Value) -> Result<Value, H::Error> {
        let cookies = self.cookies().filter(|_| client.signs_in);
        let channel = lock(&self.channel).clone().filter(|_| client.as_channel);
        let guest = client.as_guest.then(|| lock(&self.guest).cookies.clone()).flatten();
        let r = http.send(client.request(endpoint, fields, self.visitor().as_deref(), cookies.as_ref(), channel.as_deref(), guest.as_ref())).await.map_err(Error::Transport)?;
        if cookies.is_some() {
            self.take_set_cookies(&r.set_cookies);
        }
        if !(200..300).contains(&r.status) {
            return Err(Error::Status(r.status));
        }
        let v: Value = serde_json::from_slice(&r.body).map_err(|e| Error::Parse(e.to_string()))?;
        if let Some(id) = v.pointer("/responseContext/visitorData").and_then(Value::as_str).filter(|id| !id.is_empty()) {
            let mut v = lock(&self.visitor);
            if v.id.is_none() {
                *v = Visitor { id: Some(id.to_string()), new: true };
            }
        }
        Ok(v)
    }

    /// [`InnerTube::call_once`]; signed in, an answer refused (401) or given as to a visitor is asked once
    /// more after the cookies are rotated. Refused again after a rotation YouTube accepted, the session
    /// has ended; its cookies stay for the caller to keep.
    async fn call<H: Http + Sync>(&self, client: &Client<'_>, http: &H, endpoint: &str, fields: Value) -> Result<Value, H::Error> {
        let signed = client.signs_in && self.cookies().is_some();
        let refused = |r: &Result<Value, H::Error>| matches!(r, Err(Error::Status(401))) || matches!(r, Ok(v) if parse::logged_out(v));
        let first = self.call_once(client, http, endpoint, fields.clone()).await;
        if !signed || !refused(&first) {
            return first;
        }
        match self.rotate(http).await {
            Ok(Rotated::Fresh) => {}
            Ok(Rotated::TooSoon) | Err(Error::Status(_)) => return Err(Error::Refused),
            Err(e) => return Err(e),
        }
        let again = self.call_once(client, http, endpoint, fields).await;
        if refused(&again) {
            return Err(Error::SignedOut);
        }
        again
    }

    /// Asks Google to rotate the session's cookies, keeping the new ones ([`InnerTube::take_changed`]).
    /// A refusal (401) ends the session; any other failure leaves it as it was.
    pub async fn rotate<H: Http + Sync>(&self, http: &H) -> Result<Rotated, H::Error> {
        let cookies = self.cookies().ok_or(Error::SignedOut)?;
        let request = Request {
            url: ROTATE_URL.into(),
            headers: vec![
                ("Origin".into(), "https://accounts.youtube.com".into()),
                ("Content-Type".into(), "application/json".into()),
                ("Cookie".into(), cookies.header()),
                ("User-Agent".into(), BROWSER_UA.into()),
            ],
            body: Some(ROTATE_BODY.into()),
        };
        let r = http.send(request).await.map_err(Error::Transport)?;
        match r.status {
            200..=299 => {
                self.take_set_cookies(&r.set_cookies);
                Ok(Rotated::Fresh)
            }
            429 => Ok(Rotated::TooSoon),
            401 => {
                self.set_cookies(None);
                Err(Error::SignedOut)
            }
            status => Err(Error::Status(status)),
        }
    }

    /// The Google account's channels, its own and the others it manages, whichever is served now.
    pub async fn channels<H: Http + Sync>(&self, http: &H) -> Result<Vec<Channel>, H::Error> {
        if lock(&self.account).is_none() {
            return Err(Error::SignedOut);
        }
        #[cfg(feature = "premium")]
        let plans = self.plans();
        let answer = self.call(&WEB, http, "account/accounts_list", channel_list_request()).await?;
        #[cfg(feature = "premium")]
        if let Some(plans) = plans {
            plans.update(&answer);
        }
        Ok(parse::channels(&answer))
    }

    /// The signed-in account's name, as YouTube shows it; [`Error::SignedOut`] when the cookies are no
    /// account's.
    pub async fn account_name<H: Http + Sync>(&self, http: &H) -> Result<String, H::Error> {
        if self.cookies().is_none() {
            return Err(Error::SignedOut);
        }
        let v = self.call(&WEB_REMIX, http, "account/account_menu", json!({})).await?;
        parse::account_name(&v).ok_or(Error::SignedOut)
    }

    /// YouTube rejects an entire field mask if one field has been retired.
    async fn masked<H: Http + Sync>(&self, base: Client<'_>, http: &H, endpoint: &str, body: Value, fields: &'static str) -> Result<Value, H::Error> {
        let client = Client { fields: Some(fields), ..base };
        match self.call(&client, http, endpoint, body.clone()).await {
            Err(Error::Status(400)) => self.call(&base, http, endpoint, body).await,
            result => result,
        }
    }

    /// What matches `query`, as music.youtube.com finds it: the unfiltered search (its top result and
    /// every kind ranked together: videos, profiles and playlists too), then the songs, albums and
    /// artists of a filtered search each (one page, about 20, of each) that it lacks; `more` holds the
    /// tokens [`Self::search_more`] reads the songs' and albums' next pages with. Asked side by side;
    /// then, side by side too, the lengths the unfiltered rows do not show and the added artists' pictures.
    pub async fn search<H: Http + Sync>(&self, http: &H, query: &str) -> Result<SearchResults, H::Error> {
        self.search_results(http, query, Search::<fn(&SearchResults)>::All(None)).await
    }

    /// Runs [`InnerTube::search`] alongside a best-effort preview from YouTube Music's
    /// suggestions. The full search wins ties and never waits for the preview.
    pub async fn search_progressive<H: Http + Sync>(&self, http: &H, query: &str, preview: impl FnOnce(SearchResults)) -> Result<SearchResults, H::Error> {
        let mut full = std::pin::pin!(self.search(http, query));
        let mut early = std::pin::pin!(async {
            let Ok(page) = self.search_suggestions(http, query).await else { return };
            if let Some(found) = self.search_preview(http, page).await {
                let artist = found.preview_artist(query).map(str::to_owned);
                preview(found);
                // The same overview can verify a namesake and open the artist, whose full list of
                // songs takes YouTube as long as the page did.
                if let Some(id) = artist {
                    if let Ok(overview) = self.remembered_overview(http, &id).await {
                        let (list, listed) = (overview.songs.clone(), Arc::clone(&overview.listed));
                        // Not held while waiting: the search fills in the lengths of a page only it holds.
                        drop(overview);
                        self.listed_songs(http, list.as_deref(), &listed).await;
                    }
                }
            }
        });
        let mut done = None;
        std::future::poll_fn(|cx| {
            let result = full.as_mut().poll(cx);
            if result.is_pending() {
                advance(early.as_mut(), &mut done, cx);
            }
            result
        }).await
    }

    /// One request for both typeahead and the initial music rows. Call
    /// [`Self::search_preview`] to fill in missing durations before showing songs.
    pub async fn search_suggestions<H: Http + Sync>(&self, http: &H, query: &str) -> Result<Suggestions, H::Error> {
        let answer = self.suggestion_page(http, query).await?;
        let queries = parse::suggestions(&answer);
        let mut matches = parse::suggested_results(&answer, query);
        // An alternative spelling such as Björk must appear as both a suggested
        // query and an official artist on this same page.
        if matches == SearchResults::default() && query.is_ascii() {
            let typed = query.trim().to_ascii_lowercase();
            let mut alternatives = queries.iter().filter(|name| {
                !name.is_ascii() && name.chars().count() == typed.len() && close(&typed, name)
                    && name.chars().zip(typed.chars()).all(|(a, b)| !a.is_ascii() || a.eq_ignore_ascii_case(&b))
            });
            if let Some(name) = alternatives.next().filter(|_| alternatives.next().is_none()) {
                let mut artists = parse::suggested_results(&answer, name).artists;
                artists.retain(|a| link::same_name(&a.name, name));
                if artists.len() == 1 {
                    matches.artists = artists;
                }
            }
        }
        Ok(Suggestions { queries, matches, query: query.into() })
    }

    /// The usable matches from a suggestion page, with a spelling correction or song
    /// lengths fetched only when the page has no ready matches.
    pub async fn search_preview<H: Http + Sync>(&self, http: &H, page: Suggestions) -> Option<SearchResults> {
        let mut found = page.matches;
        if found == SearchResults::default() {
            let name = corrected_name(&page.query, &page.queries)?;
            let retry = self.suggestion_page(http, &name).await.ok()?;
            found = parse::suggested_results(&retry, &name);
            found.artists.retain(|a| link::same_name(&a.name, &name));
            if found.artists.len() != 1 {
                return None;
            }
        }
        // Ready artists and albums can appear without waiting for song lengths.
        let ids: Vec<_> = found.songs.iter().filter(|s| s.duration == 0).map(|s| &s.video_id).collect();
        if found.artists.is_empty() && found.albums.is_empty() && !ids.is_empty() {
            let client = Client { fields: Some(QUEUE_FIELDS), ..WEB_REMIX };
            if let Ok(queue) = self.call_once(&client, http, "music/get_queue", json!({ "videoIds": ids })).await {
                apply_details(&mut found.songs, &parse::preview_queue(&queue));
            }
        }
        found.songs.retain(|s| s.duration > 0 && !s.live);
        (found != SearchResults::default()).then_some(found)
    }

    /// [`InnerTube::search`], with `first` given what the first requests found, while lengths and pictures
    /// are still being looked up: its albums and playlists are final, some songs lack their lengths and some
    /// artists their pictures.
    pub async fn search_in_parts<H: Http + Sync>(&self, http: &H, query: &str, first: impl FnOnce(&SearchResults)) -> Result<SearchResults, H::Error> {
        self.search_results(http, query, Search::All(Some(first))).await
    }

    /// Like [`Self::search_in_parts`] for clients that resolve missing artist
    /// pictures on demand with [`Self::artist_header`].
    pub async fn search_listing<H: Http + Sync>(&self, http: &H, query: &str, first: impl FnOnce(&SearchResults)) -> Result<SearchResults, H::Error> {
        self.search_results(http, query, Search::Listing(first)).await
    }

    /// The songs `query` names (an artist and a title), in one request when the songs filter knows them:
    /// for looking up many songs in a row, as YouTube turns away an address that asks too much. When none
    /// of them is by the name and the artist asked for, [`Self::search_tracks`] looks further, among
    /// videos and uploads too.
    pub async fn find_tracks<H: Http + Sync>(&self, http: &H, query: &str) -> Result<SearchResults, H::Error> {
        self.ensure_guest(http).await;
        let mut found = parse::search(&self.search_page(http, query, SONGS).await?);
        let wanted = relevance::Query::new(query);
        if !found.songs.iter().any(|s| wanted.names(s)) {
            return self.search_tracks(http, query).await;
        }
        wanted.arrange(&mut found.songs, &[]);
        self.fill_lengths(http, &mut found.songs).await;
        Ok(found)
    }

    /// Songs and playlists only. The artist filter still identifies the channels to credit.
    pub async fn search_tracks<H: Http + Sync>(&self, http: &H, query: &str) -> Result<SearchResults, H::Error> {
        self.search_results(http, query, Search::<fn(&SearchResults)>::Tracks).await
    }

    /// The next page of a search's songs or albums, from the token [`SearchResults::more`] gave (or the
    /// previous page's): about 20 more in YouTube's order, some perhaps already on an earlier page. Its
    /// `more` holds the token of the page after it, of the same kind, or none at the end.
    pub async fn search_more<H: Http + Sync>(&self, http: &H, token: &str) -> Result<SearchResults, H::Error> {
        self.ensure_guest(http).await;
        let body = json!({ "continuation": token });
        let (v, marks) = both(self.guest_search(http, body.clone(), SEARCH_MORE_FIELDS), self.account_search(http, body, SEARCH_MORE_FIELDS)).await;
        let v = v?;
        let mut found = parse::search_more(&v);
        mark_liked(&mut found.songs, marks.map(|m| parse::search_more(&m).songs));
        let next = parse::search_more_next(&v);
        if !found.songs.is_empty() {
            found.more.songs = next;
        } else if !found.albums.is_empty() {
            found.more.albums = next;
        }
        Ok(found)
    }

    /// The songs `query` names, found through their artist's page, and the albums they are on: `whole`, the
    /// artist the whole query names, or one that some of its words do, whose releases then have the other
    /// words' title. Several requests, for a query no search answers.
    async fn by_artist<H: Http + Sync>(&self, http: &H, query: &str, whole: Option<Artist>) -> (Vec<Song>, Vec<Album>) {
        if let Some(artist) = whole {
            return (self.lookup_artist(http, &artist.id).await.map(|o| o.page.top_songs.clone()).unwrap_or_default(), Vec::new());
        }
        let splits = relevance::split(query);
        let answers = join_all(splits.iter().map(|(name, _)| self.search_page(http, name, ARTISTS)).collect()).await;
        let mut named: Vec<(Artist, relevance::Query)> = Vec::new();
        for ((name, title), answer) in splits.iter().zip(answers) {
            let Some(artist) = answer.ok().and_then(|v| parse::search(&v).artists.into_iter().find(|a| link::same_name(name, &a.name))) else { continue };
            if named.len() < NAMED_ARTISTS && !named.iter().any(|(a, _)| a.id == artist.id) {
                named.push((artist, relevance::Query::new(title)));
            }
        }
        let looked = join_all(named.iter().map(|(artist, title)| async move {
            let Ok(overview) = self.lookup_artist(http, &artist.id).await else { return Default::default() };
            let songs: Vec<Song> = overview.page.top_songs.iter().filter(|s| title.titles(&s.title)).cloned().collect();
            let mut albums = overview.page.albums.clone();
            if songs.is_empty() && !albums.iter().any(|a| title.titles(&a.title)) {
                self.release_shelves(http, &mut albums, &overview).await;
            }
            albums.retain(|a| title.titles(&a.title));
            albums.truncate(1);
            (songs, albums)
        }).collect::<Vec<_>>()).await;
        // The longest name that led to something is the artist.
        let Some(at) = looked.iter().position(|(songs, albums): &(Vec<Song>, Vec<Album>)| !songs.is_empty() || !albums.is_empty()) else { return Default::default() };
        let (mut songs, mut albums) = looked.into_iter().nth(at).unwrap_or_default();
        // An artist's page leaves out whose releases they are.
        let artist = &named[at].0;
        for a in albums.iter_mut().filter(|a| a.artists.is_empty()) {
            a.artists = vec![ArtistLink { id: artist.id.clone(), name: artist.name.clone() }];
            a.artist.clone_from(&artist.name);
        }
        if let (true, Some(album)) = (songs.is_empty(), albums.first()) {
            songs = self.album(http, &album.id).await.map(|page| page.songs).unwrap_or_default();
            songs.retain(|s| named[at].1.titles(&s.title));
            for s in songs.iter_mut().filter(|s| s.album.is_none()) {
                s.album = Some(AlbumLink { id: album.id.clone(), name: album.title.clone() });
            }
        }
        (songs, albums)
    }

    async fn search_results<H: Http + Sync>(&self, http: &H, query: &str, scope: Search<impl FnOnce(&SearchResults)>) -> Result<SearchResults, H::Error> {
        let tracks_only = matches!(scope, Search::Tracks);
        let listing = matches!(scope, Search::Listing(_));
        let generation = lock(&self.lookups).generation;
        self.ensure_guest(http).await;
        let ask = |filter| async move {
            if tracks_only && filter == ALBUMS {
                return Ok::<_, Error<H::Error>>((SearchResults::default(), std::collections::HashSet::new()));
            }
            let marks = async {
                // The kinds that list songs: only a song is marked as liked.
                if filter == EVERY_KIND || filter == SONGS { self.account_search(http, search_body(query, filter), SEARCH_FIELDS).await } else { None }
            };
            let (v, marks) = both(self.search_page(http, query, filter), marks).await;
            let v = v?;
            let profiles = if filter == ALBUMS { Default::default() } else { parse::profile_ids(&v) };
            let mut found = parse::search(&v);
            mark_liked(&mut found.songs, marks.map(|m| parse::search(&m).songs));
            // One page of each kind: a caller asks the next with `search_more` when it needs it.
            if filter == SONGS {
                found.more.songs = parse::search_next(&v);
            } else if filter == ALBUMS {
                found.more.albums = parse::search_next(&v);
            }
            Ok((found, profiles))
        };
        // A video in the unfiltered answer needs a queue lookup even when
        // the songs filter is still in flight. Start that batch immediately.
        let mut all = std::pin::pin!(ask(EVERY_KIND));
        let mut tracks = std::pin::pin!(ask(SONGS));
        let mut albums = std::pin::pin!(ask(ALBUMS));
        let mut artists = std::pin::pin!(ask(ARTISTS));
        let (mut filtered, mut al, mut ar) = (None, None, None);
        let (mut all, mut profiles) = std::future::poll_fn(|cx| {
            let result = all.as_mut().poll(cx);
            advance(tracks.as_mut(), &mut filtered, cx);
            advance(albums.as_mut(), &mut al, cx);
            advance(artists.as_mut(), &mut ar, cx);
            result
        }).await?;
        let early_ids = if filtered.is_none() && all.songs.iter().any(|s| s.video && s.duration == 0) {
            missing_ids(all.songs.iter())
        } else {
            Vec::new()
        };
        let mut early = std::pin::pin!(self.details(http, early_ids.clone()));
        let mut fetched = None;
        let (s, song_profiles) = match filtered {
            Some(ready) => ready?,
            None => std::future::poll_fn(|cx| {
                advance(early.as_mut(), &mut fetched, cx);
                advance(albums.as_mut(), &mut al, cx);
                advance(artists.as_mut(), &mut ar, cx);
                tracks.as_mut().poll(cx)
            }).await?,
        };
        let channel_credits: Vec<_> = all.songs.iter().flat_map(|s| &s.artists)
            .filter(|a| !tracks_only && link::same_name(query, &a.name)).cloned().collect();
        profiles.extend(song_profiles);
        // What the query names leads, then YouTube Music's songs in the whole search's order.
        let mut songs_more = s.more.songs;
        let listed: std::collections::HashSet<String> = s.songs.iter().map(|s| s.video_id.clone()).collect();
        let mut songs = merged(all.songs, s.songs, |s| &s.video_id);
        let wanted = relevance::Query::new(query);
        // YouTube took a rare name for one it knows better, which it does less when the name comes first:
        // asked once more, the other way round.
        if !songs.iter().any(|s| wanted.surely(s)) {
            let turned = relevance::turned(query);
            let asked = turned.iter().map(|q| both(self.search_page(http, q, SONGS), self.account_search(http, search_body(q, SONGS), SEARCH_FIELDS)));
            for (v, marks) in join_all(asked.collect()).await {
                let Ok(v) = v else { continue };
                let mut more = parse::search(&v).songs;
                mark_liked(&mut more, marks.map(|m| parse::search(&m).songs));
                songs = merged(songs, more, |s| &s.video_id);
            }
        }
        // Nor then: an artist few listen to is in no answer but the artists', under the name alone.
        if !songs.iter().any(|s| wanted.nearly(s)) {
            if ar.is_none() {
                ar = Some(artists.as_mut().await);
            }
            let whole = ar.iter().flatten().flat_map(|(found, _)| &found.artists).find(|a| link::same_name(query, &a.name)).cloned();
            let (by_name, on) = self.by_artist(http, query, whole).await;
            songs = merged(by_name, songs, |s| &s.video_id);
            for a in on.into_iter().filter(|_| !tracks_only) {
                if !all.albums.iter().any(|b| b.id == a.id) {
                    all.albums.insert(0, a);
                }
            }
        }
        // An album is asked for: its songs are, of which a search has only some.
        if let Some(album) = wanted.album_meant(&songs, &all.albums).filter(|_| !tracks_only) {
            if al.is_none() {
                al = Some(albums.as_mut().await);
            }
            let listed = al.iter().flatten().flat_map(|(found, _)| &found.albums).cloned().collect::<Vec<_>>();
            let album = relevance::plain_edition(album, &listed);
            if let Ok(page) = self.album(http, &album.id).await {
                let on = AlbumLink { id: album.id.clone(), name: album.title.clone() };
                let tracks = page.songs.into_iter().map(|s| Song { album: Some(s.album.unwrap_or_else(|| on.clone())), ..s }).collect();
                songs = merged(tracks, songs, |s| &s.video_id);
            }
        }
        let answered = wanted.arrange(&mut songs, &all.albums);
        // Its first page is mostly padding already: the pages after it are nothing else.
        if mostly_dropped(&listed, songs.iter().map(|s| &s.video_id)) {
            songs_more = None;
        }
        let mut playlists = all.playlists;
        if let Some(a) = &answered {
            a.playlists(&mut playlists);
        }
        let ids = missing_ids(songs.iter().filter(|s| !early_ids.contains(&s.video_id)));
        let details = std::sync::OnceLock::new();
        let lengths = async {
            let earlier = async {
                match fetched {
                    Some(rows) => rows,
                    None => early.await,
                }
            };
            let (mut known, extra) = both(earlier, self.details(http, ids)).await;
            known.extend(extra);
            let _ = details.set(known);
        };
        let listings = async {
            // Only a song credited to a profile can need the artist filter to resolve its owner.
            if tracks_only && !songs.iter().flat_map(|s| &s.artists).any(|a| profiles.contains(&a.id)) {
                return Ok(SearchResults { songs, playlists, more: SearchMore { songs: songs_more, albums: None }, ..Default::default() });
            }
            // The unfiltered rows can already name both an artist and a channel.
            // Start those pages now. The complete artist list still decides the match.
            let credited = credited(&songs);
            let early = if ar.is_none() && !profiles.is_empty() {
                let extra = credited.iter().filter(|a| !all.artists.iter().any(|b| b.id == a.id));
                let listed = all.artists.iter().chain(extra).filter(|a| close(query, &a.name));
                link::candidates(listed, &profiles, query, tracks_only.then_some(songs.as_slice()))
            } else {
                Vec::new()
            };
            let mut pending = early.iter().map(|a| (a.id.as_str(), Box::pin(self.lookup_artist(http, &a.id)), None)).collect::<Vec<_>>();
            let (ar, artist_profiles) = match ar {
                Some(ready) => ready?,
                None => std::future::poll_fn(|cx| {
                    let result = artists.as_mut().poll(cx);
                    if result.is_pending() {
                        for (_, page, answer) in &mut pending {
                            advance(page.as_mut(), answer, cx);
                        }
                    }
                    result
                }).await?,
            };
            let remaining_albums = async {
                match al {
                    Some(ready) => ready,
                    None => albums.await,
                }
            };
            profiles.extend(artist_profiles);
            // YouTube's artists in its order, then every artist and profile a found song credits: YouTube's
            // list misses them when the query is misspelled, and never lists a profile that only uploads
            // videos. Those the first song credits or named as the query, give or take a typo, come first of
            // these, with their pages' pictures.
            let mut artists = merged(all.artists, ar.artists, |a| &a.id);
            if !tracks_only && artists.iter().any(|a| !profiles.contains(&a.id) && link::same_name(query, &a.name)) {
                let mut channels: Vec<_> = artists.iter().filter(|a| profiles.contains(&a.id) && link::same_name(query, &a.name)).cloned().collect();
                for a in channel_credits {
                    if profiles.contains(&a.id) && !artists.iter().chain(&channels).any(|b| b.id == a.id) {
                        channels.push(Artist { id: a.id, name: a.name, thumbnail: None });
                    }
                }
                let mut recent = lock(&self.lookups);
                if recent.generation == generation {
                    recent.channels.retain(|(at, name, _)| at.elapsed() < LOOKUP_LIFETIME && !link::same_name(name, query));
                    recent.channels.push_front((Instant::now(), query.trim().into(), channels));
                    recent.channels.truncate(8);
                }
            }
            let leading: Vec<String> = songs.first().map(|s| s.artists.iter().map(|a| a.id.clone()).collect()).unwrap_or_default();
            let unlisted = credited.into_iter().filter(|a| !artists.iter().any(|b| b.id == a.id));
            let (mut pictured, mut others): (Vec<Artist>, Vec<Artist>) = unlisted.partition(|a| leading.contains(&a.id) || close(query, &a.name));
            if let Some(a) = &answered {
                for list in [&mut artists, &mut pictured, &mut others] {
                    a.artists(list, query);
                }
            }
            // An artist's own channel is the artist to whoever searches: its videos are the artist's.
            let listed = artists.iter().chain(&pictured).chain(&others);
            let mut found = SearchResults { songs, playlists, more: SearchMore { songs: songs_more, albums: None }, ..Default::default() };
            let alike = link::candidates(listed, &profiles, query, tracks_only.then_some(found.songs.as_slice()));
            // Full pages already supply the pictures of the artists being matched.
            let portraits = pictured.iter().filter(|a| matches!(scope, Search::All(_)) && a.thumbnail.is_none() && !alike.iter().any(|b| b.id == a.id))
                .map(|a| a.id.clone()).collect::<Vec<_>>();
            let photos = join_all(portraits.iter().map(|id| self.artist_header(http, id)).collect());
            let credits = async {
                // Checking the credits needs no album results.
                let requests = alike.iter().map(|a| {
                    let started = pending.iter().position(|(id, ..)| *id == a.id).map(|i| pending.swap_remove(i));
                    async move {
                        match started {
                            Some((_, _, Some(answer))) => answer,
                            Some((_, page, None)) => page.await,
                            None => self.lookup_artist(http, &a.id).await,
                        }
                    }
                });
                let (answers, albums) = both(join_all(requests.collect()), remaining_albums).await;
                let looked: Vec<_> = answers.into_iter().flatten().collect();
                let linked = self.linked_channels(&alike, &profiles, &looked);
                if !tracks_only {
                    let albums = albums?.0;
                    let listed = albums.albums.iter().map(|a| a.id.clone()).collect();
                    found.albums = merged(all.albums, albums.albums, |a| &a.id);
                    if let Some(a) = &answered {
                        a.albums(&mut found.albums);
                    }
                    found.more.albums = albums.more.albums.filter(|_| !mostly_dropped(&listed, found.albums.iter().map(|a| &a.id)));
                }
                for list in [&mut artists, &mut pictured, &mut others] {
                    list.retain(|a| !linked.iter().any(|(channel, _)| channel.id == a.id));
                }
                for (channel, artist) in &linked {
                    link::credit(&mut found.songs, channel, artist);
                }
                for a in pictured.iter_mut().filter(|a| a.thumbnail.is_none()) {
                    a.thumbnail = looked.iter().find(|p| p.page.artist.id == a.id).and_then(|p| p.page.artist.thumbnail.clone());
                }
                // Keep a verified typo match in the first few artists even on a short results page.
                if let Some((_, artist)) = linked.iter().find(|(_, a)| close(query, &a.name) && found.songs.first().is_some_and(|s| s.artists.iter().any(|c| c.id == a.id))) {
                    for list in [&mut artists, &mut pictured, &mut others] {
                        list.retain(|a| a.id != artist.id);
                    }
                    artists.insert(0, artist.clone());
                }
                if let Search::All(Some(first)) | Search::Listing(first) = scope {
                    let mut part = SearchResults { artists: artists.iter().chain(&pictured).chain(&others).cloned().collect(), ..found.clone() };
                    if let Some(known) = details.get() {
                        apply_details(&mut part.songs, known);
                    }
                    first(&part);
                }
                Ok::<_, Error<H::Error>>(())
            };
            let (checked, photos) = both(credits, photos).await;
            checked?;
            for header in photos.into_iter().flatten() {
                if let Some(artist) = pictured.iter_mut().find(|a| a.id == header.id) {
                    artist.thumbnail = header.thumbnail;
                }
            }
            if !tracks_only {
                artists.extend(pictured);
                artists.extend(others);
                found.artists = artists;
            }
            Ok::<_, Error<H::Error>>(found)
        };
        // The listing callback can start background album requests. Give song
        // details a connection first.
        let mut found = if listing {
            both(lengths, listings).await.1?
        } else {
            both(listings, lengths).await.0?
        };
        if let Some(known) = details.get() {
            apply_details(&mut found.songs, known);
        }
        // A preview can finish the artist overview before the search knows the lengths.
        let mut recent = lock(&self.lookups);
        if recent.generation == generation && !recent.pages.is_empty() {
            let pages = recent.pages.iter_mut().filter(|p| p.fresh() && !p.overview.page.albums.is_empty())
                .filter_map(|p| Arc::get_mut(&mut p.overview));
            apply_details(pages.flat_map(|p| &mut p.page.top_songs), &found.songs);
        }
        Ok(found)
    }

    /// Both the suggestions and the full results use the same search market.
    async fn search_request<H: Http + Sync>(&self, http: &H, endpoint: &str, body: Value, fields: &'static str) -> Result<Value, H::Error> {
        let region = self.country.as_deref().map(|code| ("gl", code));
        self.masked(Client { extra: region.as_slice(), ..WEB_REMIX }, http, endpoint, body, fields).await
    }

    /// Opens a new visitor's session; the old one stays when YouTube gives none.
    async fn open_guest<H: Http + Sync>(&self, http: &H) {
        let request = Request { url: GUEST_SESSION_URL.into(), ..Request::default() };
        // Unanswered, or left by a search typed over, the next search asks.
        let Ok(answer) = http.send(request).await else { return };
        let mut cookies = Cookies::default();
        let given = cookies.merge(&answer.set_cookies);
        let mut guest = lock(&self.guest);
        guest.opened = true;
        if given {
            guest.cookies = Some(cookies);
        }
    }

    /// Before searches, which may go out together: opens the visitor's session when there is none yet.
    async fn ensure_guest<H: Http + Sync>(&self, http: &H) {
        let opened = lock(&self.guest).opened;
        if !opened {
            self.open_guest(http).await;
        }
    }

    /// Whether YouTube lately refused a visitor's searches in a new session too. Each refusal takes it
    /// seconds, so a signed-in search then goes straight to the account.
    fn guest_refused(&self) -> bool {
        lock(&self.guest).refused.is_some_and(|at| at.elapsed() < GUEST_REFUSED)
    }

    /// A search asked as a visitor, signed in too: YouTube leaves songs out of an account's answer that
    /// it gives everyone else (Pan-Pot's "Sleepless", New Order's "Blue Monday" on 2026-12-28). Refused,
    /// it is asked once more in a new session, then, signed in, through the account.
    async fn guest_search<H: Http + Sync>(&self, http: &H, body: Value, fields: &'static str) -> Result<Value, H::Error> {
        let region = self.country.as_deref().map(|code| ("gl", code));
        let guest = Client { extra: region.as_slice(), signs_in: false, as_channel: false, as_guest: true, ..WEB_REMIX };
        let signed_in = self.cookies().is_some();
        let lately = self.guest_refused();
        if signed_in && lately {
            return self.search_request(http, "search", body, fields).await;
        }
        let sent = lock(&self.guest).cookies.clone();
        let mut answer = self.masked(guest, http, "search", body.clone(), fields).await;
        if matches!(answer, Err(Error::Status(s)) if refused(s)) && !lately {
            // A search beside this one may have opened a new session already.
            if lock(&self.guest).cookies == sent {
                self.open_guest(http).await;
            }
            if lock(&self.guest).cookies != sent {
                answer = self.masked(guest, http, "search", body.clone(), fields).await;
                if matches!(answer, Err(Error::Status(s)) if refused(s)) {
                    lock(&self.guest).refused = Some(Instant::now());
                }
            }
        }
        match answer {
            Err(Error::Status(s)) if refused(s) && signed_in => self.search_request(http, "search", body, fields).await,
            answer => answer,
        }
    }

    /// The account's own answer to a search, for what only it says: which songs are liked. None signed
    /// out, or when it fails: the search stands without it.
    async fn account_search<H: Http + Sync>(&self, http: &H, body: Value, fields: &'static str) -> Option<Value> {
        self.cookies()?;
        if self.guest_refused() {
            // The search itself is the account's, likes included.
            return None;
        }
        self.search_request(http, "search", body, fields).await.ok()
    }

    /// One page of `query`'s search, of the kinds `filter` asks for (all of them unset).
    fn search_page<'a, H: Http + Sync>(&'a self, http: &'a H, query: &str, filter: Option<&str>) -> impl Future<Output = Result<Value, H::Error>> + 'a {
        self.guest_search(http, search_body(query, filter), SEARCH_FIELDS)
    }

    /// The artists and profiles a search of `name` finds: those it lists and those its songs credit.
    async fn artists_named<H: Http + Sync>(&self, http: &H, name: &str, channels: bool) -> Result<Vec<Artist>, H::Error> {
        self.ensure_guest(http).await;
        let Ok([all, listed]) = <[_; 2]>::try_from(join_all(vec![self.search_page(http, name, EVERY_KIND), self.search_page(http, name, ARTISTS)]).await) else { unreachable!("two asked, two answered") };
        let (all, listed) = (all?, listed?);
        let mut profiles = parse::profile_ids(&all);
        profiles.extend(parse::profile_ids(&listed));
        let (all, listed) = (parse::search(&all), parse::search(&listed));
        let mut artists = merged(all.artists, listed.artists, |a| &a.id);
        let unlisted: Vec<Artist> = credited(&all.songs).into_iter().filter(|a| !artists.iter().any(|b| b.id == a.id)).collect();
        artists.extend(unlisted);
        artists.retain(|a| profiles.contains(&a.id) == channels);
        Ok(artists)
    }

    async fn lookup_artist<H: Http + Sync>(&self, http: &H, id: &str) -> Result<Arc<Overview>, H::Error> {
        let generation = {
            let recent = lock(&self.lookups);
            if let Some(page) = recent.get(id) {
                return Ok(page);
            }
            recent.generation
        };
        let overview = Arc::new(Overview::parse(&self.artist_page(http, id).await?, id));
        self.remember_overview(&overview, generation);
        Ok(overview)
    }

    fn remember_overview(&self, overview: &Arc<Overview>, generation: u64) {
        let id = &overview.page.artist.id;
        let mut recent = lock(&self.lookups);
        if recent.generation == generation && !overview.page.artist.name.is_empty() && recent.get(id).is_none() {
            recent.pages.retain(Lookup::fresh);
            if recent.pages.len() == 32 {
                recent.pages.pop_front();
            }
            recent.pages.push_back(Lookup { at: Instant::now(), overview: Arc::clone(overview), owner: None });
        }
    }

    /// Match only complete, unambiguous groups of namesakes.
    fn linked_channels(&self, alike: &[Artist], profiles: &std::collections::HashSet<String>, pages: &[Arc<Overview>]) -> Vec<(Artist, Artist)> {
        let mut linked = Vec::new();
        let channels = || pages.iter().filter(|p| profiles.contains(&p.page.artist.id));
        for channel in channels() {
            let missing = alike.iter().any(|a| link::same_name(&a.name, &channel.page.artist.name)
                && !pages.iter().any(|p| p.page.artist.id == a.id && !p.page.artist.name.is_empty()));
            let mut owners = pages.iter().filter(|a| !profiles.contains(&a.page.artist.id) && link::is_channel_of(&a.page, &channel.page));
            // Both clients can open just one channel from an artist page.
            let owner = owners.next().filter(|a| !missing && owners.next().is_none()
                && !channels().any(|c| !Arc::ptr_eq(c, channel) && link::is_channel_of(&a.page, &c.page)));
            if let Some(entry) = lock(&self.lookups).pages.iter_mut().find(|e| Arc::ptr_eq(&e.overview, channel)) {
                entry.owner = owner.map(|a| a.page.artist.id.clone());
            }
            if let Some(owner) = owner {
                linked.push((channel.page.artist.clone(), owner.page.artist.clone()));
            }
        }
        linked
    }

    /// The own channel ([`link`]) of the artist `page` shows, with its videos credited to the artist:
    /// a search of the artist's name, the first page of up to two profiles named alike, then the
    /// channel's whole page. None for a page without releases (a channel's).
    pub async fn channel_of<H: Http + Sync>(&self, http: &H, page: &ArtistPage) -> Result<Option<ArtistPage>, H::Error> {
        if page.albums.is_empty() {
            return Ok(None);
        }
        let candidates = self.related_pages(http, page).await?;
        Ok(self.finish_channel(http, page, candidates).await)
    }

    async fn finish_channel<H: Http + Sync>(&self, http: &H, page: &ArtistPage, candidates: Vec<Arc<Overview>>) -> Option<ArtistPage> {
        let answer = Self::linked(page, candidates)?;
        let mut channel = answer.page.clone();
        self.complete_artist(http, &mut channel, &answer).await;
        link::credit(&mut channel.top_songs, &channel.artist, &page.artist);
        Some(channel)
    }

    /// The artist whose own channel ([`link`]) `channel` is: a search of its name, then the first page
    /// of up to two artists named alike. None for a page with releases (an artist's).
    pub async fn artist_of<H: Http + Sync>(&self, http: &H, channel: &ArtistPage) -> Result<Option<Artist>, H::Error> {
        if !channel.albums.is_empty() {
            return Ok(None);
        }
        let found = Self::linked(channel, self.related_pages(http, channel).await?);
        Ok(found.map(|p| p.page.artist.clone()))
    }

    async fn related_pages<H: Http + Sync>(&self, http: &H, page: &ArtistPage) -> Result<Vec<Arc<Overview>>, H::Error> {
        let artist = &page.artist;
        let channels = !page.albums.is_empty();
        let known = {
            let recent = lock(&self.lookups);
            if let Some(known) = recent.related(&artist.id) {
                return Ok(vec![known]);
            }
            recent.channels.iter().find(|(at, name, _)| {
                channels && at.elapsed() < LOOKUP_LIFETIME && link::same_name(name, &artist.name)
            }).map(|(_, _, candidates)| candidates.clone())
        };
        let found = match known {
            Some(found) => found,
            None => self.artists_named(http, &artist.name, channels).await?,
        };
        let alike = link::named_alike(artist, &found).map(|a| self.lookup_artist(http, &a.id));
        let answers = join_all(alike.collect()).await;
        // An unanswered namesake could make the match ambiguous.
        Ok(answers.into_iter().collect::<std::result::Result<Vec<_>, _>>().unwrap_or_default())
    }

    fn linked(page: &ArtistPage, candidates: Vec<Arc<Overview>>) -> Option<Arc<Overview>> {
        let mut matches = candidates.into_iter().filter(|p| if page.albums.is_empty() {
            link::is_channel_of(&p.page, page)
        } else {
            link::is_channel_of(page, &p.page)
        });
        let one = matches.next()?;
        matches.next().is_none().then_some(one)
    }

    async fn browse<H: Http + Sync>(&self, http: &H, id: &str) -> Result<Value, H::Error> {
        self.call(&WEB_REMIX, http, "browse", json!({ "browseId": id })).await
    }

    /// Album and playlist pages share a header and a shelf of tracks.
    async fn record<H: Http + Sync>(&self, http: &H, id: &str) -> Result<Value, H::Error> {
        self.masked(WEB_REMIX, http, "browse", json!({ "browseId": id }), RECORD_FIELDS).await
    }

    /// Album `id` (`MPREb_...`) and its songs. A video row's credits identify the recording.
    /// When credits are missing, look up the recording on the album's own playlist.
    pub async fn album<H: Http + Sync>(&self, http: &H, id: &str) -> Result<AlbumPage, H::Error> {
        let v = self.record(http, id).await?;
        let mut page = parse::album(&v, id);
        let (Some(list), true) = (parse::album_playlist(&v), page.songs.iter().any(|s| s.video)) else { return Ok(page) };
        let Ok(answer) = self.record(http, &format!("VL{list}")).await else { return Ok(page) };
        let (listed, _) = parse::playlist(&answer, list);
        for s in page.songs.iter_mut().filter(|s| s.video) {
            if let Some(song) = song_of_video(s, &listed.songs) {
                (s.video_id, s.video) = (song.video_id.clone(), false);
                s.explicit |= song.explicit;
                if song.duration > 0 {
                    s.duration = song.duration;
                }
            }
        }
        Ok(page)
    }

    async fn artist_page<H: Http + Sync>(&self, http: &H, id: &str) -> Result<Value, H::Error> {
        self.masked(WEB_REMIX, http, "browse", json!({ "browseId": id }), ARTIST_PAGE_FIELDS).await
    }

    /// An artist header for clients that ask for the release list separately.
    /// Keep the overview so the following request can use its shelves.
    pub async fn artist_summary<H: Http + Sync>(&self, http: &H, id: &str) -> Result<Artist, H::Error> {
        Ok(self.remembered_overview(http, id).await?.page.artist.clone())
    }

    /// [`Self::direct_overview`], kept for the requests that follow.
    async fn remembered_overview<H: Http + Sync>(&self, http: &H, id: &str) -> Result<Arc<Overview>, H::Error> {
        let generation = lock(&self.lookups).generation;
        let overview = self.direct_overview(http, id).await?;
        self.remember_overview(&overview, generation);
        // A search beside this one may have kept its own copy first.
        let kept = lock(&self.lookups).get(id);
        Ok(kept.unwrap_or(overview))
    }

    /// The artist's name and picture in one request, even on a channel with hundreds of uploads.
    pub async fn artist_header<H: Http + Sync>(&self, http: &H, id: &str) -> Result<Artist, H::Error> {
        if let Some(overview) = lock(&self.lookups).get(id) {
            return Ok(overview.page.artist.clone());
        }
        let v = self.masked(WEB_REMIX, http, "browse", json!({ "browseId": id }), ARTIST_FIELDS).await?;
        Ok(parse::artist(&v, id).artist)
    }

    /// Artist `id` (`UC...`) with its albums and singles, the songs behind Show all and lengths,
    /// the first releases and songs on its page if the complete lists don't answer,
    /// similar artists, description. A channel without top songs (a profile's) lists all its videos
    /// instead, asked for beside them too, then their lengths: YouTube Music's newest, then youtube.com's
    /// older ones; unanswered, the first few its page shows.
    pub async fn artist<H: Http + Sync>(&self, http: &H, id: &str) -> Result<ArtistPage, H::Error> {
        let overview = self.direct_overview(http, id).await?;
        let mut page = overview.page.clone();
        self.complete_artist(http, &mut page, &overview).await;
        Ok(page)
    }

    /// Expand the release shelves while looking for an artist's own channel.
    /// Only the complete release list decides whether a candidate matches.
    pub async fn artist_with_channel<H: Http + Sync>(&self, http: &H, id: &str) -> Result<(ArtistPage, Option<ArtistPage>), H::Error> {
        let overview = self.artist_overview(http, id).await?;
        Ok(self.artist_in_parts(http, &overview, |_| {}).await)
    }

    /// Artist `id` as YouTube's first answer shows it, for [`Self::artist_in_parts`] to go on from.
    pub async fn artist_overview<H: Http + Sync>(&self, http: &H, id: &str) -> Result<ArtistOverview, H::Error> {
        Ok(ArtistOverview(self.direct_overview(http, id).await?))
    }

    /// The pages [`Self::artist_with_channel`] gives, from `overview`. When the rest (every release and
    /// song) takes more requests, `part` gets the artist's page as far as it is known meanwhile: its songs
    /// are the first of the full list, in the same order, their lengths unknown. A channel that lists its
    /// videos instead shows no songs yet.
    pub async fn artist_in_parts<H: Http + Sync>(&self, http: &H, overview: &ArtistOverview, part: impl FnOnce(&ArtistPage)) -> (ArtistPage, Option<ArtistPage>) {
        self.open_artist(http, &overview.0, ArtistView::Full, part).await
    }

    /// For album listings. Channel videos still need durations, but an artist's
    /// own top songs are not part of the listing.
    pub async fn artist_releases<H: Http + Sync>(&self, http: &H, id: &str) -> Result<(ArtistPage, Option<ArtistPage>), H::Error> {
        let overview = self.direct_overview(http, id).await?;
        Ok(self.open_artist(http, &overview, ArtistView::Releases, |_| {}).await)
    }

    /// The combined release grid and overview have the same channel ID.
    /// Keep the shelf requests for truncated grids and alternate channel IDs.
    async fn direct_overview<H: Http + Sync>(&self, http: &H, id: &str) -> Result<Arc<Overview>, H::Error> {
        if let Some(known) = lock(&self.lookups).get(id) {
            return Ok(known);
        }
        let grid_id = format!("MPAD{id}");
        let mut first = std::pin::pin!(self.artist_page(http, id));
        let mut grid = std::pin::pin!(self.masked(WEB_REMIX, http, "browse", json!({"browseId": grid_id}), RELEASE_FIELDS));
        let mut answer = None;
        let value = std::future::poll_fn(|cx| {
            let result = first.as_mut().poll(cx);
            if result.is_pending() && id.starts_with("UC") {
                advance(grid.as_mut(), &mut answer, cx);
            }
            result
        }).await?;
        let mut overview = Overview::parse(&value, id);
        if matches!(&overview.releases, Releases::Shelves(shelves) if !shelves.is_empty() && shelves.iter().all(|body| body["browseId"] == grid_id)) {
            let grid = match answer {
                Some(ready) => ready,
                None => grid.await,
            };
            if let Some(albums) = grid.ok().and_then(|v| parse::discography(&v, &overview.page)) {
                overview.releases = Releases::Grid(albums);
            }
        }
        Ok(Arc::new(overview))
    }

    async fn open_artist<H: Http + Sync>(&self, http: &H, overview: &Overview, view: ArtistView, part: impl FnOnce(&ArtistPage)) -> (ArtistPage, Option<ArtistPage>) {
        let candidates = async {
            if overview.page.albums.is_empty() {
                Vec::new()
            } else if overview.official_channel {
                lock(&self.lookups).related(&overview.page.artist.id).into_iter().collect()
            } else {
                self.related_pages(http, &overview.page).await.unwrap_or_default()
            }
        };
        let mut whole = std::pin::pin!(async {
            let mut page = overview.page.clone();
            let expand = async {
                if matches!(view, ArtistView::Releases) && !page.albums.is_empty() {
                    page.top_songs.clear();
                    self.release_shelves(http, &mut page.albums, overview).await;
                } else {
                    self.complete_artist(http, &mut page, overview).await;
                }
            };
            let ((), pages) = both(expand, candidates).await;
            let channel = self.finish_channel(http, &page, pages).await;
            (page, channel)
        });
        // Started before the part is handed over, and whole already when nothing was left to ask.
        let started = std::future::poll_fn(|cx| std::task::Poll::Ready(whole.as_mut().poll(cx))).await;
        if let std::task::Poll::Ready(whole) = started {
            return whole;
        }
        if let Some(first) = overview.first_part() {
            part(&first);
        }
        whole.await
    }

    async fn complete_artist<H: Http + Sync>(&self, http: &H, page: &mut ArtistPage, overview: &Overview) {
        both(self.release_shelves(http, &mut page.albums, overview), self.artist_songs(http, &mut page.top_songs, overview)).await;
    }

    async fn release_shelves<H: Http + Sync>(&self, http: &H, albums: &mut Vec<Album>, overview: &Overview) {
        let shelves = match &overview.releases {
            Releases::Grid(grid) => {
                albums.clone_from(grid);
                return;
            }
            Releases::Shelves(shelves) => shelves,
        };
        let lists = join_all(shelves.iter().map(|body| self.masked(WEB_REMIX, http, "browse", body.clone(), RELEASE_FIELDS)).collect()).await;
        let mut releases: Vec<Album> = lists.into_iter().filter_map(Result::ok).flat_map(|l| parse::releases(&l, &overview.page.artist)).collect();
        if !releases.is_empty() {
            releases.append(albums);
            let mut seen = std::collections::HashSet::new();
            releases.retain(|a| seen.insert(a.id.clone()));
            *albums = releases;
        }
    }

    async fn artist_songs<H: Http + Sync>(&self, http: &H, songs: &mut Vec<Song>, overview: &Overview) {
        if overview.songs.is_some() {
            self.all_songs(http, songs, overview).await;
            parse::by(&overview.page.artist, songs);
            return;
        }
        let Some(body) = &overview.videos else {
            self.fill_lengths(http, songs).await;
            return;
        };
        if let Ok(all) = self.call(&WEB_REMIX, http, "browse", body.clone()).await {
            let mut videos = parse::channel_videos(&all, &overview.page.artist);
            let mut next = parse::library_next(&all);
            let mut seen = std::collections::HashSet::new();
            for _ in 1..CHANNEL_PAGES {
                let Some(token) = next.take().filter(|t| seen.insert(t.clone())) else { break };
                let Ok(more) = self.call(&WEB_REMIX, http, "browse", json!({ "continuation": token })).await else { break };
                videos.extend(parse::channel_videos_more(&more, &overview.page.artist));
                next = parse::library_next(&more);
            }
            if videos.len() >= MUSIC_CHANNEL_VIDEOS {
                let ids = missing_ids(videos.iter());
                let (mut older, details) = both(self.older_videos(http, &overview.page.artist, &videos), self.details(http, ids)).await;
                apply_details(&mut videos, &details);
                self.fill_lengths(http, &mut older).await;
                videos.extend(older);
                *songs = videos;
                return;
            }
            if !videos.is_empty() {
                *songs = videos;
            }
        }
        self.fill_lengths(http, songs).await;
    }

    /// The songs of playlist `list`, behind an artist page's Show all, asked once and kept in `listed`;
    /// empty when there is none or it doesn't answer.
    async fn listed_songs<'a, H: Http + Sync>(&self, http: &H, list: Option<&str>, listed: &'a OnceLock<Vec<Song>>) -> &'a [Song] {
        if let (None, Some(list)) = (listed.get(), list) {
            let answer = self.masked(WEB_REMIX, http, "music/get_queue", json!({ "playlistId": list }), SONG_LIST_FIELDS).await;
            if let Some(songs) = answer.ok().map(|v| parse::queue(&v)).filter(|s| !s.is_empty()) {
                let _ = listed.set(songs);
            }
        }
        listed.get().map_or(&[], Vec::as_slice)
    }

    /// Goes on from the page's first few `songs` with all of [`Self::listed_songs`] ([`continued`]).
    async fn all_songs<H: Http + Sync>(&self, http: &H, songs: &mut Vec<Song>, overview: &Overview) {
        let all = self.listed_songs(http, overview.songs.as_deref(), &overview.listed).await;
        // Only the page's rows carry likes.
        continued(songs, all);
        // The list says all it knows of its own songs.
        self.fill_lengths(http, songs.iter_mut().filter(|s| !all.iter().any(|a| a.video_id == s.video_id))).await;
    }

    /// The videos of `artist` older than `listed` (newest first, as YouTube Music lists them): its
    /// youtube.com videos tab oldest first, a page at a time ([`CHANNEL_PAGES`] at most), until a page
    /// reaches one of `listed`; newest first. Empty when youtube.com does not answer.
    async fn older_videos<H: Http + Sync>(&self, http: &H, artist: &Artist, listed: &[Song]) -> Vec<Song> {
        let Ok(tab) = self.call(&WEB, http, "browse", json!({ "browseId": artist.id, "params": VIDEOS_TAB })).await else { return Vec::new() };
        let mut next = parse::oldest_videos(&tab);
        let mut older = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..CHANNEL_PAGES {
            let Some(token) = next.take().filter(|t| seen.insert(t.clone())) else { break };
            let Ok(page) = self.masked(WEB, http, "browse", json!({ "continuation": token }), VIDEO_FIELDS).await else { break };
            let (videos, after) = parse::youtube_channel_videos(&page, artist);
            let count = videos.len();
            let new: Vec<Song> = videos.into_iter().take_while(|v| !listed.iter().any(|l| l.video_id == v.video_id)).collect();
            let reached = new.len() < count;
            older.extend(new);
            if reached {
                break;
            }
            next = after;
        }
        older.reverse();
        older
    }

    /// Playlist `id` (`VL...`) as its page's header shows it, its song count among them: one request,
    /// for the header only (`HEADER_FIELDS`: a few kilobytes where the page is a megabyte), else, not
    /// found in it, for the whole page.
    pub async fn playlist_header<H: Http + Sync>(&self, http: &H, id: &str) -> Result<Playlist, H::Error> {
        let masked = Client { fields: Some(HEADER_FIELDS), ..WEB_REMIX };
        if let Ok(v) = self.call(&masked, http, "browse", json!({ "browseId": id })).await {
            let header = parse::playlist(&v, id).0.playlist;
            if !header.title.is_empty() {
                return Ok(header);
            }
        }
        Ok(parse::playlist(&self.browse(http, id).await?, id).0.playlist)
    }

    /// Playlist `id` (`VL...`) and its songs, page after page to its end (at most [`PLAYLIST_PAGES`]).
    pub async fn playlist<H: Http + Sync>(&self, http: &H, id: &str) -> Result<PlaylistPage, H::Error> {
        self.playlist_in_parts(http, id, |_| {}).await
    }

    /// [`InnerTube::playlist`], handing `part` the playlist as far as it came each time another page is
    /// asked, so a long playlist can be shown before it all comes: its pages come one after another, each a
    /// request. A playlist of one page comes whole, without `part`.
    pub async fn playlist_in_parts<H: Http + Sync>(&self, http: &H, id: &str, part: impl FnMut(&PlaylistPage)) -> Result<PlaylistPage, H::Error> {
        let (page, next) = self.playlist_pages(http, id, part).await?;
        if next.is_some() {
            return Err(Error::Parse("unfinished playlist".into()));
        }
        Ok(page)
    }

    async fn playlist_pages<H: Http + Sync>(&self, http: &H, id: &str, mut part: impl FnMut(&PlaylistPage)) -> Result<(PlaylistPage, Option<String>), H::Error> {
        let (mut page, mut next) = parse::playlist(&self.record(http, id).await?, id);
        // The caller can reconcile offline downloads against the final result.
        // Never publish an incomplete preview as the complete playlist.
        if page.songs.is_empty() && page.playlist.title.is_empty() && next.is_none() {
            return Err(Error::Parse("missing playlist".into()));
        }
        let mut seen = std::collections::HashSet::new();
        for _ in 1..PLAYLIST_PAGES {
            let Some(token) = next.take() else { break };
            if !seen.insert(token.clone()) {
                return Err(Error::Parse("repeated playlist page".into()));
            }
            part(&page);
            let response = self.masked(WEB_REMIX, http, "browse", json!({ "continuation": token }), PLAYLIST_MORE_FIELDS).await?;
            let (more, after) = parse::playlist_more(&response).ok_or_else(|| Error::Parse("missing playlist continuation".into()))?;
            page.songs.extend(more);
            next = after;
        }
        self.fill_lengths(http, &mut page.songs).await;
        Ok((page, next))
    }

    /// Gives `songs` whose rows show no length (Home's, a mix's, an unfiltered search's, an artist's) theirs, from one `music/get_queue`. Best
    /// effort: unanswered, they stay unknown. A live stream is marked so.
    async fn fill_lengths<'a, H: Http + Sync>(&self, http: &H, songs: impl IntoIterator<Item = &'a mut Song>) {
        let songs: Vec<_> = songs.into_iter().filter(|s| missing_details(s)).collect();
        let ids = songs.iter().map(|s| s.video_id.clone()).collect();
        let details = self.details(http, ids).await;
        apply_details(songs, &details);
    }

    async fn details<H: Http + Sync>(&self, http: &H, ids: Vec<String>) -> Vec<Song> {
        if ids.is_empty() {
            return Vec::new();
        }
        let Ok(answer) = self.masked(WEB_REMIX, http, "music/get_queue", queue_body(&ids), QUEUE_FIELDS).await else { return Vec::new() };
        parse::queue(&answer)
    }

    /// The searches YouTube Music suggests for `typed`, best first: one quick request.
    pub async fn suggestions<H: Http + Sync>(&self, http: &H, typed: &str) -> Result<Vec<String>, H::Error> {
        Ok(parse::suggestions(&self.suggestion_page(http, typed).await?))
    }

    async fn suggestion_page<H: Http + Sync>(&self, http: &H, typed: &str) -> Result<Value, H::Error> {
        self.search_request(http, "music/get_search_suggestions", json!({ "input": typed }), SUGGESTION_FIELDS).await
    }

    /// Playable songs with artwork and credits in the requested order, skipping missing videos.
    pub async fn songs<H: Http + Sync>(&self, http: &H, videos: &[&str]) -> Result<Vec<Song>, H::Error> {
        if videos.is_empty() {
            return Ok(Vec::new());
        }
        let answer = self.call(&WEB_REMIX, http, "music/get_queue", queue_body(videos)).await?;
        let songs = parse::preview_queue(&answer);
        let by_id: std::collections::HashMap<_, _> = songs.iter().filter(|s| s.duration > 0 || s.live).map(|s| (s.video_id.as_str(), s)).collect();
        Ok(videos.iter().filter_map(|id| by_id.get(id).copied().cloned()).collect())
    }

    /// One song with its artwork and credits. The radio queue can still carry a
    /// song when the single-item queue omits it.
    pub async fn song<H: Http + Sync>(&self, http: &H, video: &str) -> Result<Option<Song>, H::Error> {
        match self.songs(http, &[video]).await {
            Ok(mut songs) => {
                if let Some(song) = songs.pop() {
                    return Ok(Some(song));
                }
            }
            Err(Error::Status(400 | 404)) => {}
            Err(error) => return Err(error),
        }
        Ok(self.radio(http, video).await?.into_iter().find(|s| s.video_id == video))
    }

    /// A song's radio queue, without resolving or fetching any audio.
    pub async fn radio<H: Http + Sync>(&self, http: &H, video: &str) -> Result<Vec<Song>, H::Error> {
        let answer = self.call(&WEB_REMIX, http, "next", json!({
            "videoId": video, "playlistId": format!("RDAMVM{video}"), "params": "wAEB",
            "enablePersistentPlaylistPanel": true, "isAudioOnly": true,
            "tunerSettingValue": "AUTOMIX_SETTING_NORMAL"
        })).await?;
        Ok(parse::watch_queue(&answer))
    }

    /// The home feed's shelves, page after page to its end (at most [`HOME_PAGES`]): the account's own
    /// when signed in, everyone's otherwise.
    pub async fn home<H: Http + Sync>(&self, http: &H) -> Result<Vec<Shelf>, H::Error> {
        self.home_in(http, self.country.as_deref()).await
    }

    /// Requests Home for a two-letter country code such as `JP`. None lets YouTube choose.
    /// The preference follows only this feed's browse requests, including its continuations.
    pub async fn home_in<H: Http + Sync>(&self, http: &H, country: Option<&str>) -> Result<Vec<Shelf>, H::Error> {
        Ok(self.home_feed(http, country, None).await?.0)
    }

    /// The shelves and (params, label) choices of Home. Pass one choice's opaque params
    /// on the next call for its shelves. Continuations already encode the choice.
    pub async fn home_feed<H: Http + Sync>(&self, http: &H, country: Option<&str>, params: Option<&str>) -> Result<(Vec<Shelf>, Vec<(String, String)>), H::Error> {
        let region = country.map(|code| ("gl", code));
        let client = Client { extra: region.as_slice(), ..WEB_REMIX };
        let mut body = json!({ "browseId": "FEmusic_home" });
        if let Some(params) = params {
            body["params"] = json!(params);
        }
        let first = self.call(&client, http, "browse", body).await?;
        let filters = if params.is_none() { parse::home_filters(&first) } else { Vec::new() };
        let (mut shelves, mut next) = parse::feed(&first);
        drop(first);
        let mut seen = std::collections::HashSet::new();
        for _ in 1..HOME_PAGES {
            let Some(token) = next.take().filter(|t| seen.insert(t.clone())) else { break };
            let (more, after) = parse::feed(&self.call(&client, http, "browse", json!({ "continuation": token })).await?);
            shelves.extend(more);
            next = after;
        }
        let songs = shelves.iter_mut().flat_map(|s| &mut s.items).filter_map(|i| if let Item::Song(s) = i { Some(s) } else { None });
        self.fill_lengths(http, songs).await;
        Ok((shelves, filters))
    }

    async fn library_page<H: Http + Sync>(&self, http: &H, id: &str, token: Option<&str>) -> Result<(Vec<Item>, Option<String>), H::Error> {
        self.account()?;
        if let Some(token) = token {
            let more = self.call(&WEB_REMIX, http, "browse", json!({ "continuation": token })).await?;
            if more.get("continuationContents").is_none() && more.get("onResponseReceivedActions").is_none() {
                return Err(Error::Parse("missing library continuation".into()));
            }
            Ok((parse::library_more(&more), parse::library_next(&more)))
        } else {
            let first = self.browse(http, id).await?;
            Ok((parse::library(&first), parse::library_next(&first)))
        }
    }

    /// One page and its continuation, so opening Songs need not load the entire account.
    pub async fn library_songs_page<H: Http + Sync>(&self, http: &H, token: Option<&str>) -> Result<(Vec<Song>, Option<String>), H::Error> {
        let (items, next) = self.library_page(http, "FEmusic_liked_videos", token).await?;
        Ok((library_tracks(items), next))
    }

    async fn library<H: Http + Sync>(&self, http: &H, id: &str) -> Result<Vec<Item>, H::Error> {
        let (mut items, mut next) = self.library_page(http, id, None).await?;
        let mut seen = std::collections::HashSet::new();
        for _ in 1..LIBRARY_PAGES {
            let Some(token) = next.take() else { break };
            if !seen.insert(token.clone()) {
                return Err(Error::Parse("repeated library page".into()));
            }
            let (more, after) = self.library_page(http, id, Some(&token)).await?;
            items.extend(more);
            next = after;
        }
        Ok(items)
    }

    /// Recent account history, newest first. Each occurrence counts, even when the same
    /// song is listed in more than one group. No per-play timestamp is available.
    pub async fn history<H: Http + Sync>(&self, http: &H) -> Result<Vec<Song>, H::Error> {
        self.account()?;
        let mut body = json!({ "browseId": "FEmusic_history" });
        let mut songs = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..LIBRARY_PAGES {
            let page = self.call(&WEB_REMIX, http, "browse", body).await?;
            let (entries, next) = parse::history(&page).ok_or_else(|| Error::Parse("No history list".into()))?;
            songs.extend(entries);
            let Some(token) = next else { break };
            if !seen.insert(token.clone()) {
                return Err(Error::Parse("repeated history page".into()));
            }
            body = json!({ "continuation": token });
        }
        self.fill_lengths(http, songs.iter_mut().filter(|s| s.duration == 0)).await;
        Ok(songs)
    }

    /// The playlists in the account's library ("Liked music" among them), then those youtube.com's
    /// library adds: playlists saved there from other channels, which YouTube Music's leaves out
    /// (`parse::youtube_library_playlists`). Asked side by side; youtube.com's unanswered, YouTube
    /// Music's alone.
    pub async fn library_playlists<H: Http + Sync>(&self, http: &H) -> Result<Vec<Playlist>, H::Error> {
        if self.cookies().is_none() {
            return Err(Error::SignedOut);
        }
        let (items, more) = both(self.library(http, "FEmusic_liked_playlists"), self.youtube_library_playlists(http)).await;
        let mut lists: Vec<Playlist> = items?.into_iter().filter_map(|i| if let Item::Playlist(p) = i { Some(p) } else { None }).collect();
        for p in more.unwrap_or_default() {
            if !lists.iter().any(|l| l.id == p.id) {
                lists.push(p);
            }
        }
        Ok(lists)
    }

    /// The playlists of youtube.com's library, page after page ([`LIBRARY_PAGES`] at most).
    async fn youtube_library_playlists<H: Http + Sync>(&self, http: &H) -> Result<Vec<Playlist>, H::Error> {
        let first = self.call(&WEB, http, "browse", json!({ "browseId": "FEplaylist_aggregation" })).await?;
        let (mut lists, mut next) = (parse::youtube_library_playlists(&first), parse::library_next(&first));
        let mut seen = std::collections::HashSet::new();
        for _ in 1..LIBRARY_PAGES {
            let Some(token) = next.take().filter(|t| seen.insert(t.clone())) else { break };
            let more = self.call(&WEB, http, "browse", json!({ "continuation": token })).await?;
            lists.extend(parse::youtube_library_playlists(&more));
            next = parse::library_next(&more);
        }
        Ok(lists)
    }

    /// The albums saved to the account's library.
    pub async fn library_albums<H: Http + Sync>(&self, http: &H) -> Result<Vec<Album>, H::Error> {
        let items = self.library(http, "FEmusic_liked_albums").await?;
        Ok(items.into_iter().filter_map(|i| if let Item::Album(a) = i { Some(a) } else { None }).collect())
    }

    /// The artists the account subscribes to.
    pub async fn library_artists<H: Http + Sync>(&self, http: &H) -> Result<Vec<Artist>, H::Error> {
        let items = self.library(http, "FEmusic_library_corpus_artists").await?;
        Ok(items.into_iter().filter_map(|i| if let Item::Artist(a) = i { Some(a) } else { None }).collect())
    }

    /// The songs in the account's library, without the list's "Shuffle all".
    pub async fn library_songs<H: Http + Sync>(&self, http: &H) -> Result<Vec<Song>, H::Error> {
        let items = self.library(http, "FEmusic_liked_videos").await?;
        Ok(library_tracks(items))
    }

    /// The newest liked songs, up to [`PLAYLIST_PAGES`] pages. Favorites can show a prefix.
    pub async fn liked_songs<H: Http + Sync>(&self, http: &H) -> Result<Vec<Song>, H::Error> {
        if self.cookies().is_none() {
            return Err(Error::SignedOut);
        }
        let (page, _) = self.playlist_pages(http, "VLLM", |_| {}).await?;
        Ok(page.songs)
    }

    /// Liked songs, saved albums, subscribed artists and playlists saved from others, fetched concurrently.
    /// A library card names who made a playlist only when it is someone else's.
    pub async fn favorites<H: Http + Sync>(&self, http: &H) -> Result<SearchResults, H::Error> {
        let (songs, (albums, (artists, playlists))) =
            both(self.liked_songs(http), both(self.library_albums(http), both(self.library_artists(http), self.library_playlists(http)))).await;
        // Others' playlists saved to the library; the songs, albums and artists still come without them.
        let playlists = playlists.map(|v| v.into_iter().filter(|p| p.author.is_some()).collect()).unwrap_or_default();
        Ok(SearchResults { songs: songs?, albums: albums?, artists: artists?, playlists, ..Default::default() })
    }

    /// Likes `video` (`on`) or takes the like back.
    pub async fn like<H: Http + Sync>(&self, http: &H, video: &str, on: bool) -> Result<(), H::Error> {
        self.account()?;
        self.rate(http, json!({ "videoId": video }), on).await
    }

    /// Save or remove a release using its album playlist.
    pub async fn save_album<H: Http + Sync>(&self, http: &H, id: &str, on: bool) -> Result<(), H::Error> {
        self.account()?;
        let page = self.masked(WEB_REMIX, http, "browse", json!({ "browseId": id }), ALBUM_TARGET).await?;
        let list = parse::saved_playlist(&page).ok_or_else(|| Error::Parse("missing album playlist".into()))?;
        self.rate(http, json!({ "playlistId": list }), on).await
    }

    /// Save someone's playlist (`VL...` or its playlist id) to the library, or remove it.
    ///
    /// Asked as youtube.com's Save does: YouTube Music's own `like` marks the playlist saved on its page
    /// but leaves it out of the library's list of playlists, where youtube.com's lists it at once.
    pub async fn save_playlist<H: Http + Sync>(&self, http: &H, id: &str, on: bool) -> Result<(), H::Error> {
        self.account()?;
        self.rate_as(&WEB, http, json!({ "playlistId": id.strip_prefix("VL").unwrap_or(id) }), on).await
    }

    async fn rate<H: Http + Sync>(&self, http: &H, target: Value, on: bool) -> Result<(), H::Error> {
        self.rate_as(&WEB_REMIX, http, target, on).await
    }

    async fn rate_as<H: Http + Sync>(&self, client: &Client<'_>, http: &H, target: Value, on: bool) -> Result<(), H::Error> {
        let endpoint = if on { "like/like" } else { "like/removelike" };
        self.change_favorite_as(client, http, endpoint, json!({ "target": target })).await
    }

    /// The subscription button can point to a different channel than the artist's topic page.
    pub async fn subscribe<H: Http + Sync>(&self, http: &H, id: &str, on: bool) -> Result<(), H::Error> {
        self.account()?;
        let page = self.masked(WEB_REMIX, http, "browse", json!({ "browseId": id }), SUBSCRIPTION).await?;
        let channel = parse::subscription(&page).and_then(|b| b["channelId"].as_str()).filter(|c| c.starts_with("UC"))
            .ok_or_else(|| Error::Parse("missing artist subscription channel".into()))?;
        let endpoint = if on { "subscription/subscribe" } else { "subscription/unsubscribe" };
        self.change_favorite(http, endpoint, json!({ "channelIds": [channel] })).await
    }

    async fn change_favorite<H: Http + Sync>(&self, http: &H, endpoint: &str, fields: Value) -> Result<(), H::Error> {
        self.change_favorite_as(&WEB_REMIX, http, endpoint, fields).await
    }

    async fn change_favorite_as<H: Http + Sync>(&self, client: &Client<'_>, http: &H, endpoint: &str, fields: Value) -> Result<(), H::Error> {
        let answer = self.call(client, http, endpoint, fields).await?;
        if let Some(status) = answer["status"].as_str().filter(|s| *s != "STATUS_SUCCEEDED") {
            return Err(Error::Unchanged(status.into()));
        }
        lock(&self.lookups).clear();
        Ok(())
    }

    /// Makes a private playlist named `title` holding `videos`; its id (`VL...`).
    pub async fn create_playlist<H: Http + Sync>(&self, http: &H, title: &str, videos: &[String]) -> Result<String, H::Error> {
        self.account()?;
        let answer = self.call(&WEB_REMIX, http, "playlist/create", json!({ "title": title, "privacyStatus": "PRIVATE", "videoIds": videos })).await?;
        let id = answer.get("playlistId").and_then(Value::as_str).ok_or_else(|| Error::Parse("no playlist id in the answer".into()))?;
        Ok(format!("VL{id}"))
    }

    /// Adds `videos` to the end of playlist `id` (`VL...`), those already in it too.
    pub async fn add_to_playlist<H: Http + Sync>(&self, http: &H, id: &str, videos: &[String]) -> Result<(), H::Error> {
        let adds = videos.iter().map(|v| json!({ "action": "ACTION_ADD_VIDEO", "addedVideoId": v, "dedupeOption": "DEDUPE_OPTION_SKIP" })).collect();
        self.edit_playlist(http, id, adds).await
    }

    /// Takes `song` out of playlist `id` (`VL...`): one read from that playlist, which names its place
    /// ([`Song::set_video_id`]).
    pub async fn remove_from_playlist<H: Http + Sync>(&self, http: &H, id: &str, song: &Song) -> Result<(), H::Error> {
        let place = song.set_video_id.as_deref().ok_or_else(|| Error::Parse("the song names no place in the playlist".into()))?;
        self.edit_playlist(http, id, vec![json!({ "action": "ACTION_REMOVE_VIDEO", "setVideoId": place, "removedVideoId": song.video_id })]).await
    }

    /// Move this occurrence before another, or to the end when there is no successor.
    pub async fn move_in_playlist<H: Http + Sync>(&self, http: &H, id: &str, song: &Song, before: Option<&Song>) -> Result<(), H::Error> {
        let place = |row: &Song| row.set_video_id.clone().filter(|s| !s.is_empty()).ok_or_else(|| Error::Parse("the song names no place in the playlist".into()));
        let mut action = json!({ "action": "ACTION_MOVE_VIDEO_BEFORE", "setVideoId": place(song)? });
        if let Some(next) = before {
            action["movedSetVideoIdSuccessor"] = Value::String(place(next)?);
        }
        self.edit_playlist(http, id, vec![action]).await
    }

    /// Names playlist `id` (`VL...`) `title`.
    pub async fn rename_playlist<H: Http + Sync>(&self, http: &H, id: &str, title: &str) -> Result<(), H::Error> {
        self.edit_playlist(http, id, vec![json!({ "action": "ACTION_SET_PLAYLIST_NAME", "playlistName": title })]).await
    }

    /// Deletes playlist `id` (`VL...`), one of the account's own.
    pub async fn delete_playlist<H: Http + Sync>(&self, http: &H, id: &str) -> Result<(), H::Error> {
        self.account()?;
        self.call(&WEB_REMIX, http, "playlist/delete", json!({ "playlistId": listed(id) })).await.map(|_| ())
    }

    /// `actions` done to playlist `id`; one YouTube does not do (a playlist that is not the account's)
    /// is [`Error::Unchanged`].
    async fn edit_playlist<H: Http + Sync>(&self, http: &H, id: &str, actions: Vec<Value>) -> Result<(), H::Error> {
        self.account()?;
        let answer = self.call(&WEB_REMIX, http, "browse/edit_playlist", json!({ "playlistId": listed(id), "actions": actions })).await?;
        match answer.get("status").and_then(Value::as_str) {
            Some("STATUS_SUCCEEDED") => Ok(()),
            status => Err(Error::Unchanged(status.unwrap_or_default().to_string())),
        }
    }

    /// An account's call: signed out, it is not sent.
    fn account<E>(&self) -> Result<(), E> {
        if self.cookies().is_none() {
            return Err(Error::SignedOut);
        }
        Ok(())
    }

    async fn playback_address<H: Http + Sync>(&self, http: &H, video: &str) -> Result<String, H::Error> {
        #[cfg(feature = "premium")]
        if let Some(address) = lock(&self.plays).take(video) {
            return Ok(address);
        }
        let fields = reply!("playbackTracking(videostatsPlaybackUrl(baseUrl))");
        let answer = self.masked(WEB_REMIX, http, "player", json!({ "videoId": video }), fields).await?;
        player::playback_address(&answer).map(str::to_owned)
            .ok_or_else(|| Error::Parse("no playback tracking in the player answer".into()))
    }

    /// Adds `video` to the account's history, as YouTube Music's own player does when a song plays: the
    /// web player's answer names its playback-stats address, which is asked with the account's cookies.
    /// Signed in only.
    pub async fn report_play<H: Http + Sync>(&self, http: &H, video: &str) -> Result<(), H::Error> {
        if lock(&self.account).is_none() {
            return Err(Error::SignedOut);
        }
        let base = self.playback_address(http, video).await?;
        let joiner = if base.contains('?') { '&' } else { '?' };
        let url = format!("{base}{joiner}ver=2&c=WEB_REMIX&cpn={}", playback_nonce());
        // The call may have rotated the session: the cookies as they are now.
        let cookies = self.cookies().ok_or(Error::SignedOut)?;
        let headers = vec![("Cookie".into(), cookies.header()), ("User-Agent".into(), BROWSER_UA.into()), ("Origin".into(), "https://music.youtube.com".into())];
        let r = http.send(Request { url, headers, body: None }).await.map_err(Error::Transport)?;
        self.take_set_cookies(&r.set_cookies);
        if !(200..300).contains(&r.status) {
            return Err(Error::Status(r.status));
        }
        Ok(())
    }

    /// The stream to play `video` from: the first visionOS build YouTube still serves, and its best
    /// audio ([`pick`]). Each build is asked for `PLAYER_FIELDS` only, then, refused, for its whole
    /// answer: a field YouTube no longer knows would refuse the masked request like a retired build.
    /// Refused for want of a visitor id, it is asked once more with the one the refusal gave. Never
    /// signed in.
    pub async fn player<H: Http + Sync>(&self, http: &H, video: &str) -> Result<Stream, H::Error> {
        let fields = json!({ "videoId": video, "contentCheckOk": true, "racyCheckOk": true });
        let mut last = Error::Status(404);
        for client in VISIONOS.iter().flat_map(|c| [*c, Client { fields: None, ..*c }]) {
            let client = &client;
            let visitor_known = self.visitor().is_some();
            let answer = match self.call(client, http, "player", fields.clone()).await {
                Err(Error::Status(status)) if retired(status) => {
                    last = Error::Status(status);
                    continue;
                }
                Ok(v) if !visitor_known && self.visitor().is_some() && player::wants_visitor(&v) => self.call(client, http, "player", fields).await?,
                answer => answer?,
            };
            return player::stream(&answer).map_err(|e| match e {
                player::NoStream::Refused(reason) => Error::Unplayable(reason),
                player::NoStream::NoAudio => Error::Parse("no plain audio URL in the player answer".into()),
            });
        }
        Err(last)
    }

    /// Piece `n` of live stream `stream` (the newest when None), its AAC frames appended to `out` as
    /// ADTS ([`live::adts`]); returns the piece's number. A piece not made yet is answered once it is.
    pub async fn live_piece<H: Http + Sync>(&self, http: &H, stream: &Stream, n: Option<u64>, out: &mut Vec<u8>) -> Result<u64, H::Error> {
        let answer = http.send(Request { url: live::piece_url(&stream.format.url, n), headers: Vec::new(), body: None }).await.map_err(Error::Transport)?;
        if answer.status != 200 {
            return Err(Error::Status(answer.status));
        }
        live::adts(&answer.body, out).ok_or_else(|| Error::Parse("not a live piece of AAC audio".into()))
    }
}

/// A client playback nonce: 16 of YouTube's 64 URL-safe characters, at random, new for each play.
fn playback_nonce() -> String {
    use std::hash::{BuildHasher, Hasher};
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let random = |n: u64| {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(n);
        h.finish()
    };
    let bits = [random(0), random(1)];
    (0..16).map(|i| ALPHABET[((bits[i / 8] >> ((i % 8) * 6)) & 63) as usize] as char).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Answers each request with the next queued answer and keeps what was asked.
    #[derive(Default)]
    pub struct Fake {
        answers: Mutex<Vec<Response>>,
        pub asked: Mutex<Vec<Request>>,
    }

    impl Fake {
        pub fn answering(answers: &[(u16, &str)]) -> Fake {
            Fake::with(answers.iter().map(|(s, b)| Response { status: *s, body: b.as_bytes().to_vec(), set_cookies: Vec::new() }).collect())
        }

        pub fn with(answers: Vec<Response>) -> Fake {
            Fake { answers: Mutex::new(answers.into_iter().rev().collect()), ..Default::default() }
        }

        pub fn asked(&self) -> Vec<Request> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl Http for Fake {
        type Error = ();

        /// A visitor's session is given apart, so a test queues and counts only what it is about.
        fn send(&self, request: Request) -> impl Future<Output = std::result::Result<Response, ()>> + Send {
            if request.url == GUEST_SESSION_URL {
                return std::future::ready(Ok(Response::default()));
            }
            self.asked.lock().unwrap().push(request);
            let answer = self.answers.lock().unwrap().pop().ok_or(());
            std::future::ready(answer)
        }
    }

    /// Runs a future whose requests are all answered at once.
    pub fn ready<F: Future>(f: F) -> F::Output {
        let mut f = std::pin::pin!(f);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match f.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(v) => v,
            std::task::Poll::Pending => panic!("a fake request was left waiting"),
        }
    }

    pub fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn body(r: &Request) -> Value {
        r.body.as_deref().map_or(Value::Null, |b| serde_json::from_str(b).unwrap())
    }

    fn ok(name: &str) -> Response {
        Response { status: 200, body: fixture(name).into_bytes(), set_cookies: Vec::new() }
    }

    fn status(status: u16, set_cookies: &[&str]) -> Response {
        Response { status, body: b"{}".to_vec(), set_cookies: set_cookies.iter().map(|c| c.to_string()).collect() }
    }

    const SESSION: &str = "SAPISID=sapi; __Secure-3PAPISID=sapi3; __Secure-1PSIDTS=ts1; SID=sid";

    pub(crate) fn signed_in() -> InnerTube {
        let yt = InnerTube::default();
        yt.set_cookies(Some(Cookies::parse(SESSION)));
        yt
    }

    /// A search asks the unfiltered search and the songs, albums and artists filters; the unfiltered
    /// answer leads each kind with the filtered ones' copies, and they add what it lacks, songs before
    /// videos and uploads. The lengths still unknown are asked after.
    #[test]
    fn search_leads_with_the_unfiltered_answer() {
        let (all, s, al, ar) = (fixture("search_all"), fixture("search_songs"), fixture("search_albums"), fixture("search_artists"));
        let mut songs: Value = serde_json::from_str(&s).unwrap();
        // The filtered answer's copy of a song the unfiltered one ranks, with its album and length.
        let shelf = songs.pointer_mut("/contents/tabbedSearchResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/1/musicShelfRenderer/contents").unwrap();
        shelf[2]["musicResponsiveListItemRenderer"]["playlistItemData"]["videoId"] = "4qlDWL1kMcQ".into();
        let s = songs.to_string();
        let fake = Fake::answering(&[(200, &all), (200, &s), (200, &al), (200, &ar), (200, &fixture("queue"))]);
        let found = ready(InnerTube::default().search(&fake, "daft punk")).unwrap();
        let titles = |v: Vec<&str>| v.join(" / ");
        assert_eq!(
            titles(found.songs.iter().map(|s| s.title.as_str()).collect()),
            "Fragments of Time (feat. Todd Edwards) / Aerodynamic / Alive / Robot Rock (Edit) / Da Funk",
            "the songs; no fan's upload beside them"
        );
        assert_eq!(found.songs[2].album.as_ref().map(|a| a.name.as_str()), Some("Homework"), "the filtered copy");
        assert_eq!(titles(found.albums.iter().map(|a| a.title.as_str()).collect()), "Random Access Memories", "none about them");
        assert_eq!(titles(found.artists.iter().map(|a| a.name.as_str()).collect()), "Daft Punk", "the one named; none only alike");
        assert_eq!(titles(found.playlists.iter().map(|p| p.title.as_str()).collect()), "Daft Punk Underrated Hit Songs");
        let asked = fake.asked();
        let (searches, lengths) = asked.split_at(4);
        let filters: Vec<Value> = searches.iter().map(|r| body(r).get("params").cloned().unwrap_or(Value::Null)).collect();
        assert_eq!(filters, [EVERY_KIND, SONGS, ALBUMS, ARTISTS].map(Value::from));
        for r in searches {
            assert_eq!(r.url, "https://music.youtube.com/youtubei/v1/search?prettyPrint=false");
            assert_eq!(body(r)["context"]["client"]["clientName"], "WEB_REMIX");
            assert_eq!(body(r)["query"], "daft punk");
            assert!(body(r)["context"]["client"].get("gl").is_none());
            assert!(r.header("Cookie").is_none() && r.header("Authorization").is_none(), "signed out");
        }
        assert!(lengths[0].url.contains("/music/get_queue"));
        assert_eq!(body(&lengths[0])["videoIds"], serde_json::json!(["3rpQTqpFTF4", "52fNscjkST4"]), "the songs showing no album");
    }

    /// Answers searches apart for a visitor and for the account; everything else with the queue.
    struct Sides {
        visitor: (u16, String),
        account: (u16, String),
        asked: Mutex<Vec<Request>>,
    }

    impl Http for Sides {
        type Error = ();

        fn send(&self, request: Request) -> impl Future<Output = std::result::Result<Response, ()>> + Send {
            let (code, body) = match (request.url.contains("/search?"), request.header("Cookie")) {
                (true, None) => self.visitor.clone(),
                (true, Some(_)) => self.account.clone(),
                _ => (200, fixture("queue")),
            };
            self.asked.lock().unwrap().push(request);
            std::future::ready(Ok(Response { status: code, body: body.into_bytes(), set_cookies: Vec::new() }))
        }
    }

    fn songs_liking(id: Option<&str>) -> String {
        let mut v: Value = serde_json::from_str(&fixture("search_songs")).unwrap();
        let rows = v.pointer_mut("/contents/tabbedSearchResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/1/musicShelfRenderer/contents").unwrap();
        for row in rows.as_array_mut().unwrap().iter_mut().map(|r| &mut r["musicResponsiveListItemRenderer"]).filter(|r| r["playlistItemData"]["videoId"].as_str() == id) {
            row["menu"] = json!({ "menuRenderer": { "topLevelButtons": [{ "likeButtonRenderer": { "likeStatus": "LIKE" } }] } });
        }
        v.to_string()
    }

    /// Signed in, a search lists what a visitor is given, of which YouTube can leave songs out of the
    /// account's answer; the account's answer only says which are liked, and may fail.
    #[test]
    fn a_signed_in_search_lists_a_visitors_answer_with_the_accounts_likes() {
        let ids = |found: &SearchResults| found.songs.iter().map(|s| s.video_id.clone()).collect::<Vec<_>>();
        let signed_out = Sides { visitor: (200, songs_liking(None)), account: (500, String::new()), asked: Mutex::default() };
        let everyones = ready(InnerTube::default().search(&signed_out, "daft punk")).unwrap();
        assert!(everyones.songs.len() > 1 && everyones.songs.iter().all(|s| !s.liked));
        let liked = everyones.songs[1].video_id.clone();

        let http = Sides { visitor: (200, songs_liking(None)), account: (200, songs_liking(Some(&liked))), asked: Mutex::default() };
        let found = ready(signed_in().search(&http, "daft punk")).unwrap();
        assert_eq!(ids(&found), ids(&everyones));
        assert_eq!(found.songs.iter().filter(|s| s.liked).map(|s| &s.video_id).collect::<Vec<_>>(), [&liked]);
        let asked = http.asked.lock().unwrap();
        let searches = |signed: bool| asked.iter().filter(|r| r.url.contains("/search?") && r.header("Cookie").is_some() == signed).count();
        assert_eq!((searches(false), searches(true)), (4, 2), "the account is asked only for the kinds with songs");

        let http = Sides { visitor: (200, songs_liking(None)), account: (500, String::new()), asked: Mutex::default() };
        assert_eq!(ids(&ready(signed_in().search(&http, "daft punk")).unwrap()), ids(&everyones), "found without the account");
    }

    /// YouTube refusing searches outside a visitor's session, or any visitor's. Answers a poll later, so
    /// what goes out together overlaps.
    struct Gate {
        /// The sessions handed out, last first; "" is a request that doesn't come back.
        sessions: Mutex<Vec<&'static str>>,
        refuses: fn(Option<&str>) -> bool,
        asked: Mutex<Vec<Request>>,
    }

    impl Gate {
        fn new(sessions: &[&'static str], refuses: fn(Option<&str>) -> bool) -> Self {
            Self { sessions: Mutex::new(sessions.iter().rev().copied().collect()), refuses, asked: Mutex::default() }
        }

        /// The cookies of the searches asked since the last call, and how many sessions were.
        fn taken(&self) -> (Vec<Option<String>>, usize) {
            let asked = std::mem::take(&mut *self.asked.lock().unwrap());
            let (sessions, rest): (Vec<_>, Vec<_>) = asked.into_iter().partition(|r| r.url == GUEST_SESSION_URL);
            (rest.iter().filter(|r| r.url.contains("/search?")).map(|r| r.header("Cookie").map(String::from)).collect(), sessions.len())
        }

        fn run<F: Future>(&self, f: F) -> F::Output {
            let mut f = std::pin::pin!(f);
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            (0..50).find_map(|_| match f.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(v) => Some(v),
                std::task::Poll::Pending => None,
            }).expect("a request was left waiting")
        }
    }

    impl Http for Gate {
        type Error = ();

        async fn send(&self, request: Request) -> std::result::Result<Response, ()> {
            let answer = if request.url == GUEST_SESSION_URL {
                match self.sessions.lock().unwrap().pop() {
                    Some("") => Err(()),
                    session => Ok(status(200, &session.map(|s| format!("YSC={s}; Path=/; Secure")).iter().map(String::as_str).collect::<Vec<_>>())),
                }
            } else if !request.url.contains("/search?") {
                Ok(ok("queue"))
            } else if request.header("Authorization").is_none() && (self.refuses)(request.header("Cookie")) {
                Ok(status(403, &[]))
            } else {
                Ok(ok("search_songs"))
            };
            self.asked.lock().unwrap().push(request);
            yield_once().await;
            answer
        }
    }

    fn in_session(session: &str, searches: usize) -> Vec<Option<String>> {
        vec![Some(format!("YSC={session}")); searches]
    }

    #[test]
    fn searches_are_sent_in_one_visitors_session() {
        let http = Gate::new(&["one", "two"], |c| c.is_none());
        let api = InnerTube::default();
        http.run(api.search(&http, "daft punk")).unwrap();
        assert_eq!(http.taken(), (in_session("one", 4), 1), "opened before the first search");
        http.run(api.search(&http, "daft punk")).unwrap();
        assert_eq!(http.taken().1, 0, "kept for the next");
        // The other calls that search open it too.
        let api = InnerTube::default();
        http.run(api.find_tracks(&http, "Daft Punk Instant Crush")).unwrap();
        let (searches, sessions) = http.taken();
        assert!(sessions == 1 && searches.iter().all(|c| c.as_deref() == Some("YSC=two")), "{searches:?}");
        let http = Gate::new(&["three"], |c| c.is_none());
        http.run(InnerTube::default().search_more(&http, "token")).unwrap();
        assert_eq!(http.taken(), (in_session("three", 1), 1));
    }

    /// Offline, or typed over while the session was on its way.
    #[test]
    fn a_session_that_did_not_come_is_asked_for_again() {
        let http = Gate::new(&["", "one", "two"], |_| false);
        let api = InnerTube::default();
        http.run(api.search(&http, "daft punk")).unwrap();
        assert_eq!(http.taken(), (vec![None; 4], 1));
        {
            let mut left = std::pin::pin!(api.search(&http, "daft"));
            assert!(left.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
        }
        assert_eq!(http.taken(), (vec![], 1), "left with its session on its way");
        http.run(api.search(&http, "daft punk")).unwrap();
        assert_eq!(http.taken(), (in_session("two", 4), 1));
    }

    #[test]
    fn a_refused_search_is_asked_again_in_a_new_session() {
        let http = Gate::new(&["old", "new", "new", "new", "new"], |c| c != Some("YSC=new"));
        let api = InnerTube::default();
        assert!(!http.run(api.search(&http, "daft punk")).unwrap().songs.is_empty());
        http.taken();
        http.run(api.search(&http, "daft punk")).unwrap();
        assert_eq!(http.taken(), (in_session("new", 4), 0));
        // A renewal that didn't come back says nothing about the next.
        let http = Gate::new(&["old", "", "", "", "", "new", "new", "new", "new"], |c| c != Some("YSC=new"));
        let api = InnerTube::default();
        assert_eq!(http.run(api.search(&http, "daft punk")).unwrap_err(), Error::Status(403));
        assert!(!http.run(api.search(&http, "daft punk")).unwrap().songs.is_empty());
    }

    /// Each refusal takes seconds, so the next searches don't wait for one.
    #[test]
    fn searches_go_straight_to_the_account_after_a_new_session_was_refused() {
        let sessions = ["old", "a", "b", "c", "d"];
        let http = Gate::new(&sessions, |_| true);
        let api = signed_in();
        assert!(!http.run(api.search(&http, "daft punk")).unwrap().songs.is_empty());
        http.taken();
        assert!(!http.run(api.search(&http, "daft punk")).unwrap().songs.is_empty());
        let (searches, sessions_asked) = http.taken();
        assert_eq!((searches.len(), sessions_asked), (4, 0), "each asked once");
        assert!(searches.iter().all(|c| c.as_ref().is_some_and(|c| c.contains("SAPISID"))));
        let (http, api) = (Gate::new(&sessions, |_| true), InnerTube::default());
        assert_eq!(http.run(api.search(&http, "daft punk")).unwrap_err(), Error::Status(403), "signed out");
        http.taken();
        assert_eq!(http.run(api.search(&http, "daft punk")).unwrap_err(), Error::Status(403));
        assert_eq!(http.taken().1, 0, "no new session for each search");
    }

    /// YouTube can refuse a visitor's searches from an address: the account's answer is listed then.
    #[test]
    fn a_search_refused_to_a_visitor_goes_through_the_account() {
        for refusal in [401, 403, 429] {
            let http = Sides { visitor: (refusal, String::new()), account: (200, songs_liking(None)), asked: Mutex::default() };
            assert!(!ready(signed_in().search(&http, "daft punk")).unwrap().songs.is_empty(), "{refusal}");
            assert_eq!(ready(InnerTube::default().search(&http, "daft punk")).unwrap_err(), Error::Status(refusal), "signed out");
        }
    }

    /// A filtered search reads one page of songs and of albums and returns where each goes on; the next
    /// pages are read only when asked, each with the token of the page after it, none past the last.
    #[test]
    fn a_search_reads_one_page_and_gives_its_songs_and_albums_next_pages() {
        let shelf = "/contents/tabbedSearchResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/1/musicShelfRenderer";
        let paged = |name: &str| {
            let mut v: Value = serde_json::from_str(&fixture(name)).unwrap();
            v.pointer_mut(shelf).unwrap()["continuations"] = serde_json::json!([{ "nextContinuationData": { "continuation": format!("{name}-2") } }]);
            v.to_string()
        };
        let (all, s, al, ar) = (fixture("search_all"), paged("search_songs"), paged("search_albums"), paged("search_artists"));
        let fake = Fake::answering(&[(200, &all), (200, &s), (200, &al), (200, &ar), (200, &fixture("queue"))]);
        let found = ready(InnerTube::default().search(&fake, "daft punk")).unwrap();
        assert_eq!(found.more, SearchMore { songs: Some("search_songs-2".into()), albums: None }, "the albums are mostly tributes");
        let fake_daft = Fake::answering(&[(200, &all), (200, &s), (200, &al), (200, &ar), (200, &fixture("queue"))]);
        let daft = ready(InnerTube::default().search(&fake_daft, "daft")).unwrap();
        assert_eq!(daft.more, SearchMore { songs: Some("search_songs-2".into()), albums: Some("search_albums-2".into()) }, "the artists' page is not offered");
        let titles: Vec<&str> = found.songs.iter().map(|s| s.title.as_str()).collect();
        assert!(!titles.contains(&"Contact (Drumless Edition)"), "the second page is not read: {titles:?}");
        let asked = fake.asked();
        assert!(asked.iter().filter_map(|r| r.body.as_deref()).all(|b| !b.contains("continuation")), "no next page asked");

        // The songs' second page, which goes on to a third
        let mut more: Value = serde_json::from_str(&fixture("search_songs_more")).unwrap();
        more["continuationContents"]["musicShelfContinuation"]["continuations"] = serde_json::json!([{ "nextContinuationData": { "continuation": "search_songs-3" } }]);
        let fake = Fake::answering(&[(200, &more.to_string())]);
        let page = ready(InnerTube::default().search_more(&fake, "search_songs-2")).unwrap();
        let titles: Vec<&str> = page.songs.iter().map(|s| s.title.as_str()).collect();
        let at = |t: &str| titles.iter().position(|x| *x == t).unwrap_or_else(|| panic!("{t} missing from {titles:?}"));
        assert!(at("Contact (Drumless Edition)") < at("Finale (From \"TRON: Legacy\"/Score)"));
        assert_eq!(page.more, SearchMore { songs: Some("search_songs-3".into()), albums: None });
        let asked = fake.asked();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].url, "https://music.youtube.com/youtubei/v1/search?prettyPrint=false");
        assert_eq!(serde_json::from_str::<Value>(asked[0].body.as_deref().unwrap()).unwrap()["continuation"], "search_songs-2");

        // The albums' last page names no page after it
        let fake = Fake::answering(&[(200, &fixture("search_albums_more"))]);
        let page = ready(InnerTube::default().search_more(&fake, "search_albums-2")).unwrap();
        let albums: Vec<&str> = page.albums.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(albums[albums.len() - 2..], ["Bob (I miss Daft Punk Mix)", "Made of Steel: A Tropical Tribute to the Songs of Daft Punk"]);
        assert_eq!(page.more, SearchMore::default());
    }

    /// A song whose row shows neither length nor album is given both from the queue; one it shows
    /// keeps its own, and a video is not asked an album.
    #[test]
    fn a_song_is_given_its_length_and_album_from_the_queue() {
        let fake = Fake::answering(&[(200, &fixture("queue"))]);
        let mut songs = [
            Song { video_id: "hHZ4ej144rc".into(), ..Default::default() },
            Song { video_id: "5F28ye50-Kc".into(), duration: 9, album: Some(AlbumLink { id: "MPREb_own".into(), name: "Own".into() }), ..Default::default() },
            Song { video_id: "o_eLrGr6Sqs".into(), duration: 9, video: true, ..Default::default() },
        ];
        ready(InnerTube::default().fill_lengths(&fake, songs.iter_mut()));
        assert!(songs[0].duration > 0);
        assert_eq!(songs[0].album.as_ref().map(|a| (a.id.as_str(), a.name.as_str())), Some(("MPREb_belO7bZVmAt", "Mimo najlepszych chęci")));
        assert_eq!(body(&fake.asked()[0])["videoIds"], serde_json::json!(["hHZ4ej144rc"]));
    }

    /// The player is asked as visionOS 1.02, with its device and user agent, on www.youtube.com.
    #[test]
    fn player_asks_as_visionos() {
        let fake = Fake::answering(&[(200, &fixture("player"))]);
        let s = ready(InnerTube::default().player(&fake, "dQw4w9WgXcQ")).unwrap();
        assert_eq!(s.format.itag, 251);
        let r = &fake.asked()[0];
        assert_eq!(r.url, "https://www.youtube.com/youtubei/v1/player?prettyPrint=false");
        let c = &body(r)["context"]["client"];
        assert_eq!((c["clientName"].as_str(), c["clientVersion"].as_str(), c["deviceModel"].as_str()), (Some("VISIONOS"), Some("1.02"), Some("RealityDevice17,1")));
        assert_eq!(body(r)["videoId"], "dQw4w9WgXcQ");
        assert_eq!(r.header("x-youtube-client-name"), Some("101"));
        assert_eq!(r.header("User-Agent"), Some(VISIONOS_UA));
    }

    /// A build YouTube retired (400, 404), asked with and without the field mask, gives way to the next;
    /// any other failure is the answer.
    #[test]
    fn a_retired_visionos_build_gives_way_to_the_next() {
        let player = |fake: &Fake| ready(InnerTube::default().player(fake, "v"));
        let fake = Fake::answering(&[(400, "{}"), (400, "{}"), (200, &fixture("player"))]);
        assert!(player(&fake).is_ok());
        let asked: Vec<(String, bool)> = fake.asked().iter().map(|r| (r.header("X-YouTube-Client-Version").unwrap().to_string(), r.header("X-Goog-FieldMask").is_some())).collect();
        assert_eq!(asked, [("1.02".into(), true), ("1.02".into(), false), ("1.03".into(), true)]);

        let fake = Fake::answering(&[(404, ""), (404, ""), (400, ""), (400, ""), (400, ""), (400, "")]);
        assert_eq!(player(&fake), Err(Error::Status(400)));
        assert_eq!(fake.asked().len(), 6);

        let fake = Fake::answering(&[(429, "")]);
        assert_eq!(player(&fake), Err(Error::Status(429)), "a rate limit is not retried");
        assert_eq!(fake.asked().len(), 1);
    }

    /// The player is asked only for the fields it reads; refused (a field YouTube no longer knows), the
    /// same build is asked for its whole answer.
    #[test]
    fn the_player_asks_for_the_fields_it_reads() {
        let fake = Fake::answering(&[(400, "{}"), (200, &fixture("player"))]);
        assert_eq!(ready(InnerTube::default().player(&fake, "v")).unwrap().format.itag, 251);
        let asked = fake.asked();
        assert_eq!(asked[0].header("X-Goog-FieldMask"), Some(PLAYER_FIELDS));
        assert_eq!((asked[1].header("X-Goog-FieldMask"), asked[1].header("X-YouTube-Client-Version")), (None, Some("1.02")));
        let search = Fake::answering(&[(200, "{}"); 4]);
        let _ = ready(InnerTube::default().search(&search, "q"));
        assert!(search.asked().iter().all(|r| r.header("X-Goog-FieldMask").is_some_and(|mask| mask.contains("musicShelfRenderer") && !mask.contains("streamingData"))));
    }

    /// The first answer's visitor id goes with every later request; a player refusal for want of one is
    /// asked once more with it, a refusal with one known is the answer.
    #[test]
    fn the_visitor_id_is_learned_and_sent() {
        let yt = InnerTube::default();
        let fake = Fake::answering(&[(200, &fixture("not_a_bot")), (200, &fixture("player")), (200, &fixture("not_a_bot"))]);
        assert_eq!(ready(yt.player(&fake, "v")).unwrap().format.itag, 251);
        let asked = fake.asked();
        assert!(asked[0].header("X-Goog-Visitor-Id").is_none() && body(&asked[0])["context"]["client"].get("visitorData").is_none());
        assert_eq!(asked[1].header("X-Goog-Visitor-Id"), Some("CgtGSVhUVVJFX0lEKAA%3D"));
        assert_eq!(body(&asked[1])["context"]["client"]["visitorData"], "CgtGSVhUVVJFX0lEKAA%3D");
        assert_eq!(asked[1].header("X-YouTube-Client-Version"), Some("1.02"), "the same build again");
        match ready(yt.player(&fake, "w")) {
            Err(Error::Unplayable(reason)) => assert!(reason.contains("not a bot"), "{reason}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(fake.asked().len(), 3);
        assert_eq!(yt.take_new_visitor().as_deref(), Some("CgtGSVhUVVJFX0lEKAA%3D"));
        assert_eq!(yt.take_new_visitor(), None, "taken once");
    }

    /// A visitor id given before goes with the very first request and is not taken as new.
    #[test]
    fn a_given_visitor_id_is_sent_first() {
        let yt = InnerTube::default();
        yt.set_visitor(Some("known".into()));
        let fake = Fake::answering(&[(200, &fixture("not_a_bot"))]);
        let _ = ready(yt.player(&fake, "v"));
        assert_eq!(fake.asked()[0].header("X-Goog-Visitor-Id"), Some("known"));
        assert_eq!(body(&fake.asked()[0])["context"]["client"]["visitorData"], "known");
        assert_eq!(yt.take_new_visitor(), None);
    }

    #[test]
    fn browse_asks_youtubes_id() {
        let fake = Fake::answering(&[(200, &fixture("album"))]);
        let page = ready(InnerTube::default().album(&fake, "MPREb_K8qWMWVqXGi")).unwrap();
        assert_eq!(page.album.id, "MPREb_K8qWMWVqXGi");
        assert_eq!(body(&fake.asked()[0])["browseId"], "MPREb_K8qWMWVqXGi");
    }

    /// A playlist's header is its first page's, one request.
    #[test]
    fn a_playlists_header_is_one_request() {
        let fake = Fake::answering(&[(200, &fixture("playlist"))]);
        let p = ready(InnerTube::default().playlist_header(&fake, "VLOLAK5uy_lNVBcjNtiCwq-n95uoxJ-Gd4vsfMkyZNs")).unwrap();
        assert_eq!((p.title.as_str(), p.song_count), ("Top songs", Some(150)));
        assert_eq!(fake.asked().len(), 1);
    }

    #[test]
    fn album_credits_identify_the_recording_in_one_request() {
        let mut v: Value = serde_json::from_str(&fixture("album_videos")).unwrap();
        let rows = "/contents/twoColumnBrowseResultsRenderer/secondaryContents/sectionListRenderer/contents/0/musicShelfRenderer/contents";
        v.pointer_mut(rows).unwrap().as_array_mut().unwrap().truncate(1);
        for (credits, released, recording) in [
            ("MPTCabcdefghijk", true, true), ("MPTCshort", true, false), ("MPTCMe7TJDHCELk", true, false),
            ("MPREabcdefghijk", true, false), ("MPTCabcdefghijk", false, false),
        ] {
            let mut answer = v.clone();
            if !released {
                answer.pointer_mut("/contents/twoColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents").unwrap().as_array_mut().unwrap().clear();
            }
            answer.pointer_mut(rows).unwrap()[0]["musicResponsiveListItemRenderer"]["menu"] =
                json!({"menuRenderer":{"items":[{"menuNavigationItemRenderer":{"navigationEndpoint":{"browseEndpoint":{"browseId":credits}}}}]}});
            let fake = Fake::answering(&[(200, &answer.to_string()), (200, "{}")]);
            let page = ready(InnerTube::default().album(&fake, "MPREb_WJjOQ3cXgzB")).unwrap();
            let song = &page.songs[0];
            assert_eq!(song.video, !recording);
            assert_eq!(song.video_id, if recording { "abcdefghijk" } else { "Me7TJDHCELk" });
            assert_eq!(fake.asked().len(), if recording || !released { 1 } else { 2 });
            assert!(fake.asked()[0].header("X-Goog-FieldMask").unwrap().contains("menuNavigationItemRenderer"));
        }
    }

    /// An album page that lists its tracks as their music videos: the album's own playlist is asked, once,
    /// and a track it has by the same title and artist plays as that song; the others stay the videos
    /// they were.
    #[test]
    fn an_albums_videos_play_as_its_songs() {
        let fake = Fake::answering(&[(200, &fixture("album_videos")), (200, &fixture("album_songs"))]);
        let page = ready(InnerTube::default().album(&fake, "MPREb_WJjOQ3cXgzB")).unwrap();
        let tracks: Vec<(&str, &str, bool, u32)> = page.songs.iter().map(|s| (s.title.as_str(), s.video_id.as_str(), s.video, s.duration)).collect();
        assert_eq!(tracks[3], ("Bleed It Out", "83QdkHypPF8", false, 165), "the album's song, its length");
        assert_eq!(tracks[0], ("Wake", "Me7TJDHCELk", true, 101), "not in the playlist: still its video");
        let asked: Vec<Value> = fake.asked().iter().map(body).collect();
        assert_eq!(asked.iter().map(|b| b["browseId"].as_str().unwrap_or_default()).collect::<Vec<_>>(), ["MPREb_WJjOQ3cXgzB", "VLOLAK5uy_nhFIdRwVkLNZsTznJAAKp7f7hEM-alxlo"]);
    }

    /// An album whose tracks are all songs asks nothing more than its page.
    #[test]
    fn an_album_of_songs_is_one_request() {
        let fake = Fake::answering(&[(200, &fixture("album"))]);
        let page = ready(InnerTube::default().album(&fake, "MPREb_K8qWMWVqXGi")).unwrap();
        assert!(page.songs.iter().all(|s| !s.video));
        assert_eq!(fake.asked().len(), 1);
    }

    /// A signed-in answer's like button says which songs the account liked.
    #[test]
    fn liked_songs_come_liked() {
        // The first song row, with a pressed like button as a signed-in answer has.
        let album = serde_json::from_str::<Value>(&fixture("album")).unwrap().to_string();
        let row = "\"musicResponsiveListItemRenderer\":{";
        assert!(album.contains(row));
        let album = album.replacen(row, &format!("{row}\"menu\":{{\"menuRenderer\":{{\"topLevelButtons\":[{{\"likeButtonRenderer\":{{\"likeStatus\":\"LIKE\"}}}}]}}}},"), 1);
        let page = ready(InnerTube::default().album(&Fake::answering(&[(200, &album)]), "MPREb_K8qWMWVqXGi")).unwrap();
        assert!(page.songs[0].liked);
        assert!(page.songs[1..].iter().all(|s| !s.liked), "the others not");
    }

    #[test]
    fn discovery_country_stays_on_search_suggestions_and_home() {
        let fake = Fake::with(vec![ok("suggestions"), ok("search_all"), ok("search_songs"), ok("search_albums"), ok("search_artists"), ok("queue"), ok("home"), ok("home_more"), ok("queue")]);
        let yt = InnerTube::with_country("JP");
        ready(yt.suggestions(&fake, "pink")).unwrap();
        ready(yt.search(&fake, "daft punk")).unwrap();
        ready(yt.home(&fake)).unwrap();
        let asked = fake.asked();
        assert_eq!(asked.len(), 9);
        for r in &asked {
            let client = &body(r)["context"]["client"];
            if r.url.contains("/music/get_queue") {
                assert!(client.get("gl").is_none());
            } else {
                assert_eq!(client["gl"], "JP", "{}", r.url);
            }
        }
    }

    #[test]
    fn suggestions_are_the_searches_youtube_offers() {
        let fake = Fake::answering(&[(200, &fixture("suggestions"))]);
        let found = ready(InnerTube::default().suggestions(&fake, "pink flo")).unwrap();
        assert_eq!(found[..2], ["pink floyd", "pink floyd time"]);
        assert_eq!(body(&fake.asked()[0])["input"], "pink flo");
        assert!(fake.asked()[0].url.contains("/music/get_search_suggestions"));
        assert_eq!(fake.asked()[0].header("X-Goog-FieldMask"), Some(SUGGESTION_FIELDS));
    }

    #[test]
    fn suggestions_also_come_in_music_shelves() {
        let v: Value = serde_json::from_str(&fixture("suggestions")).unwrap();
        let rows = &v["contents"][0]["searchSuggestionsSectionRenderer"]["contents"];
        let answer = json!({"contents": [{"sectionListRenderer": {"contents": [
            {"musicShelfRenderer": {"contents": [rows[0], {"musicResponsiveListItemRenderer": {}}]}},
            {"musicShelfRenderer": {"contents": [rows[1]]}}
        ]}}]});
        assert_eq!(parse::suggestions(&answer), ["pink floyd", "pink floyd time"]);
    }

    pub(crate) async fn yield_once() {
        let mut pending = true;
        std::future::poll_fn(|cx| {
            if std::mem::take(&mut pending) {
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            } else {
                std::task::Poll::Ready(())
            }
        }).await;
    }

    /// Full search answers on the second poll. A missing preview response stays pending.
    struct Progressive {
        full: Fake,
        preview: Fake,
    }

    impl Progressive {
        fn new(answers: &[(u16, &str)]) -> Self {
            Self {
                full: Fake::answering(&[(200, "{}"), (200, "{}"), (200, &fixture("search_albums")), (200, "{}")]),
                preview: Fake::answering(answers),
            }
        }

        fn run(&self, query: &str) -> (Option<SearchResults>, SearchResults) {
            self.run_with(&InnerTube::default(), query)
        }

        fn run_with(&self, api: &InnerTube, query: &str) -> (Option<SearchResults>, SearchResults) {
            let preview = std::cell::Cell::new(None);
            let mut search = std::pin::pin!(api.search_progressive(self, query, |p| preview.set(Some(p))));
            assert!(search.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
            assert_eq!(self.full.asked().len(), 4);
            let early = preview.take();
            // Words no song answers are searched the other way round, then for an artist, a poll later each.
            let result = (0..3).find_map(|_| match search.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
                std::task::Poll::Ready(found) => Some(found.unwrap()),
                std::task::Poll::Pending => None,
            }).expect("a fake request was left waiting");
            assert!(preview.take().is_none(), "late preview");
            (early, result)
        }
    }

    impl Http for Progressive {
        type Error = ();

        async fn send(&self, request: Request) -> std::result::Result<Response, ()> {
            if request.url.contains("/search?") {
                let response = self.full.send(request).await;
                yield_once().await;
                return response;
            }
            match self.preview.send(request).await {
                Ok(response) => Ok(response),
                Err(()) => std::future::pending().await,
            }
        }
    }

    #[test]
    fn progressive_search_previews_real_rows_then_returns_the_usual_search() {
        let queue = json!({"queueDatas": [
            {"content": {"playlistPanelVideoRenderer": {"videoId": "Ey8gm1W-e1Y", "title": {"runs": [{"text": "Another Brick"}]},
                "isPlayable": false, "lengthText": {"runs": [{"text": "3:59"}]}}}},
            {"content": {"playlistPanelVideoRenderer": {"videoId": "80LhtHY_fHw", "title": {"runs": [{"text": "Time"}]},
                "lengthText": {"runs": [{"text": "6:53"}]}}}}
        ]});
        let artist = Progressive::new(&[(200, &fixture("suggestions"))]);
        let (preview, result) = artist.run("pink flo");
        let found = preview.unwrap();
        assert_eq!(found.artists[0].id, "UCO6LS_5W7vqG9mALDNzSFug");
        assert_eq!(found.albums[0].id, "MPREb_tc3z4MYeOpY");
        assert!(found.songs.is_empty());
        assert_eq!(artist.preview.asked().len(), 1, "an artist is ready without a duration request");
        let http = Progressive::new(&[(200, &fixture("suggestions")), (200, &queue.to_string())]);
        let (preview, _) = http.run("Pink Floyd Time");
        let found = preview.unwrap();
        assert_eq!(found.songs.len(), 1);
        assert_eq!((&*found.songs[0].video_id, found.songs[0].duration), ("80LhtHY_fHw", 413));
        let requests = http.preview.asked();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].url.contains("/music/get_search_suggestions"));
        assert!(requests[1].url.contains("/music/get_queue"));
        assert_eq!(body(&requests[1])["videoIds"], json!(["80LhtHY_fHw"]));
        assert_eq!(requests[1].header("X-Goog-FieldMask"), Some(QUEUE_FIELDS));
        assert_eq!(result, ready(InnerTube::default().search(&Progressive::new(&[]).full, "pink flo")).unwrap());
    }

    #[test]
    fn exact_preview_starts_the_artist_while_search_is_pending() {
        let http = Progressive::new(&[(200, &fixture("suggestions"))]);
        let (preview, full) = http.run("pink floyd");
        let artist = &preview.unwrap().artists[0];
        let requests = http.preview.asked();
        assert_eq!(requests.len(), 3);
        assert_eq!(body(&requests[1])["browseId"], artist.id);
        assert_eq!(body(&requests[2])["browseId"], format!("MPAD{}", artist.id));
        assert!(!full.albums.is_empty(), "a slow artist page cannot delay search");
    }

    /// An artist page with Show all under its songs, and the list behind it: one song more, the page's
    /// second song first and its third under another id.
    fn artist_with_all_songs() -> (String, String) {
        let mut page: Value = serde_json::from_str(&fixture("artist")).unwrap();
        let songs = parse::artist(&page, "").top_songs;
        let shelves = page.pointer_mut("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents").unwrap();
        let shelf = shelves.as_array_mut().unwrap().iter_mut().find_map(|s| s.get_mut("musicShelfRenderer")).unwrap();
        shelf["bottomEndpoint"] = json!({ "browseEndpoint": { "browseId": "VLOLAK5uy_all" } });
        let mut list: Value = serde_json::from_str(&fixture("queue")).unwrap();
        let rows = list["queueDatas"].as_array_mut().unwrap();
        rows.push(rows[0].clone());
        for (row, (id, title)) in rows.iter_mut().zip([(&*songs[1].video_id, &*songs[1].title), (&songs[0].video_id, &songs[0].title), ("another-copy", &songs[2].title), ("one-more", "One more")]) {
            let song = &mut row["content"]["playlistPanelVideoRenderer"];
            (song["videoId"], song["title"]) = (id.into(), json!({ "runs": [{ "text": title }] }));
        }
        (page.to_string(), list.to_string())
    }

    fn ids(songs: &[Song]) -> Vec<&str> {
        songs.iter().map(|s| &*s.video_id).collect()
    }

    /// An artist's page is handed over while the rest is on its way, and nothing on it moves then. One
    /// that needs no waiting comes whole at once.
    #[test]
    fn an_artists_first_songs_stay_in_place_when_the_rest_come() {
        let (page, list) = artist_with_all_songs();
        let api = InnerTube::default();
        let held = Holding::after(vec![Response { status: 200, body: page.clone().into_bytes(), ..Default::default() }]);
        let mut part = None;
        let overview = ready(api.artist_overview(&held, "artist")).unwrap();
        assert!(held.asked(api.artist_in_parts(&held, &overview, |p| part = Some(p.clone()))) > 1);
        let part = part.expect("shown before anything else answered");
        assert!(!part.albums.is_empty() && part.top_songs.len() == 3);

        let fake = Fake::answering(&[(200, &page), (503, "{}"), (503, "{}"), (200, &list)]);
        let overview = ready(api.artist_overview(&fake, "artist")).unwrap();
        let (whole, _) = ready(api.artist_in_parts(&fake, &overview, |_| panic!("nothing was waited for")));
        assert_eq!(ids(&whole.top_songs), [ids(&part.top_songs), vec!["one-more"]].concat());
        assert!(whole.top_songs.iter().all(|s| s.duration > 0) && fake.asked().iter().filter(|r| r.url.contains("/get_queue")).count() == 1, "the list says their lengths");
    }

    /// The artist page an exact search loaded opens with every song and asks for nothing.
    #[test]
    fn exact_preview_loads_the_artists_full_list_of_songs() {
        let (page, list) = artist_with_all_songs();
        let http = Progressive::new(&[(200, &fixture("suggestions")), (200, &page), (200, &list)]);
        let api = InnerTube::default();
        let id = http.run_with(&api, "pink floyd").0.unwrap().artists[0].id.clone();
        let requests = http.preview.asked();
        assert_eq!(requests.len(), 3);
        assert_eq!(body(&requests[2])["playlistId"], "OLAK5uy_all");
        let later = Fake::with(Vec::new());
        let opened = ready(api.artist(&later, &id)).unwrap();
        assert_eq!((opened.top_songs.len(), ids(&opened.top_songs).last()), (4, Some(&"one-more")));
        assert!(!later.asked().iter().any(|r| body(r)["playlistId"] == "OLAK5uy_all"));
    }

    #[test]
    fn full_search_never_waits_for_a_preview_or_emits_an_empty_one() {
        let suggestions = fixture("suggestions");
        for (answers, count) in [
            (vec![], 1), (vec![(503, "{}")], 1), (vec![(200, "{}")], 1),
            (vec![(200, &suggestions)], 2), (vec![(200, &suggestions), (200, "{}")], 2),
        ] {
            let http = Progressive::new(&answers);
            let (preview, result) = http.run("Pink Floyd Time");
            assert!(preview.is_none());
            let requests = http.preview.asked();
            assert_eq!(requests.len(), count);
            if let Some(queue) = requests.get(1) {
                assert_eq!(body(queue)["videoIds"], json!(["80LhtHY_fHw"]));
            }
            assert!(!result.albums.is_empty());
        }
    }

    #[test]
    fn one_suggestion_page_can_confirm_an_accented_artist() {
        let reply = fixture("suggestions").replace("PINK FLOYD", "Björk").replace("pink floyd", "björk");
        let http = Progressive::new(&[(200, &reply)]);
        let (preview, _) = http.run("bjork");
        assert_eq!(preview.unwrap().artists[0].name, "Björk");
        assert_eq!(http.preview.asked().len(), 1);
        let other = Progressive::new(&[(200, &reply)]);
        assert!(other.run("bjorn").0.is_none());
    }

    #[test]
    fn a_listing_leaves_missing_portraits_for_the_cover_request() {
        let all = fixture("search_typo_all").replace("MUSIC_PAGE_TYPE_USER_CHANNEL", "MUSIC_PAGE_TYPE_ARTIST");
        let fake = Fake::answering(&[(200, &all), (200, "{}"), (200, "{}"), (200, "{}"), (200, &fixture("queue"))]);
        let api = InnerTube::default();
        let found = ready(api.search_listing(&fake, "Mahpra", |_| {})).unwrap();
        assert!(found.artists.iter().any(|a| a.name == "Maphra"));
        assert!(!fake.asked().iter().any(|r| r.url.contains("/browse")));
    }

    #[test]
    fn a_repeated_spelling_can_find_the_artist_but_never_a_profile() {
        let queries = ["ahpra", "mahpara doomed", "mahpara silence", "maphra bmth", "maphra metal"];
        let rows = queries.map(|q| json!({"searchSuggestionRenderer": {"navigationEndpoint": {"searchEndpoint": {"query": q}}}}));
        let typed = json!({"contents": [{"searchSuggestionsSectionRenderer": {"contents": rows}}]});
        let artist = |id: &str, page: &str| json!({"musicResponsiveListItemRenderer": {
            "navigationEndpoint": {"browseEndpoint": {"browseId": id, "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": page}}}},
            "flexColumns": [{"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Maphra"}]}}}]
        }});
        let profile = artist("UCaUbhZHASlYW9TlrKt1rLYg", "MUSIC_PAGE_TYPE_USER_CHANNEL");
        let official = artist("UCDRpiXyw9PHsm_YS0wOqRcQ", "MUSIC_PAGE_TYPE_ARTIST");
        for (rows, expected) in [(vec![&profile], None), (vec![&profile, &official, &official], Some("UCDRpiXyw9PHsm_YS0wOqRcQ"))] {
            let answer = json!({"contents": [{"sectionListRenderer": {"contents": [{"musicShelfRenderer": {"contents": rows}}]}}]});
            let http = Progressive::new(&[(200, &typed.to_string()), (200, &answer.to_string())]);
            let (preview, _) = http.run("Mahpra");
            assert_eq!(body(&http.preview.asked()[1])["input"], "maphra");
            assert_eq!(preview.as_ref().map(|p| p.artists[0].id.as_str()), expected);
        }
    }

    #[test]
    fn one_song_requests_only_its_video_and_preserves_artwork() {
        let item = json!({"videoId":"asked","title":{"runs":[{"text":"Time"}]}, "lengthText":{"runs":[{"text":"6:54"}]},
                          "thumbnail":{"thumbnails":[{"url":"https://example.org/cover"}]}});
        let page = json!({"queueDatas":[{"content":{"playlistPanelVideoRenderer":item}}]});
        let fake = Fake::answering(&[(200, &page.to_string())]);
        let song = ready(InnerTube::default().song(&fake, "asked")).unwrap().unwrap();
        assert_eq!((song.duration, song.thumbnail.as_deref()), (414, Some("https://example.org/cover")));
        assert_eq!(body(&fake.asked()[0])["videoIds"], json!(["asked"]));
        let other = Fake::answering(&[(200, &page.to_string()), (200, &fixture("radio"))]);
        assert_eq!(ready(InnerTube::default().song(&other, "djV11Xbc914")).unwrap().unwrap().title, "Take On Me");
        let down = Fake::answering(&[(503, "{}")]);
        assert_eq!(ready(InnerTube::default().song(&down, "asked")), Err(Error::Status(503)));
    }

    #[test]
    fn song_list_keeps_order_and_skips_missing_videos() {
        let fake = Fake::with(vec![ok("queue")]);
        let ids = ["5F28ye50-Kc", "missing", "hHZ4ej144rc"];
        let songs = ready(InnerTube::default().songs(&fake, &ids)).unwrap();
        assert_eq!(songs.iter().map(|s| s.video_id.as_str()).collect::<Vec<_>>(), ["5F28ye50-Kc", "hHZ4ej144rc"]);
        assert_eq!(fake.asked().len(), 1);
        assert_eq!(body(&fake.asked()[0])["videoIds"], json!(ids));
    }

    #[test]
    fn radio_asks_for_related_tracks_without_audio() {
        let fake = Fake::answering(&[(200, &fixture("radio"))]);
        let songs = ready(InnerTube::default().radio(&fake, "dQw4w9WgXcQ")).unwrap();
        assert_eq!(songs.iter().map(|s| (s.video_id.as_str(), s.title.as_str(), s.artist.as_str(), s.duration)).collect::<Vec<_>>(), [
            ("dQw4w9WgXcQ", "Never Gonna Give You Up", "Artist", 212),
            ("djV11Xbc914", "Take On Me", "Artist", 212),
        ]);
        assert_eq!(songs[0].album.as_ref().unwrap().id, "MPREb_album");
        assert_eq!(songs[0].artists[0].id, "UCartist");
        let asked = fake.asked();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].url.contains("/next?"));
        assert_eq!(body(&asked[0])["videoId"], "dQw4w9WgXcQ");
        assert_eq!(body(&asked[0])["playlistId"], "RDAMVMdQw4w9WgXcQ");
    }

    #[test]
    fn artist_headers_are_one_request_and_survive_a_retired_field() {
        for name in ["artist", "artist_channel"] {
            let artist = parse::artist(&serde_json::from_str(&fixture(name)).unwrap(), "UCx").artist;
            let fake = Fake::with(vec![ok(name)]);
            assert_eq!(ready(InnerTube::default().artist_header(&fake, "UCx")).unwrap(), artist);
            assert_eq!(fake.asked().len(), 1);
            let fake = Fake::with(vec![status(400, &[]), ok(name)]);
            assert_eq!(ready(InnerTube::default().artist_header(&fake, "UCx")).unwrap(), artist);
            let asked = fake.asked();
            assert!(asked[0].header("X-Goog-FieldMask").is_some());
            assert!(asked[1].header("X-Goog-FieldMask").is_none());
        }
    }

    /// A channel without top songs is asked for all its videos through its page's More, then their
    /// lengths; an artist with top songs is not.
    #[test]
    fn a_channel_page_asks_for_all_its_videos() {
        let fake = Fake::answering(&[(200, &fixture("artist_channel")), (200, &fixture("artist_channel_videos")), (200, &fixture("queue"))]);
        let page = ready(InnerTube::default().artist(&fake, "UCRv7T0DoP6Ndf469wcGiQNg")).unwrap();
        assert_eq!(page.top_songs.len(), 4, "the whole list, not the page's first three");
        let asked = fake.asked();
        assert_eq!(asked.len(), 3);
        assert_eq!(body(&asked[1])["browseId"], "UCRv7T0DoP6Ndf469wcGiQNg");
        assert!(body(&asked[1])["params"].is_string());
        assert!(asked[2].url.contains("music/get_queue"), "{}", asked[2].url);
        assert_eq!(body(&asked[2])["videoIds"].as_array().map(Vec::len), Some(4));

        let fake = Fake::answering(&[(200, &fixture("artist")), (200, "{}"), (200, &fixture("queue"))]);
        ready(InnerTube::default().artist(&fake, "UCRr1xG_2WIDs18a6cIiCxeA")).unwrap();
        assert!(fake.asked().iter().all(|r| body(r)["browseId"].as_str().is_none_or(|id| id.starts_with("MPAD") || id == "UCRr1xG_2WIDs18a6cIiCxeA")), "no videos asked");
    }

    /// A channel's videos YouTube Music answers a page at a time are read to their end.
    #[test]
    fn a_channel_reads_its_videos_past_their_first_page() {
        let mut grid: Value = serde_json::from_str(&fixture("artist_channel_videos")).unwrap();
        let g = grid.pointer_mut("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/0/gridRenderer").unwrap();
        let cards = g["items"].take();
        g["items"] = json!([]);
        g["continuations"] = json!([{ "nextContinuationData": { "continuation": "T1" } }]);
        let more = json!({ "continuationContents": { "gridContinuation": { "items": cards } } });
        let fake = Fake::answering(&[(200, &fixture("artist_channel")), (200, &grid.to_string()), (200, &more.to_string()), (200, &fixture("queue"))]);
        let page = ready(InnerTube::default().artist(&fake, "UCRv7T0DoP6Ndf469wcGiQNg")).unwrap();
        assert_eq!(page.top_songs.len(), 4);
        assert!(page.top_songs.iter().all(|s| !s.artist.is_empty()), "by the channel");
        assert_eq!(body(&fake.asked()[2])["continuation"], "T1");

        let mut repeated = more;
        repeated["continuationContents"]["gridContinuation"]["continuations"] = json!([{"nextContinuationData":{"continuation":"T1"}}]);
        let fake = Fake::answering(&[(200, &fixture("artist_channel")), (200, &grid.to_string()), (200, &repeated.to_string()), (200, &fixture("queue"))]);
        let page = ready(InnerTube::default().artist(&fake, "UCRv7T0DoP6Ndf469wcGiQNg")).unwrap();
        assert_eq!(page.top_songs.len(), 4);
        assert_eq!(fake.asked().iter().filter(|r| body(r)["continuation"] == "T1").count(), 1);
    }

    /// A channel YouTube Music lists only its newest videos of gets the older ones from its youtube.com
    /// videos tab, oldest first a page at a time until one it listed, after them and each once.
    #[test]
    fn a_long_channel_gets_its_older_videos_from_youtube() {
        let mut grid: Value = serde_json::from_str(&fixture("artist_channel_videos")).unwrap();
        let items = grid.pointer_mut("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/0/gridRenderer/items").unwrap();
        let card = items[0].clone();
        *items = json!((0..MUSIC_CHANNEL_VIDEOS).map(|i| {
            let mut c = card.clone();
            c["musicTwoRowItemRenderer"]["navigationEndpoint"]["watchEndpoint"]["videoId"] = json!(format!("new{i}"));
            c
        }).collect::<Vec<_>>());
        let lockup = |id: &str| json!({ "richItemRenderer": { "content": { "lockupViewModel": {
            "contentId": id, "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
            "metadata": { "lockupMetadataViewModel": { "title": { "content": format!("Cover {id}") } } },
            "contentImage": { "thumbnailViewModel": { "overlays": [{ "thumbnailBottomOverlayViewModel": { "badges": [{ "thumbnailBadgeViewModel": { "text": "8:17" } }] } }] } },
        } } } });
        let more = |token: &str| json!({ "continuationItemRenderer": { "continuationEndpoint": { "continuationCommand": { "token": token } } } });
        let tab = json!({ "header": { "chipViewModel": { "text": "Oldest", "tapCommand": { "innertubeCommand": { "continuationCommand": { "token": "OLDEST" } } } } } });
        let first = json!({ "onResponseReceivedActions": [{ "reloadContinuationItemsCommand": { "continuationItems": [lockup("old0"), lockup("old1"), more("SECOND")] } }] });
        let second = json!({ "onResponseReceivedActions": [{ "appendContinuationItemsAction": { "continuationItems": [lockup("old2"), lockup("new179"), lockup("new178"), more("THIRD")] } }] });
        let answers = [fixture("artist_channel"), grid.to_string(), tab.to_string(), first.to_string(), second.to_string(), fixture("queue")];
        let fake = Fake::answering(&answers.iter().map(|a| (200, a.as_str())).collect::<Vec<_>>());
        let held = Holding::after(vec![ok("artist_channel"), Response { status: 200, body: grid.to_string().into_bytes(), set_cookies: vec![] }]);
        assert_eq!(held.asked(InnerTube::default().artist(&held, "UCchannel")), 4, "older videos and lengths together");
        let page = ready(InnerTube::default().artist(&fake, "UCRv7T0DoP6Ndf469wcGiQNg")).unwrap();
        let ids: Vec<&str> = page.top_songs.iter().map(|s| s.video_id.as_str()).collect();
        assert_eq!(ids.len(), MUSIC_CHANNEL_VIDEOS + 3);
        assert_eq!((ids[0], ids[MUSIC_CHANNEL_VIDEOS - 1]), ("new0", "new179"));
        assert_eq!(&ids[MUSIC_CHANNEL_VIDEOS..], ["old2", "old1", "old0"], "newest first, after YouTube Music's");
        let old = &page.top_songs[MUSIC_CHANNEL_VIDEOS];
        assert_eq!((old.title.as_str(), old.duration, old.video, old.artist.is_empty()), ("Cover old2", 497, true, false));
        let asked = fake.asked();
        assert!(asked[2].url.contains("www.youtube.com"), "{}", asked[2].url);
        assert_eq!((body(&asked[2])["browseId"].as_str(), body(&asked[2])["params"].as_str()), (Some("UCRv7T0DoP6Ndf469wcGiQNg"), Some(VIDEOS_TAB)));
        let tokens: Vec<Value> = asked[3..5].iter().map(|r| body(r)["continuation"].clone()).collect();
        assert_eq!(tokens, [json!("OLDEST"), json!("SECOND")]);
        assert_eq!(asked.len(), 6, "no page past the one reaching a listed video");
        assert!(asked[5].url.contains("music/get_queue"), "{}", asked[5].url);
    }

    /// An artist's page shows the first of its albums and singles; their shelves' More lists them all,
    /// which lead the page's, each once.
    #[test]
    fn an_artist_page_lists_every_release() {
        // The fixture's More links as YouTube sends them now, with the params that pick albums or singles.
        fn with_params(v: &mut Value) {
            match v {
                Value::Object(o) => {
                    if o.get("browseId").and_then(Value::as_str).is_some_and(|id| id.starts_with("MPAD")) {
                        o.insert("params".into(), "albums".into());
                    }
                    o.values_mut().for_each(with_params);
                }
                Value::Array(a) => a.iter_mut().for_each(with_params),
                _ => {}
            }
        }
        let mut page: Value = serde_json::from_str(&fixture("artist")).unwrap();
        with_params(&mut page);
        let page = page.to_string();
        // An incomplete combined grid must fall back to the original shelf requests.
        let fake = Fake::answering(&[(200, &page), (200, &fixture("artist_albums")), (200, &fixture("artist_albums")), (200, "{}"), (200, &fixture("queue"))]);
        let found = ready(InnerTube::default().artist(&fake, "UCRr1xG_2WIDs18a6cIiCxeA")).unwrap();
        let asked = fake.asked();
        assert!(body(&asked[1])["params"].is_null());
        assert_eq!((body(&asked[2])["browseId"].as_str(), body(&asked[2])["params"].as_str()), (Some("MPADUCRr1xG_2WIDs18a6cIiCxeA"), Some("albums")));
        let titles: Vec<&str> = found.albums.iter().take(3).map(|a| a.title.as_str()).collect();
        assert_eq!(titles, ["From Zero", "From Zero: A Cappellas + Instrumentals", "From Zero: A Cappellas"]);
        assert_eq!((found.albums[0].release_type.as_deref(), found.albums[0].year), (Some("Album"), 2024));
        assert_eq!(found.albums[0].artist, found.artist.name, "the page's artist where the list names no one");
        assert!(found.albums.len() > 3, "the page's own after");
        let mut ids: Vec<&str> = found.albums.iter().map(|a| a.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), found.albums.len(), "each once");
    }

    #[test]
    fn names_close_to_the_query() {
        let cases = [
            ("Mahpra", "Maphra", true),
            ("Mahpra", "MAPHRA", true),
            ("daft punk", "Daft Punk", true),
            ("daftpunk", "Daft-Punk!", true),
            ("radiohed", "Radiohead", true),
            ("Mahpra", "Maphra Wilson", false),
            ("Mahpra", "Faouzia", false),
            ("abc", "abd", false),
            ("", "", false),
        ];
        for (query, name, want) in cases {
            assert_eq!(close(query, name), want, "{query} / {name}");
        }
    }

    /// A misspelled query finds the artist and the profile its songs credit, with their pictures, before
    /// the rest of those songs' artists; YouTube's own list, all others for it, is left out.
    #[test]
    fn a_search_finds_the_artists_its_songs_credit() {
        let pages = [fixture("artist"), fixture("artist_channel")];
        let fake = Fake::answering(&[(200, &fixture("search_typo_all")), (200, &fixture("search_typo_songs")), (200, "{}"), (200, &fixture("search_typo_artists")), (200, &pages[0]), (200, &pages[1]), (200, &fixture("queue"))]);
        let found = ready(InnerTube::default().search(&fake, "Mahpra")).unwrap();
        let artists: Vec<(&str, &str)> = found.artists.iter().map(|a| (a.name.as_str(), a.id.as_str())).collect();
        assert_eq!(&artists[..2], [("Maphra", "UCDRpiXyw9PHsm_YS0wOqRcQ"), ("MAPHRA", "UCaUbhZHASlYW9TlrKt1rLYg")]);
        assert!(!artists.iter().any(|&(name, _)| name == "Bring Me The Horizon"), "not asked for");
        let asked = fake.asked();
        let looked_up: Vec<Value> = asked[4..].iter().map(|r| body(r)["browseId"].clone()).collect();
        assert_eq!(looked_up, [json!("UCDRpiXyw9PHsm_YS0wOqRcQ"), json!("UCaUbhZHASlYW9TlrKt1rLYg"), Value::Null], "the two named alike, whose pages give their pictures, then the queue");
        assert!(found.artists[..2].iter().all(|a| a.thumbnail.is_some()), "their pages' pictures");
        let mut ids: Vec<&str> = artists.iter().map(|a| a.1).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), artists.len(), "each once");
    }

    /// Answers the first requests with `answers` and holds every one after: what is asked before an
    /// answer comes is what goes out side by side.
    struct Holding {
        answers: Mutex<Vec<Response>>,
        asked: Mutex<usize>,
    }

    impl Holding {
        fn after(answers: Vec<Response>) -> Holding {
            Holding { answers: Mutex::new(answers.into_iter().rev().collect()), asked: Mutex::new(0) }
        }

        /// How many requests `f` has made once only held ones are left.
        fn asked<F: Future>(&self, f: F) -> usize {
            let mut f = std::pin::pin!(f);
            assert!(f.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
            *self.asked.lock().unwrap()
        }
    }

    impl Http for Holding {
        type Error = ();
        fn send(&self, request: Request) -> impl Future<Output = std::result::Result<Response, ()>> + Send {
            let answer = if request.url == GUEST_SESSION_URL {
                Some(Response::default())
            } else {
                *self.asked.lock().unwrap() += 1;
                self.answers.lock().unwrap().pop()
            };
            async move {
                match answer {
                    Some(a) => Ok(a),
                    None => std::future::pending().await,
                }
            }
        }
    }

    #[test]
    fn a_searchs_first_part_comes_before_its_lengths_and_pictures() {
        let pages = [fixture("artist"), fixture("artist_channel")];
        let fake = Fake::answering(&[(200, &fixture("search_typo_all")), (200, &fixture("search_typo_songs")), (200, &fixture("search_albums").replace("Daft Punk", "Maphra")), (200, &fixture("search_typo_artists")), (200, &pages[0]), (200, &pages[1]), (200, &fixture("queue"))]);
        let mut part = None;
        let found = ready(InnerTube::default().search_in_parts(&fake, "Mahpra", |p| part = Some((p.clone(), fake.asked().len())))).unwrap();
        let (part, asked) = part.unwrap();
        assert_eq!(asked, 4 + 2, "given after the pages of the two named alike, before the lengths");
        assert!(!part.albums.is_empty());
        assert_eq!((&part.albums, &part.playlists), (&found.albums, &found.playlists), "its albums and playlists final");
        let ids = |a: &[Artist]| a.iter().map(|a| a.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&part.artists), ids(&found.artists), "the same artists, some yet without pictures");
    }

    /// Songs looked up by name take one request while the songs filter knows them; else the wide search looks.
    #[test]
    fn a_song_found_by_name_takes_one_request() {
        let searches = |f: &Fake| f.asked().iter().filter(|r| r.url.contains("/search?")).count();
        let fake = Fake::answering(&[(200, &fixture("search_songs"))]);
        let found = ready(InnerTube::default().find_tracks(&fake, "Daft Punk Da Funk")).unwrap();
        assert_eq!((found.songs[0].title.as_str(), searches(&fake)), ("Da Funk", 1));
        let fake = Fake::answering(&[(200, "{}"), (200, &fixture("search_all")), (200, &fixture("search_songs")), (200, &fixture("search_artists")), (200, &fixture("queue"))]);
        let found = ready(InnerTube::default().find_tracks(&fake, "Daft Punk Fresh")).unwrap();
        assert_eq!((found.songs[0].title.as_str(), searches(&fake)), ("Daft Punk — Fresh (Extended)", 6), "only a fan's upload, looked for in the other word orders too");
    }

    /// The song a query names leads whatever the word order, one only the songs filter found too; words
    /// no song answers are asked again the other way round.
    #[test]
    fn what_the_query_names_leads_a_search() {
        let found = |query: &str, songs: &str, again: &str| {
            let fake = Fake::answering(&[(200, &fixture("search_all")), (200, songs), (200, &fixture("search_albums")), (200, &fixture("search_artists")), (200, again), (200, &fixture("queue"))]);
            let found = ready(InnerTube::default().search(&fake, query)).unwrap();
            (found.songs[0].title.clone(), fake.asked().iter().filter(|r| body(r)["query"] == "da funk daft punk").count())
        };
        let songs = fixture("search_songs");
        assert_eq!(found("da funk daft punk", &songs, "{}"), ("Da Funk".into(), 4));
        assert_eq!(found("daft punk da funk", &songs, "{}"), ("Da Funk".into(), 0));
        assert_eq!(found("daft punk da funk", "{}", &songs), ("Da Funk".into(), 1));
    }

    /// A song in no search is found through its artist's page: among the top songs, or on the release it names.
    #[test]
    fn a_song_no_search_answers_is_looked_for_on_its_artists_page() {
        /// Knows an artist by name alone, and that artist's pages.
        struct Known(Mutex<Vec<Value>>);
        impl Http for Known {
            type Error = ();
            async fn send(&self, request: Request) -> std::result::Result<Response, ()> {
                let body = body(&request);
                self.0.lock().unwrap().push(body.clone());
                let answer = match (body["query"].as_str(), body["browseId"].as_str()) {
                    (Some(q), _) if q.eq_ignore_ascii_case("daft punk") && body["params"].as_str() == ARTISTS => fixture("search_artists"),
                    (None, Some(id)) if id.starts_with("MPREb") => fixture("album").replace("Give Life Back to Music", "TRON: Legacy"),
                    (None, Some(id)) if id.starts_with("UC") => fixture("artist"),
                    _ => "{}".into(),
                };
                Ok(Response { status: 200, body: answer.into_bytes(), set_cookies: Vec::new() })
            }
        }
        for (query, title) in [("Instant Crush Daft Punk", "Instant Crush (feat. Julian Casablancas)"), ("Daft Punk - TRON Legacy", "TRON: Legacy"), ("Daft Punk", "Instant Crush (feat. Julian Casablancas)")] {
            let http = Known(Mutex::default());
            let found = ready(InnerTube::default().find_tracks(&http, query)).unwrap();
            assert_eq!(found.songs.first().map(|s| s.title.as_str()), Some(title), "{query}");
            assert!(http.0.lock().unwrap().len() < 20, "{query}");
        }
        let http = Known(Mutex::default());
        let found = ready(InnerTube::default().search(&http, "tron legacy daft punk")).unwrap();
        assert_eq!((found.songs.len(), found.albums[0].title.as_str()), (1, "TRON: Legacy"));
        let found = ready(InnerTube::default().search(&Known(Mutex::default()), "daft punk no such song")).unwrap();
        assert!(found.songs.is_empty() && found.albums.is_empty());
    }

    /// Where YouTube's first page of songs is mostly padding, the next one is not offered.
    #[test]
    fn a_page_of_padding_is_the_last() {
        let shelf = "/contents/tabbedSearchResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/1/musicShelfRenderer";
        let mut songs: Value = serde_json::from_str(&fixture("search_songs")).unwrap();
        songs.pointer_mut(shelf).unwrap()["continuations"] = serde_json::json!([{ "nextContinuationData": { "continuation": "next" } }]);
        let more = |query: &str| {
            let fake = Fake::answering(&[(200, "{}"), (200, &songs.to_string()), (200, "{}"), (200, "{}")]);
            ready(InnerTube::default().search(&fake, query)).unwrap().more.songs
        };
        assert_eq!(more("daft punk").as_deref(), Some("next"));
        assert_eq!(more("da funk"), None);
    }

    /// An album's name brings up its songs in their order, those no search lists too.
    #[test]
    fn a_search_for_an_album_lists_its_songs() {
        struct Shop;
        impl Http for Shop {
            type Error = ();
            async fn send(&self, request: Request) -> std::result::Result<Response, ()> {
                let body = body(&request);
                let answer = match (body["query"].is_string(), body["params"].as_str(), body["browseId"].as_str()) {
                    (true, None, _) => fixture("search_albums"),
                    (true, params, _) if params == ALBUMS => fixture("search_albums"),
                    (_, _, Some(id)) if id.starts_with("MPREb") => fixture("album"),
                    _ => "{}".into(),
                };
                Ok(Response { status: 200, body: answer.into_bytes(), set_cookies: Vec::new() })
            }
        }
        let found = ready(InnerTube::default().search(&Shop, "random access memories")).unwrap();
        assert_eq!(found.songs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Give Life Back to Music", "The Game of Love", "Giorgio by Moroder"]);
        assert_eq!(found.albums[0].title, "Random Access Memories");
    }

    #[test]
    fn track_search_does_not_wait_for_artists_when_no_profile_is_credited() {
        let all = fixture("search_typo_all").replace("MUSIC_PAGE_TYPE_USER_CHANNEL", "MUSIC_PAGE_TYPE_ARTIST");
        let fake = Fake::answering(&[(200, &all), (200, &fixture("search_typo_songs")), (503, "{}"), (200, &fixture("queue"))]);
        let found = ready(InnerTube::default().search_tracks(&fake, "Mahpra")).unwrap();
        assert_eq!(found.songs[0].title, "Doomed");
        assert!(fake.asked().iter().any(|r| r.url.contains("/get_queue")));
    }

    #[test]
    fn the_first_results_include_lengths_that_arrived_during_artist_checks() {
        struct SlowBrowse(Fake);
        impl Http for SlowBrowse {
            type Error = ();
            async fn send(&self, request: Request) -> std::result::Result<Response, ()> {
                if request.url.contains("/browse") {
                    yield_once().await;
                }
                self.0.send(request).await
            }
        }
        let all = fixture("search_typo_all");
        let v = parse::search(&serde_json::from_str(&all).unwrap());
        let id = &v.songs.iter().find(|s| s.video && s.duration == 0).unwrap().video_id;
        let queue = fixture("queue").replace("hHZ4ej144rc", id);
        let fake = SlowBrowse(Fake::answering(&[(200, &all), (200, &fixture("search_typo_songs")), (200, "{}"),
            (200, &fixture("search_typo_artists")), (200, &queue), (200, "{}"), (200, "{}")]));
        let mut first = None;
        let api = InnerTube::default();
        let found = {
            let mut f = std::pin::pin!(api.search_in_parts(&fake, "Mahpra", |r| first = Some(r.clone())));
            assert!(f.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
            ready(f).unwrap()
        };
        let duration = |r: &SearchResults| r.songs.iter().find(|s| s.video_id == *id).unwrap().duration;
        assert!(duration(&found) > 0);
        assert_eq!(duration(&first.unwrap()), duration(&found));
    }

    #[test]
    fn searches_go_out_side_by_side() {
        let held = Holding::after(Vec::new());
        assert_eq!(held.asked(InnerTube::default().search(&held, "q")), 4);
    }

    #[test]
    fn video_lengths_start_before_slow_filters_finish() {
        let held = Holding::after(vec![ok("search_typo_all")]);
        assert_eq!(held.asked(InnerTube::default().search(&held, "Mahpra")), 5);
        let held = Holding::after(vec![ok("search_typo_all")]);
        assert_eq!(held.asked(InnerTube::default().search_tracks(&held, "Mahpra")), 4, "three filters and durations");
    }

    /// The queue and the artist pages can all be in flight together.
    #[test]
    fn a_search_asks_the_pages_of_artists_named_alike_together() {
        let searched = || vec![ok("search_typo_all"), ok("search_typo_songs"), Response { status: 200, body: b"{}".to_vec(), set_cookies: Vec::new() }, ok("search_typo_artists")];
        for received in 2..=4 {
            let held = Holding::after(searched().into_iter().take(received).collect());
            assert_eq!(held.asked(InnerTube::default().search(&held, "Mahpra")), 4 + 2 + 1, "both artists and the queue after {received} searches");
        }
        let held = Holding::after([searched(), vec![ok("artist"), ok("artist_channel")]].concat());
        assert_eq!(held.asked(InnerTube::default().search(&held, "Mahpra")), 4 + 2 + 1, "no extra lookups for the same pictures");
    }

    #[test]
    fn related_searches_share_artist_lookups_until_the_channel_changes() {
        let answers = || [ok("search_typo_all"), ok("search_typo_songs"), ok("search_albums"), ok("search_typo_artists")];
        let first = answers().into_iter().chain([ok("artist"), ok("artist_channel"), ok("queue")]);
        let fake = Fake::with(first.chain(answers()).chain([ok("queue")]).collect());
        let api = InnerTube::default();
        let one = ready(api.search(&fake, "maphra")).unwrap();
        let two = ready(api.search(&fake, "mahpra")).unwrap();
        let pages = || fake.asked().iter().filter(|r| r.url.contains("/browse?")).count();
        assert_eq!(pages(), 2);
        assert_eq!(one.songs[0], two.songs[0]);
        api.set_channel(Some("different".into()));
        let held = Holding::after(answers().into());
        assert_eq!(held.asked(api.search(&held, "mahpra")), 7);
    }

    /// An artist's page and her own channel's, from the fixtures: Maphra's releases and MAPHRA's videos,
    /// a video titled `title`.
    fn maphra(title: &str) -> (String, String) {
        let shelf = "/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents";
        let edit = |name: &str, at: &[(&str, &str)]| {
            let mut v: Value = serde_json::from_str(&fixture(name)).unwrap();
            for (pointer, text) in at {
                *v.pointer_mut(pointer).unwrap() = json!(text);
            }
            v.to_string()
        };
        let artist = edit("artist", &[("/header/musicImmersiveHeaderRenderer/title/runs/0/text", "Maphra"), (&format!("{shelf}/1/musicCarouselShelfRenderer/contents/0/musicTwoRowItemRenderer/title/runs/0/text"), "Kill or be Killed")]);
        let video = format!("{shelf}/0/musicCarouselShelfRenderer/contents/0/musicTwoRowItemRenderer/title/runs/0/text");
        // The fixture's channel, under the id the search fixtures give MAPHRA.
        let channel = edit("artist_channel", &[("/header/musicVisualHeaderRenderer/title/runs/0/text", "MAPHRA"), (&video, title)]);
        (artist, channel.replace("UCRv7T0DoP6Ndf469wcGiQNg", "UCaUbhZHASlYW9TlrKt1rLYg"))
    }

    const MAPHRA_VIDEO: &str = "Jutes - Kill or be Killed (MAPHRA Vocal Cover)";

    /// An artist's own channel comes with its videos credited to her; a channel's artist is told back.
    #[test]
    fn an_artist_and_her_channel_find_each_other() {
        const ARTIST: &str = "UCDRpiXyw9PHsm_YS0wOqRcQ";
        const CHANNEL: &str = "UCaUbhZHASlYW9TlrKt1rLYg";
        let (artist, channel) = maphra(MAPHRA_VIDEO);
        let searched = [(200, fixture("search_typo_all")), (200, fixture("search_typo_artists"))];
        let page = parse::artist(&serde_json::from_str(&artist).unwrap(), ARTIST);
        let answers = [searched.to_vec(), vec![(200, channel.clone()), (200, "{}".into()), (200, fixture("queue"))]].concat();
        let fake = Fake::answering(&answers.iter().map(|(s, b)| (*s, b.as_str())).collect::<Vec<_>>());
        let found = ready(InnerTube::default().channel_of(&fake, &page)).unwrap().expect("her channel");
        assert_eq!(found.artist.id, CHANNEL);
        assert_eq!(fake.asked().iter().filter(|r| body(r)["browseId"] == CHANNEL && body(r)["params"].is_null()).count(), 1, "reuse the channel that matched");
        let video = found.top_songs.iter().find(|s| s.title == MAPHRA_VIDEO).unwrap();
        assert_eq!((video.artist.as_str(), video.artists[0].id.as_str()), ("Maphra", ARTIST), "her videos are hers");
        let channel_page = parse::artist(&serde_json::from_str(&channel).unwrap(), CHANNEL);
        let answers = [searched.to_vec(), vec![(200, artist.clone())]].concat();
        let fake = Fake::answering(&answers.iter().map(|(s, b)| (*s, b.as_str())).collect::<Vec<_>>());
        let back = ready(InnerTube::default().artist_of(&fake, &channel_page)).unwrap().expect("her artist");
        assert_eq!((back.id.as_str(), back.name.as_str()), (ARTIST, "Maphra"));
        let (_, unrelated) = maphra("Something else");
        let channel_page = parse::artist(&serde_json::from_str(&unrelated).unwrap(), CHANNEL);
        let fake = Fake::answering(&answers.iter().map(|(s, b)| (*s, b.as_str())).collect::<Vec<_>>());
        assert_eq!(ready(InnerTube::default().artist_of(&fake, &channel_page)).unwrap(), None, "a channel only named alike");
    }

    #[test]
    fn album_results_do_not_hold_up_artist_checks() {
        struct SlowAlbums(Holding);
        impl Http for SlowAlbums {
            type Error = ();
            async fn send(&self, request: Request) -> std::result::Result<Response, ()> {
                if body(&request)["params"].as_str() == ALBUMS {
                    return std::future::pending().await;
                }
                self.0.send(request).await
            }
        }
        let http = SlowAlbums(Holding::after(vec![ok("search_typo_all"), ok("search_typo_songs"), ok("search_typo_artists")]));
        assert_eq!(http.0.asked(InnerTube::default().search(&http, "Mahpra")), 6, "three filters, two profiles and the queue");
    }

    #[test]
    fn namesakes_do_not_crowd_out_the_channel_on_a_direct_visit() {
        let (artist, channel) = maphra(MAPHRA_VIDEO);
        let page = parse::artist(&serde_json::from_str(&artist).unwrap(), "UCDRpiXyw9PHsm_YS0wOqRcQ");
        let listed = fixture("search_typo_artists").replace("Bring Me The Horizon", "Maphra").replace("Spiritbox", "Maphra");
        let fake = Fake::answering(&[(200, &fixture("search_typo_all")), (200, &listed), (200, &channel), (200, "{}"), (200, &fixture("queue"))]);
        let found = ready(InnerTube::default().channel_of(&fake, &page)).unwrap().unwrap();
        assert_eq!(found.artist.id, "UCaUbhZHASlYW9TlrKt1rLYg");
        assert_eq!(body(&fake.asked()[2])["browseId"], found.artist.id);
    }

    #[test]
    fn song_search_skips_a_profile_with_no_songs_to_recredit() {
        let all = fixture("search_typo_all").replace("MAPHRA", "Another Channel");
        let listed = fixture("search_typo_artists").replace("Bring Me The Horizon", "Maphra")
            .replace("UCGNMi-3h6Tx72EfbW6f2BxQ", "UCuncredited")
            .replace("MUSIC_PAGE_TYPE_ARTIST", "MUSIC_PAGE_TYPE_USER_CHANNEL");
        let fake = Fake::answering(&[(200, &all), (200, &fixture("search_typo_songs")), (200, &listed), (200, &fixture("queue"))]);
        let found = ready(InnerTube::default().search_tracks(&fake, "Mahpra")).unwrap();
        assert!(!found.songs.is_empty());
        assert!(!fake.asked().iter().any(|r| r.url.contains("/browse")));
    }

    #[test]
    fn opening_the_artist_finishes_the_pages_that_matched_in_search() {
        for preview in [false, true] {
            let api = InnerTube::default();
            let (artist, channel) = maphra(MAPHRA_VIDEO);
            let artist = artist.replace("khnokW3Mw24", "DIEI2YLYg6o").replace("Rgrt_8mXrK8", "BT0uWJEvOwc").replace("wU26xVT_vBU", "ZvD-QlkAWFc");
            let id = "UCDRpiXyw9PHsm_YS0wOqRcQ";
            if preview {
                ready(api.artist_summary(&Fake::answering(&[(200, &artist), (200, "{}")]), id)).unwrap();
            }
            let (all, songs, artists, queue) = (fixture("search_typo_all"), fixture("search_typo_songs"), fixture("search_typo_artists"), fixture("queue"));
            let mut replies = vec![(200, all.as_str()), (200, &songs), (200, "{}"), (200, &artists)];
            if !preview {
                replies.push((200, &artist));
            }
            replies.extend([(200, channel.as_str()), (200, queue.as_str())]);
            let fake = Fake::answering(&replies);
            let found = ready(api.search(&fake, "Mahpra")).unwrap();
            assert_eq!(found.artists[0].id, id, "the verified artist of the top song beats unrelated suggestions");
            let later = Fake::answering(&[(200, "{}"), (200, "{}"), (200, "{}"), (200, "{}"), (200, &fixture("queue"))]);
            let (page, videos) = ready(api.artist_with_channel(&later, id)).unwrap();
            assert_eq!(later.asked().iter().filter(|r| body(r)["videoIds"].is_array()).count(), 1, "only channel videos need lengths");
            assert_eq!(page.top_songs[0].duration, 276);
            let videos = videos.unwrap();
            assert_eq!(page.artist.name, "Maphra");
            assert!(videos.top_songs.iter().any(|s| s.title == MAPHRA_VIDEO && s.artists[0].id == id));
            assert_eq!(ready(api.artist_of(&later, &videos)).unwrap().unwrap().id, id);
            let requests = later.asked();
            assert!(requests.iter().all(|r| !r.url.contains("/search") && !(body(r)["browseId"] == id || (body(r)["browseId"] == videos.artist.id && body(r)["params"].is_null()))));
            assert!(requests.iter().any(|r| body(r)["browseId"].as_str().is_some_and(|s| s.starts_with("MPAD"))));
            api.set_channel(Some("different".into()));
            assert!(ready(api.artist(&Fake::with(vec![]), id)).is_err());
        }
    }

    #[test]
    fn a_late_artist_can_rule_out_an_early_match() {
        struct LateArtists(Fake);
        impl Http for LateArtists {
            type Error = ();
            async fn send(&self, request: Request) -> std::result::Result<Response, ()> {
                let body = body(&request);
                let answer = self.0.send(request);
                if body["params"].as_str() == ARTISTS || body["browseId"] == "UCaUbhZHASlYW9TlrKt1rLYg" {
                    std::future::poll_fn(|_| {
                        if self.0.asked.lock().unwrap().len() >= 7 { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }
                    }).await;
                }
                answer.await
            }
        }
        let (artist, channel) = maphra(MAPHRA_VIDEO);
        for ambiguous in [false, true] {
            let mut listed = fixture("search_typo_artists");
            if ambiguous {
                listed = listed.replace("Bring Me The Horizon", "Maphra");
            }
            let http = LateArtists(Fake::answering(&[(200, &fixture("search_typo_all")), (200, &fixture("search_typo_songs")),
                (200, "{}"), (200, &listed), (200, &artist), (200, &channel), (200, &fixture("queue")), (200, &artist)]));
            let api = InnerTube::default();
            let mut search = std::pin::pin!(api.search(&http, "Mahpra"));
            assert!(search.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
            assert_eq!(http.0.asked().len(), 7);
            let found = ready(search).unwrap();
            assert_eq!(found.artists.iter().any(|a| a.id == "UCaUbhZHASlYW9TlrKt1rLYg"), ambiguous);
            assert_eq!(http.0.asked().len(), 7 + usize::from(ambiguous), "reuse both early pages");
        }
    }

    #[test]
    fn a_channel_needs_one_unambiguous_artist() {
        let (artist, channel) = maphra(MAPHRA_VIDEO);
        let listed = fixture("search_typo_artists").replace("Bring Me The Horizon", "Maphra");
        for second in [(200, artist.as_str()), (503, "{}")] {
            let fake = Fake::answering(&[(200, &fixture("search_typo_all")), (200, &fixture("search_typo_songs")), (200, "{}"), (200, &listed),
                (200, &artist), second, (200, &channel), (200, &fixture("queue"))]);
            let found = ready(InnerTube::default().search(&fake, "Mahpra")).unwrap();
            assert!(found.artists.iter().any(|a| a.id == "UCaUbhZHASlYW9TlrKt1rLYg"));
            assert!(found.songs.iter().any(|s| s.artists.iter().any(|a| a.id == "UCaUbhZHASlYW9TlrKt1rLYg")));
        }
    }

    #[test]
    fn two_matching_channels_stay_separate() {
        let (artist, channel) = maphra(MAPHRA_VIDEO);
        let listed = fixture("search_typo_artists").replace("Bring Me The Horizon", "Maphra")
            .replace("MUSIC_PAGE_TYPE_ARTIST", "MUSIC_PAGE_TYPE_USER_CHANNEL");
        let other = channel.replace("UCaUbhZHASlYW9TlrKt1rLYg", "UCGNMi-3h6Tx72EfbW6f2BxQ");
        let fake = Fake::answering(&[(200, &fixture("search_typo_all")), (200, &fixture("search_typo_songs")), (200, "{}"), (200, &listed),
            (200, &artist), (200, &other), (200, &channel), (200, &fixture("queue"))]);
        let found = ready(InnerTube::default().search(&fake, "Mahpra")).unwrap();
        assert_eq!(found.artists.iter().filter(|a| a.name.eq_ignore_ascii_case("maphra")).count(), 3);
    }

    #[test]
    fn liking_a_song_invalidates_its_artists_old_page() {
        let api = signed_in();
        let http = Fake::answering(&[(200, &fixture("artist")), (200, "{}")]);
        let page = ready(api.lookup_artist(&http, "UCartist")).unwrap();
        ready(api.like(&http, &page.page.top_songs[0].video_id, true)).unwrap();
        assert!(ready(api.artist(&http, "UCartist")).is_err(), "the next visit must ask for current likes");
    }

    #[test]
    fn unrelated_artists_with_the_same_name_need_no_channel_check() {
        let all = fixture("search_typo_all").replace("MUSIC_PAGE_TYPE_USER_CHANNEL", "MUSIC_PAGE_TYPE_ARTIST");
        let fake = Fake::answering(&[(200, &all), (200, &fixture("search_typo_songs")), (200, &fixture("search_typo_artists")), (200, &fixture("queue"))]);
        let found = ready(InnerTube::default().search_tracks(&fake, "Mahpra")).unwrap();
        assert!(found.songs.iter().any(|s| s.artists.iter().any(|a| a.id == "UCaUbhZHASlYW9TlrKt1rLYg")));
        assert!(!fake.asked().iter().any(|r| r.url.contains("/browse")));
    }

    /// An artist's own channel, named alike and with a video titled as one of the artist's releases,
    /// is left out of a search; a profile only named alike stays.
    #[test]
    fn a_search_leaves_out_an_artists_own_channel() {
        const CHANNEL: &str = "UCaUbhZHASlYW9TlrKt1rLYg";
        let searched = |title: &str| {
            let (artist, channel) = maphra(title);
            let fake = Fake::answering(&[(200, &fixture("search_typo_all")), (200, &fixture("search_typo_songs")), (200, "{}"), (200, &fixture("search_typo_artists")), (200, &artist), (200, &channel), (200, &fixture("queue"))]);
            ready(InnerTube::default().search(&fake, "Mahpra")).unwrap().artists.iter().any(|a| a.id == CHANNEL)
        };
        assert!(!searched(MAPHRA_VIDEO), "her channel");
        let (artist, channel) = maphra(MAPHRA_VIDEO);
        let fake = Fake::answering(&[(200, &fixture("search_typo_all")), (200, &fixture("search_typo_songs")), (200, "{}"), (200, &fixture("search_typo_artists")), (200, &artist), (200, &channel), (200, &fixture("queue"))]);
        let found = ready(InnerTube::default().search(&fake, "Mahpra")).unwrap();
        assert!(found.songs.iter().flat_map(|s| &s.artists).all(|a| a.id != CHANNEL), "its videos are hers");
        assert!(found.songs.iter().any(|s| s.artists.iter().any(|a| a.id == "UCDRpiXyw9PHsm_YS0wOqRcQ")));
        let tracks = Fake::answering(&[(200, &fixture("search_typo_all")), (200, &fixture("search_typo_songs")), (200, &fixture("search_typo_artists")), (200, &artist), (200, &channel), (200, &fixture("queue"))]);
        let quick = ready(InnerTube::default().search_tracks(&tracks, "Mahpra")).unwrap();
        assert_eq!((quick.songs, quick.playlists), (found.songs, found.playlists));
        assert!(searched("Something else"), "a channel only named alike");
    }

    #[test]
    fn direct_artist_starts_the_combined_release_list_immediately() {
        let held = Holding::after(Vec::new());
        assert_eq!(held.asked(InnerTube::default().artist_with_channel(&held, "UCRr1xG_2WIDs18a6cIiCxeA")), 2);
        let held = Holding::after(Vec::new());
        assert_eq!(held.asked(InnerTube::default().artist_summary(&held, "UCRr1xG_2WIDs18a6cIiCxeA")), 2);
        let held = Holding::after(Vec::new());
        assert_eq!(held.asked(InnerTube::default().artist(&held, "UCRr1xG_2WIDs18a6cIiCxeA")), 2);
    }

    #[test]
    fn an_official_channel_needs_no_namesake_search() {
        let id = "UCRr1xG_2WIDs18a6cIiCxeA";
        let mut artist: Value = serde_json::from_str(&fixture("artist")).unwrap();
        artist["header"]["musicImmersiveHeaderRenderer"]["subscriptionButton"] = json!({"subscribeButtonRenderer":{"channelId":"UC_kRDKYrUlrbtrSiyu5Tflg"}});
        artist["microformat"] = json!({"microformatDataRenderer":{"urlCanonical":"https://music.youtube.com/@daftpunk"}});
        let shelves = artist.pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents").unwrap().as_array().unwrap();
        let mut rows: Vec<_> = shelves.iter().filter_map(|s| s.pointer("/musicCarouselShelfRenderer/contents")?.as_array())
            .flatten().filter(|c| c.pointer("/musicTwoRowItemRenderer/navigationEndpoint/browseEndpoint/browseId").and_then(Value::as_str).is_some_and(|id| id.starts_with("MPRE"))).cloned().collect();
        let mut extra = rows[0].clone();
        extra["musicTwoRowItemRenderer"]["navigationEndpoint"]["browseEndpoint"]["browseId"] = "MPREextra".into();
        rows.push(extra);
        let grid = json!({"contents":{"singleColumnBrowseResultsRenderer":{"tabs":[{"tabRenderer":{"content":{"sectionListRenderer":{"contents":[{"gridRenderer":{"items":rows}}]}}}}]}}});
        let fake = Fake::answering(&[(200, &artist.to_string()), (200, &grid.to_string()), (200, &artist_with_all_songs().1)]);
        let api = InnerTube::default();
        ready(api.artist_summary(&fake, id)).unwrap();
        let checked = ready(api.lookup_artist(&fake, id)).unwrap();
        assert!(!checked.page.albums.iter().any(|a| a.id == "MPREextra"), "a preview must leave search the same evidence for namesakes");
        let (page, channel) = ready(api.artist_with_channel(&fake, id)).unwrap();
        assert!(channel.is_none());
        assert!(page.albums.iter().any(|a| a.id == "MPREextra"));
        let requests = fake.asked();
        assert_eq!(body(&requests[1])["browseId"], format!("MPAD{id}"));
        assert!(body(&requests[1])["params"].is_null());
        assert!(requests.iter().all(|r| !r.url.contains("/search")));
        assert_eq!(requests.len(), 3);
    }

    #[test]
    fn opening_an_artist_checks_its_channel_alongside_the_releases() {
        let held = Holding::after(vec![ok("artist")]);
        let api = InnerTube::default();
        let open = api.artist_with_channel(&held, "artist");
        assert_eq!(held.asked(open), 1 + 2 + 1 + 2);
    }

    #[test]
    fn exact_artist_search_already_checked_for_namesake_channels() {
        let api = InnerTube::default();
        let fake = Fake::with(vec![ok("search_all"), ok("search_songs"), ok("search_albums"), ok("search_artists"), ok("queue")]);
        let found = ready(api.search(&fake, "daft punk")).unwrap();
        let artist = &found.artists[0];
        let mut page = parse::artist(&serde_json::from_str(&fixture("artist")).unwrap(), &artist.id);
        page.artist = artist.clone();
        // Another client can finish a different search before this page opens.
        let other = Fake::with(vec![ok("search_all"), ok("search_songs"), ok("search_albums"), ok("search_artists"), ok("queue")]);
        ready(api.search(&other, "The Weeknd")).unwrap();
        let later = Fake::with(vec![]);
        assert!(ready(api.channel_of(&later, &page)).unwrap().is_none());
        assert!(later.asked().is_empty());
        api.set_channel(Some("different".into()));
        assert!(ready(api.channel_of(&later, &page)).is_err());
    }

    /// An artist's release lists and its top songs' lengths are asked side by side.
    #[test]
    fn an_artists_releases_and_lengths_go_out_together() {
        let held = Holding::after(vec![ok("artist"), status(503, &[])]);
        assert_eq!(held.asked(InnerTube::default().artist(&held, "UCRr1xG_2WIDs18a6cIiCxeA")), 1 + 1 + 2 + 1,
            "after the combined list fails, the album and single shelves and the queue go out together");
    }

    #[test]
    fn repeating_tokens_do_not_repeat_requests_or_corrupt_library_snapshots() {
        let next = json!([{}, {"nextContinuationData":{"continuation":"FIXTURE_CONTINUATION"}}]);
        let mut more: Value = serde_json::from_str(&fixture("home_more")).unwrap();
        more["continuationContents"]["sectionListContinuation"]["continuations"] = next.clone();
        let http = Fake::answering(&[(200, &fixture("home")), (200, &more.to_string())]);
        assert_eq!(ready(InnerTube::default().home(&http)).unwrap().len(), 4);
        assert_eq!(http.asked().iter().filter(|r| r.url.contains("/browse")).count(), 2);

        let page = json!({"continuationContents":{"musicShelfContinuation":{"contents":[], "continuations":next}}}).to_string();
        let http = Fake::answering(&[(200, &page), (200, &page)]);
        assert!(matches!(ready(signed_in().library_albums(&http)), Err(Error::Parse(_))));
        assert_eq!(http.asked().len(), 2);
        let history = json!({"continuationContents":{"sectionListContinuation":{"contents":[], "continuations":next}}}).to_string();
        let http = Fake::answering(&[(200, &history), (200, &history)]);
        assert!(matches!(ready(signed_in().history(&http)), Err(Error::Parse(_))));
        assert_eq!(http.asked().len(), 2);
    }

    #[test]
    fn repeated_songs_share_metadata_without_losing_queue_positions() {
        let ids = ["hHZ4ej144rc", "5F28ye50-Kc", "hHZ4ej144rc"];
        let http = Fake::with(vec![ok("queue"), ok("queue")]);
        let yt = InnerTube::default();
        let songs = ready(yt.songs(&http, &ids)).unwrap();
        assert_eq!(songs.iter().map(|s| s.video_id.as_str()).collect::<Vec<_>>(), ids);
        ready(yt.details(&http, ids.iter().map(|s| s.to_string()).collect()));
        for r in http.asked() {
            assert_eq!(body(&r)["videoIds"], json!(&ids[..2]));
        }
    }

    /// The home feed is its first page and each its continuation names after it, to its end, shelf by
    /// shelf.
    #[test]
    fn home_is_its_pages_to_the_end() {
        let mut middle: Value = serde_json::from_str(&fixture("home_more")).unwrap();
        middle["continuationContents"]["sectionListContinuation"]["continuations"] = json!([{ "nextContinuationData": { "continuation": "THIRD" } }]);
        let middle = Response { status: 200, body: middle.to_string().into_bytes(), set_cookies: Vec::new() };
        for country in [None, Some("JP")] {
            let fake = Fake::with(vec![ok("home"), middle.clone(), ok("home_more")]);
            let shelves = ready(InnerTube::default().home_in(&fake, country)).unwrap();
            let titles: Vec<&str> = shelves.iter().map(|s| s.title.as_str()).collect();
            assert_eq!(titles, ["Quick picks", "All hits", "Party music", "New releases", "Party music", "New releases"]);
            let asked = fake.asked();
            assert_eq!(body(&asked[0])["browseId"], "FEmusic_home");
            assert_eq!((body(&asked[1])["continuation"].as_str(), body(&asked[2])["continuation"].as_str()), (Some("FIXTURE_CONTINUATION"), Some("THIRD")));
            assert!(asked[3..].iter().all(|r| !r.url.contains("/browse")), "the last page names no more");
            for r in &asked {
                let request = body(r);
                let client = &request["context"]["client"];
                assert_eq!(client["hl"], "en");
                assert_eq!(client.get("gl"), country.filter(|_| r.url.contains("/browse")).map(Value::from).as_ref());
            }
        }
    }

    /// Home's song rows show no length: one queue request gives every one of them its own.
    #[test]
    fn home_songs_get_their_lengths() {
        let fake = Fake::with(vec![ok("home"), ok("home_more"), ok("queue")]);
        let shelves = ready(InnerTube::default().home(&fake)).unwrap();
        let lengths: Vec<(&str, u32)> = shelves[0].items.iter().map(|i| match i {
            Item::Song(s) => (s.video_id.as_str(), s.duration),
            _ => panic!("{i:?}"),
        }).collect();
        assert_eq!(lengths, [("hHZ4ej144rc", 238), ("5F28ye50-Kc", 213), ("o_eLrGr6Sqs", 229)]);
        let asked = fake.asked();
        assert_eq!((asked.len(), body(&asked[2])["videoIds"].clone()), (3, json!(["hHZ4ej144rc", "5F28ye50-Kc", "o_eLrGr6Sqs"])));
        assert!(asked[2].url.contains("/youtubei/v1/music/get_queue?"), "{}", asked[2].url);
    }

    /// A playlist is its first hundred songs and the rows each continuation names after them, to its end.
    #[test]
    fn a_playlist_is_its_pages_to_the_end() {
        let mut first: Value = serde_json::from_str(&fixture("playlist")).unwrap();
        let more = |token: &str| json!({ "continuationItemRenderer": { "continuationEndpoint": { "continuationCommand": { "token": token } } } });
        first["contents"]["twoColumnBrowseResultsRenderer"]["secondaryContents"]["sectionListRenderer"]["contents"][0]["musicPlaylistShelfRenderer"]["contents"].as_array_mut().unwrap().push(more("SECOND"));
        let mut middle: Value = serde_json::from_str(&fixture("playlist_more")).unwrap();
        middle["onResponseReceivedActions"][0]["appendContinuationItemsAction"]["continuationItems"].as_array_mut().unwrap().push(more("THIRD"));
        let answer = |v: Value| Response { status: 200, body: v.to_string().into_bytes(), set_cookies: Vec::new() };
        let fake = Fake::with(vec![answer(first), answer(middle), ok("playlist_more")]);
        let page = ready(InnerTube::default().playlist(&fake, "VLx")).unwrap();
        let ids: Vec<&str> = page.songs.iter().map(|s| s.video_id.as_str()).collect();
        assert_eq!(ids[3..], ["VWJdjE7VKh4", "nSn-r3FM0NY", "VWJdjE7VKh4", "nSn-r3FM0NY"]);
        assert_eq!(page.songs[3].title, "Tarara (Remix) (feat. Farruko, Ozuna, Arcangel & Zion)");
        let asked = fake.asked();
        assert_eq!((body(&asked[1])["continuation"].as_str(), body(&asked[2])["continuation"].as_str()), (Some("SECOND"), Some("THIRD")));
        assert!(asked[3..].iter().all(|r| !r.url.contains("/browse")), "the last page names no more");
    }

    #[test]
    fn a_missing_continuation_is_not_a_shorter_playlist() {
        let mut first: Value = serde_json::from_str(&fixture("playlist")).unwrap();
        let rows = first.pointer_mut("/contents/twoColumnBrowseResultsRenderer/secondaryContents/sectionListRenderer/contents/0/musicPlaylistShelfRenderer/contents").unwrap();
        rows.as_array_mut().unwrap().push(json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"SECOND"}}}}));
        let fake = Fake::answering(&[(200, &first.to_string()), (200, "{}")]);
        assert!(matches!(ready(InnerTube::default().playlist(&fake, "VLx")), Err(Error::Parse(_))));
    }

    // `name`'s songs at `list`, and a next page after them.
    fn continued(name: &str, list: &str, token: &str) -> Response {
        let mut v: Value = serde_json::from_str(&fixture(name)).unwrap();
        let more = json!({ "continuationItemRenderer": { "continuationEndpoint": { "continuationCommand": { "token": token } } } });
        v.pointer_mut(list).unwrap().as_array_mut().unwrap().push(more);
        Response { status: 200, body: v.to_string().into_bytes(), set_cookies: Vec::new() }
    }

    #[test]
    fn favorites_can_show_a_prefix_but_sync_needs_the_entire_playlist() {
        let first = continued("playlist", "/contents/twoColumnBrowseResultsRenderer/secondaryContents/sectionListRenderer/contents/0/musicPlaylistShelfRenderer/contents", "0");
        let pages = std::iter::once(first).chain((1..PLAYLIST_PAGES).map(|i| {
            continued("playlist_more", "/onResponseReceivedActions/0/appendContinuationItemsAction/continuationItems", &i.to_string())
        })).collect::<Vec<_>>();
        let liked = ready(signed_in().liked_songs(&Fake::with(pages.clone()))).unwrap();
        assert_eq!(liked.len(), 3 + 2 * (PLAYLIST_PAGES - 1));
        assert!(matches!(ready(signed_in().playlist(&Fake::with(pages), "VLLM")), Err(Error::Parse(_))));
    }

    /// A long playlist hands over what came before each next page is asked; one of a single page comes
    /// whole.
    #[test]
    fn a_long_playlist_comes_page_by_page() {
        let first = continued("playlist", "/contents/twoColumnBrowseResultsRenderer/secondaryContents/sectionListRenderer/contents/0/musicPlaylistShelfRenderer/contents", "SECOND");
        let second = continued("playlist_more", "/onResponseReceivedActions/0/appendContinuationItemsAction/continuationItems", "THIRD");
        let fake = Fake::with(vec![first, second, ok("playlist_more")]);
        let mut shown = Vec::new();
        let whole = ready(InnerTube::default().playlist_in_parts(&fake, "VLx", |p| shown.push((p.songs.len(), fake.asked().len())))).unwrap();
        let [(one, asked_one), (two, asked_two)] = shown[..] else { panic!("{shown:?}") };
        assert_eq!((asked_one, asked_two), (1, 2), "each before the next page was asked");
        assert!(0 < one && one < two && two < whole.songs.len(), "{one}, {two} of {}", whole.songs.len());
        let fake = Fake::with(vec![ok("playlist")]);
        let mut called = false;
        ready(InnerTube::default().playlist_in_parts(&fake, "VLx", |_| called = true)).unwrap();
        assert!(!called, "one page comes whole");
    }

    /// A playlist whose rows all show their lengths costs no more requests; without a queue answer the
    /// lengths stay unknown and the page still comes.
    #[test]
    fn lengths_are_asked_only_when_missing() {
        let fake = Fake::with(vec![ok("playlist")]);
        assert!(ready(InnerTube::default().playlist(&fake, "VLx")).unwrap().songs.iter().all(|s| s.duration > 0));
        assert_eq!(fake.asked().len(), 1);
        let fake = Fake::with(vec![ok("home"), ok("home_more"), status(500, &[])]);
        let shelves = ready(InnerTube::default().home(&fake)).unwrap();
        assert!(shelves[0].items.iter().all(|i| matches!(i, Item::Song(s) if s.duration == 0)));
    }

    /// Signed in, music.youtube.com requests carry the session; streams never do.
    #[test]
    fn signed_in_requests_carry_the_session_and_streams_do_not() {
        let yt = signed_in();
        let fake = Fake::with(vec![ok("library_albums"), ok("player")]);
        assert_eq!(ready(yt.library_albums(&fake)).unwrap().len(), 2);
        ready(yt.player(&fake, "v")).unwrap();
        let asked = fake.asked();
        let r = &asked[0];
        assert_eq!(r.header("Cookie"), Some(SESSION));
        assert!(r.header("Authorization").is_some_and(|a| a.starts_with("SAPISIDHASH ") && a.contains(" SAPISID3PHASH ")));
        assert_eq!((r.header("X-Origin"), r.header("X-Goog-AuthUser"), r.header("User-Agent")), (Some("https://music.youtube.com"), Some("0"), Some(BROWSER_UA)));
        let p = &asked[1];
        assert!(p.header("Cookie").is_none() && p.header("Authorization").is_none());
    }

    /// The channel switcher lists the account's channels from youtube.com, signed for it; only one
    /// that is not the account's own has a page id, and each names the account.
    #[test]
    fn the_accounts_channels_are_listed() {
        let yt = signed_in();
        let fake = Fake::with(vec![ok("accounts_list")]);
        let found = ready(yt.channels(&fake)).unwrap();
        let shown: Vec<_> = found.iter().map(|c| (c.name.as_str(), c.handle.as_deref(), c.selected, c.page_id.as_deref())).collect();
        assert_eq!(shown, [("Ada", Some("@ada"), true, None), ("Ada's covers", Some("@adacovers"), false, Some("100000000000000000001"))]);
        assert_eq!(found[1].thumbnail.as_deref(), Some("https://yt3.ggpht.com/covers"));
        let accounts: Vec<_> = found.iter().map(|c| c.account_id.as_deref()).collect();
        assert_eq!(accounts, [Some("100000000000000000002"), Some("100000000000000000002")]);
        let r = &fake.asked()[0];
        assert!(r.url.starts_with("https://www.youtube.com/youtubei/v1/account/accounts_list"), "{}", r.url);
        assert_eq!((r.header("X-Origin"), body(r)["context"]["client"]["clientName"].as_str()), (Some("https://www.youtube.com"), Some("WEB")));
    }

    /// Served as another channel, music.youtube.com's requests name it; the channel list and the streams
    /// never do, and its own channel again names none.
    #[test]
    fn a_channel_chosen_is_named_in_music_requests() {
        let yt = signed_in();
        yt.set_channel(Some("100000000000000000001".into()));
        let fake = Fake::with(vec![ok("library_playlists"), ok("youtube_library_playlists"), ok("accounts_list"), ok("player")]);
        ready(yt.library_playlists(&fake)).unwrap();
        ready(yt.channels(&fake)).unwrap();
        ready(yt.player(&fake, "v")).unwrap();
        let named: Vec<Option<String>> = fake.asked().iter().map(|r| body(r)["context"]["user"]["onBehalfOfUser"].as_str().map(str::to_string)).collect();
        assert_eq!(named, [Some("100000000000000000001".to_string()), None, None, None], "youtube.com's library is the account's own");
        yt.set_channel(None);
        let fake = Fake::with(vec![ok("library_playlists")]);
        ready(yt.library_playlists(&fake)).unwrap();
        assert!(body(&fake.asked()[0])["context"].get("user").is_none());
    }

    /// A library list longer than a page is read to its end, a continuation at a time, in both shapes
    /// YouTube answers one in.
    #[test]
    fn a_long_library_is_read_page_after_page() {
        fn grid(v: &mut Value) -> Option<&mut Value> {
            if v.get("gridRenderer").is_some() {
                return v.get_mut("gridRenderer");
            }
            match v {
                Value::Object(o) => o.values_mut().find_map(grid),
                Value::Array(a) => a.iter_mut().find_map(grid),
                _ => None,
            }
        }
        let mut first: Value = serde_json::from_str(&fixture("library_playlists")).unwrap();
        let g = grid(&mut first).unwrap();
        let card = g["items"].as_array().unwrap().last().unwrap().clone();
        g["continuations"] = json!([{ "nextContinuationData": { "continuation": "T1" } }]);
        let second = json!({ "continuationContents": { "gridContinuation": { "items": [card.clone()], "continuations": [{ "nextContinuationData": { "continuation": "T2" } }] } } });
        let third = json!({ "onResponseReceivedActions": [{ "appendContinuationItemsAction": { "continuationItems": [card] } }] });

        let on_first = ready(signed_in().library_playlists(&Fake::with(vec![ok("library_playlists")]))).unwrap().len();
        let fake = Fake::answering(&[(200, &first.to_string()), (200, &second.to_string()), (200, &third.to_string())]);
        let all = ready(signed_in().library_playlists(&fake)).unwrap();
        assert_eq!(all.len(), on_first + 2);
        let tokens: Vec<Value> = fake.asked().iter().filter(|r| r.url.contains("music.youtube.com")).map(|r| body(r)["continuation"].clone()).collect();
        assert_eq!(tokens, [Value::Null, json!("T1"), json!("T2")]);
    }

    /// A searched playlist names who made it, as its row does; so does its page, in either layout.
    #[test]
    fn a_playlist_names_who_made_it() {
        let found = ready(InnerTube::default().search(&Fake::answering(&[(200, &fixture("search_all")), (200, "{}"), (200, "{}"), (200, "{}"), (200, "{}")]), "x")).unwrap();
        assert_eq!(found.playlists[0].author.as_deref(), Some("TimeStats"));
        let header = json!({ "contents": { "twoColumnBrowseResultsRenderer": { "tabs": [{ "tabRenderer": { "content": { "sectionListRenderer": { "contents": [{ "musicResponsiveHeaderRenderer": {
            "title": { "runs": [{ "text": "Maphra All Songs" }] },
            "secondSubtitle": { "runs": [{ "text": "352 views" }, { "text": " • " }, { "text": "13 tracks" }] },
            "facepile": { "avatarStackViewModel": { "text": { "content": "ahytw7" } } }
        } }] } } } }] } } });
        let p = ready(InnerTube::default().playlist_header(&Fake::answering(&[(200, &header.to_string())]), "VLx")).unwrap();
        assert_eq!((p.author.as_deref(), p.song_count), (Some("ahytw7"), Some(13)));
    }

    /// youtube.com's library adds the playlists YouTube Music's leaves out: those saved from other
    /// channels and the account's own, but not "Liked videos" and "Watch later", which YouTube Music
    /// cannot open. Unanswered, YouTube Music's list stands alone.
    #[test]
    fn youtube_s_library_adds_the_playlists_saved_there() {
        let fake = Fake::with(vec![ok("library_playlists"), ok("youtube_library_playlists")]);
        let lists = ready(signed_in().library_playlists(&fake)).unwrap();
        let added: Vec<(&str, &str, Option<&str>, Option<u32>)> = lists[2..].iter().map(|p| (p.id.as_str(), p.title.as_str(), p.author.as_deref(), p.song_count)).collect();
        assert_eq!(added, [
            ("VLPLmyownmix01", "My mix", None, Some(201)),
            ("VLPL4qIyW8RUjK0JtUGqL6DwaoVhxI7H_b4g", "Lalka - streszczenie szczegółowe", Some("lekturek.pl"), Some(26)),
            ("VLPLOYHgt8dIdozLkGbbrfasEisIsgVm7OYc", "Wyprawa do wnętrza ego", Some("Pasja informatyki"), Some(7)),
        ]);
        assert!(lists[2..].iter().all(|p| p.thumbnail.as_deref().is_some_and(|t| t.starts_with("https://"))));
        assert_eq!(fake.asked()[1].url, "https://www.youtube.com/youtubei/v1/browse?prettyPrint=false");
        assert_eq!(body(&fake.asked()[1])["browseId"], "FEplaylist_aggregation");

        let alone = ready(signed_in().library_playlists(&Fake::with(vec![ok("library_playlists")]))).unwrap();
        assert_eq!(alone.len(), 2);
    }

    #[test]
    fn history_preserves_repeats_between_shelves_and_pages() {
        let row = json!({"musicResponsiveListItemRenderer":{
            "playlistItemData":{"videoId":"track"},
            "flexColumns":[{"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":"Song"}]}}}],
            "fixedColumns":[{"musicResponsiveListItemFixedColumnRenderer":{"text":{"runs":[{"text":"3:15"}]}}}]
        }});
        let group = |title| json!({"musicShelfRenderer":{"title":{"runs":[{"text":title}]},"contents":[row]}});
        let first = json!({"contents":{"singleColumnBrowseResultsRenderer":{"tabs":[{"tabRenderer":{"content":{"sectionListRenderer":{
            "contents":[group("Today"),group("Yesterday")],"continuations":[{"nextContinuationData":{"continuation":"older"}}]
        }}}}]}}});
        let more = json!({"continuationContents":{"sectionListContinuation":{"contents":[group("Last week")]}}});
        let http = Fake::answering(&[(200, &first.to_string()), (200, &more.to_string())]);
        let yt = signed_in();
        let plays = ready(yt.history(&http)).unwrap();
        assert_eq!(plays.len(), 3);
        assert!(plays.iter().all(|s| s.video_id == "track" && s.duration == 195));
        assert_eq!(http.asked().len(), 2);
        assert_eq!(body(&http.asked()[0])["browseId"], "FEmusic_history");
        assert_eq!(body(&http.asked()[1])["continuation"], "older");
        assert!(matches!(ready(yt.history(&Fake::answering(&[(200, "{}")]))), Err(Error::Parse(_))));
    }

    /// The library, likes and the account's name need an account: nothing is asked without one.
    #[test]
    fn personal_calls_need_an_account() {
        let fake = Fake::default();
        let yt = InnerTube::default();
        assert_eq!(ready(yt.library_playlists(&fake)), Err(Error::SignedOut));
        assert_eq!(ready(yt.history(&fake)), Err(Error::SignedOut));
        assert_eq!(ready(yt.liked_songs(&fake)), Err(Error::SignedOut));
        assert_eq!(ready(yt.like(&fake, "v", true)), Err(Error::SignedOut));
        assert_eq!(ready(yt.account_name(&fake)), Err(Error::SignedOut));
        assert_eq!(ready(yt.channels(&fake)), Err(Error::SignedOut));
        assert!(fake.asked().is_empty());
    }

    /// A rotation keeps the cookies it is given, for the caller to take once; music.youtube.com's own
    /// Set-Cookie values are kept too.
    #[test]
    fn rotated_cookies_are_kept_and_taken_once() {
        let yt = signed_in();
        let fake = Fake::with(vec![status(200, &["__Secure-1PSIDTS=ts2; Domain=.youtube.com; Secure"]), Response { set_cookies: vec!["SIDCC=cc; Domain=.youtube.com".into()], ..ok("account_menu") }]);
        assert_eq!(ready(yt.rotate(&fake)), Ok(Rotated::Fresh));
        let r = &fake.asked()[0];
        assert_eq!((r.url.as_str(), r.body.as_deref(), r.header("Origin")), (ROTATE_URL, Some(ROTATE_BODY), Some("https://accounts.youtube.com")));
        assert_eq!(r.header("Content-Type"), Some("application/json"), "YouTube answers 500 to a rotation without it");
        assert_eq!(r.header("Cookie"), Some(SESSION));
        assert_eq!(yt.take_changed().unwrap().get("__Secure-1PSIDTS"), Some("ts2"));
        assert_eq!(yt.take_changed(), None, "taken once");
        assert_eq!(ready(yt.account_name(&fake)).unwrap(), "Ann Example");
        assert_eq!(yt.take_changed().unwrap().get("SIDCC"), Some("cc"));
        assert_eq!(fake.asked()[1].header("Cookie"), Some("SAPISID=sapi; __Secure-3PAPISID=sapi3; __Secure-1PSIDTS=ts2; SID=sid"));
    }

    /// Asked too soon, a rotation changes nothing; a failure that is not a refusal keeps the session; a
    /// refusal ends it.
    #[test]
    fn only_a_refused_rotation_ends_the_session() {
        let yt = signed_in();
        let fake = Fake::with(vec![status(429, &[]), status(503, &[])]);
        assert_eq!(ready(yt.rotate(&fake)), Ok(Rotated::TooSoon));
        assert_eq!(ready(yt.rotate(&fake)), Err(Error::Status(503)));
        assert_eq!(ready(yt.rotate(&fake)), Err(Error::Transport(())), "no answer");
        assert!(yt.cookies().is_some(), "the session stands");
        let fake = Fake::with(vec![status(401, &[])]);
        assert_eq!(ready(yt.rotate(&fake)), Err(Error::SignedOut));
        assert_eq!(yt.cookies(), None);
    }

    /// A signed-in answer given as to a visitor is asked again after a rotation; given so again, the
    /// session has ended, its rotated cookies kept. Without a rotation it is only refused, and a network
    /// failure is only that.
    #[test]
    fn a_refused_answer_rotates_and_asks_once_more() {
        let yt = signed_in();
        let fake = Fake::with(vec![ok("signed_out"), status(200, &["__Secure-1PSIDTS=ts2"]), ok("library_albums")]);
        assert_eq!(ready(yt.library_albums(&fake)).unwrap().len(), 2);
        assert_eq!(fake.asked().iter().map(|r| r.url.as_str()).collect::<Vec<_>>()[1], ROTATE_URL);
        assert!(fake.asked()[2].header("Cookie").unwrap().contains("ts2"), "asked again with the fresh cookies");

        let fake = Fake::with(vec![status(401, &[]), status(200, &["__Secure-1PSIDTS=ts3"]), ok("signed_out")]);
        assert_eq!(ready(yt.library_albums(&fake)), Err(Error::SignedOut));
        assert_eq!(yt.cookies().unwrap().get("__Secure-1PSIDTS"), Some("ts3"));

        for rotation in [status(429, &[]), status(503, &[])] {
            let yt = signed_in();
            let fake = Fake::with(vec![ok("signed_out"), rotation]);
            assert_eq!(ready(yt.library_albums(&fake)), Err(Error::Refused));
            assert_eq!(fake.asked().len(), 2, "not asked again unrotated");
            assert!(yt.cookies().is_some());
        }

        let yt = signed_in();
        let fake = Fake::default();
        assert_eq!(ready(yt.library_albums(&fake)), Err(Error::Transport(())));
        assert!(yt.cookies().is_some());
    }

    #[test]
    fn likes_name_the_video() {
        let yt = signed_in();
        let fake = Fake::answering(&[(200, "{}"), (200, "{}")]);
        ready(yt.like(&fake, "v1", true)).unwrap();
        ready(yt.like(&fake, "v1", false)).unwrap();
        let asked = fake.asked();
        assert!(asked[0].url.contains("/like/like?") && asked[1].url.contains("/like/removelike?"));
        assert_eq!(body(&asked[0])["target"]["videoId"], "v1");
    }

    #[test]
    fn favorites_use_the_subscription_channel_and_album_playlist() {
        let yt = signed_in();
        let fake = Fake::answering(&[(200, &fixture("artist_channel")), (200, "{}"), (200, &fixture("album_videos")), (200, "{}")]);
        ready(yt.subscribe(&fake, "UCtopic", true)).unwrap();
        ready(yt.save_album(&fake, "MPREb_x", false)).unwrap();
        let asked = fake.asked();
        assert_eq!(body(&asked[0])["browseId"], "UCtopic");
        assert_eq!(body(&asked[1])["channelIds"], json!(["UCRv7T0DoP6Ndf469wcGiQNg"]));
        assert_eq!(body(&asked[2])["browseId"], "MPREb_x");
        assert_eq!(body(&asked[3])["target"], json!({"playlistId":"OLAK5uy_nhFIdRwVkLNZsTznJAAKp7f7hEM-alxlo"}));
        assert!(asked.iter().all(|r| r.header("Cookie").is_some()));
    }

    /// A playlist is saved by its playlist id, its page's `VL` taken off.
    #[test]
    fn a_playlist_is_saved_by_its_playlist_id() {
        let yt = signed_in();
        let fake = Fake::answering(&[(200, "{}"), (200, "{}")]);
        ready(yt.save_playlist(&fake, "VLPLabc", true)).unwrap();
        ready(yt.save_playlist(&fake, "PLabc", false)).unwrap();
        let asked = fake.asked();
        assert!(asked[0].url.contains("like/like"));
        assert!(asked[0].url.contains("www.youtube.com"), "youtube.com's Save lists it in the library: {}", asked[0].url);
        assert_eq!(body(&asked[0])["target"], json!({"playlistId":"PLabc"}));
        assert!(asked[1].url.contains("like/removelike"));
        assert_eq!(body(&asked[1])["target"], json!({"playlistId":"PLabc"}));
        assert!(matches!(ready(InnerTube::default().save_playlist(&fake, "VLPLabc", true)), Err(Error::SignedOut)));
    }

    #[test]
    fn favorite_writes_require_an_account_and_a_target() {
        let fake = Fake::answering(&[(200, "{}"), (200, &fixture("artist_channel")), (200, r#"{"status":"STATUS_FAILED"}"#)]);
        let yt = InnerTube::default();
        assert!(matches!(ready(yt.subscribe(&fake, "UCtopic", true)), Err(Error::SignedOut)));
        assert!(matches!(ready(yt.save_album(&fake, "MPREb_x", true)), Err(Error::SignedOut)));
        assert!(fake.asked().is_empty());
        let yt = signed_in();
        assert!(matches!(ready(yt.subscribe(&fake, "UCtopic", true)), Err(Error::Parse(_))));
        assert!(matches!(ready(yt.subscribe(&fake, "UCtopic", false)), Err(Error::Unchanged(_))));
        assert_eq!(fake.asked().len(), 3);
    }

    /// A playlist's changes name it without its `VL`: made private with its songs, added to (a song
    /// already in it too), a song taken out by its place, named, deleted. One YouTube leaves as it was
    /// fails; signed out, nothing is asked.
    #[test]
    fn playlists_are_made_and_changed() {
        let yt = signed_in();
        let done = r#"{"status":"STATUS_SUCCEEDED"}"#;
        let fake = Fake::answering(&[(200, r#"{"playlistId":"PL1"}"#), (200, done), (200, done), (200, done), (200, "{}"), (200, r#"{"status":"STATUS_FAILED"}"#)]);
        assert_eq!(ready(yt.create_playlist(&fake, "Mine", &["v1".into()])).unwrap(), "VLPL1");
        ready(yt.add_to_playlist(&fake, "VLPL1", &["v2".into(), "v3".into()])).unwrap();
        let song = Song { video_id: "v2".into(), set_video_id: Some("place2".into()), ..Default::default() };
        ready(yt.remove_from_playlist(&fake, "VLPL1", &song)).unwrap();
        ready(yt.rename_playlist(&fake, "VLPL1", "Ours")).unwrap();
        ready(yt.delete_playlist(&fake, "VLPL1")).unwrap();
        assert_eq!(ready(yt.rename_playlist(&fake, "VLPL2", "Theirs")), Err(Error::Unchanged("STATUS_FAILED".into())));
        let asked = fake.asked();
        let paths: Vec<&str> = asked.iter().map(|r| r.url.split("/youtubei/v1/").nth(1).unwrap().split('?').next().unwrap()).collect();
        assert_eq!(paths, ["playlist/create", "browse/edit_playlist", "browse/edit_playlist", "browse/edit_playlist", "playlist/delete", "browse/edit_playlist"]);
        assert_eq!(body(&asked[0])["title"], "Mine");
        assert_eq!((&body(&asked[0])["privacyStatus"], &body(&asked[0])["videoIds"]), (&json!("PRIVATE"), &json!(["v1"])));
        assert_eq!(body(&asked[1])["playlistId"], "PL1");
        assert_eq!(body(&asked[1])["actions"], json!([
            { "action": "ACTION_ADD_VIDEO", "addedVideoId": "v2", "dedupeOption": "DEDUPE_OPTION_SKIP" },
            { "action": "ACTION_ADD_VIDEO", "addedVideoId": "v3", "dedupeOption": "DEDUPE_OPTION_SKIP" },
        ]));
        assert_eq!(body(&asked[2])["actions"], json!([{ "action": "ACTION_REMOVE_VIDEO", "setVideoId": "place2", "removedVideoId": "v2" }]));
        assert_eq!(body(&asked[3])["actions"], json!([{ "action": "ACTION_SET_PLAYLIST_NAME", "playlistName": "Ours" }]));
        assert_eq!(body(&asked[4])["playlistId"], "PL1");

        let fake = Fake::answering(&[]);
        assert_eq!(ready(InnerTube::default().create_playlist(&fake, "Mine", &[])), Err(Error::SignedOut));
        assert_eq!(ready(yt.remove_from_playlist(&fake, "VLPL1", &Song::default())), Err(Error::Parse("the song names no place in the playlist".into())));
        assert!(fake.asked().is_empty());
    }

    #[test]
    fn moves_use_playlist_occurrences_even_for_the_same_video() {
        let yt = signed_in();
        let done = r#"{"status":"STATUS_SUCCEEDED"}"#;
        let fake = Fake::answering(&[(200, done), (200, done), (200, "{}")]);
        let row = |place: &str| Song { video_id: "same".into(), set_video_id: Some(place.into()), ..Default::default() };
        ready(yt.move_in_playlist(&fake, "VLPL1", &row("b"), Some(&row("a")))).unwrap();
        ready(yt.move_in_playlist(&fake, "VLPL1", &row("a"), None)).unwrap();
        assert!(ready(yt.move_in_playlist(&fake, "VLPL1", &row("a"), Some(&Song::default()))).is_err());
        assert!(matches!(ready(yt.move_in_playlist(&fake, "VLPL1", &row("a"), None)), Err(Error::Unchanged(_))));
        let asked = fake.asked();
        assert_eq!(asked.len(), 3);
        assert_eq!(body(&asked[0])["playlistId"], "PL1");
        assert_eq!(body(&asked[0])["actions"], json!([{"action":"ACTION_MOVE_VIDEO_BEFORE","setVideoId":"b","movedSetVideoIdSuccessor":"a"}]));
        assert_eq!(body(&asked[1])["actions"], json!([{"action":"ACTION_MOVE_VIDEO_BEFORE","setVideoId":"a"}]));
    }

    /// A play goes into the account's history: the web player's stats address, asked with the cookies and
    /// a fresh nonce. Signed out, nothing is asked.
    #[test]
    fn plays_reach_the_history() {
        let player = r#"{"playbackTracking":{"videostatsPlaybackUrl":{"baseUrl":"https://s.youtube.com/api/stats/playback?docid=v1"}}}"#;
        let fake = Fake::answering(&[(200, player), (204, "")]);
        ready(signed_in().report_play(&fake, "v1")).unwrap();
        let asked = fake.asked();
        assert!(asked[0].url.contains("/player?") && body(&asked[0])["videoId"] == "v1");
        let stats = &asked[1];
        assert!(stats.url.starts_with("https://s.youtube.com/api/stats/playback?docid=v1&ver=2&c=WEB_REMIX&cpn="), "{}", stats.url);
        let cpn = stats.url.rsplit("cpn=").next().unwrap();
        assert!(cpn.len() == 16 && cpn.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'), "{cpn}");
        assert_eq!(stats.header("Cookie"), Some(SESSION));

        let fake = Fake::answering(&[]);
        assert_eq!(ready(InnerTube::default().report_play(&fake, "v1")), Err(Error::SignedOut));
        assert!(fake.asked().is_empty());
    }

    /// The library's playlists, without the "New playlist" button; its albums.
    #[test]
    fn library_pages() {
        let fake = Fake::with(vec![ok("library_playlists"), ok("youtube_library_playlists"), ok("library_albums"), ok("playlist")]);
        let yt = signed_in();
        let lists = ready(yt.library_playlists(&fake)).unwrap();
        assert_eq!(lists.iter().take(2).map(|p| (p.id.as_str(), p.title.as_str(), p.song_count)).collect::<Vec<_>>(), [("VLLM", "Liked music", None), ("VLOLAK5uy_lNVBcjNtiCwq-n95uoxJ-Gd4vsfMkyZNs", "Top songs", Some(150))]);
        let albums = ready(yt.library_albums(&fake)).unwrap();
        assert_eq!(albums.iter().map(|a| (a.title.as_str(), a.year, a.artists[0].id.as_str())).collect::<Vec<_>>(), [("Random Access Memories", 2013, "UCRr1xG_2WIDs18a6cIiCxeA"), ("Homework", 1997, "UCRr1xG_2WIDs18a6cIiCxeA")]);
        assert_eq!(ready(yt.liked_songs(&fake)).unwrap().len(), 3);
        assert_eq!(body(&fake.asked()[3])["browseId"], "VLLM");
    }

    /// The artists subscribed to and the songs in the library, both one list. Their answers are
    /// assembled from recorded items in the list page YouTube Music answers (ytmusicapi reads it so),
    /// not recorded signed in.
    #[test]
    fn library_lists() {
        let fake = Fake::with(vec![ok("library_artists"), ok("library_songs")]);
        let yt = signed_in();
        let artists = ready(yt.library_artists(&fake)).unwrap();
        assert_eq!(artists.iter().map(|a| (a.id.as_str(), a.name.as_str())).collect::<Vec<_>>(), [("UCRr1xG_2WIDs18a6cIiCxeA", "Daft Punk"), ("UClYV6hHlupm_S_ObS1W-DYw", "The Weeknd")]);
        let songs = ready(yt.library_songs(&fake)).unwrap();
        assert_eq!(songs.iter().map(|s| s.video_id.as_str()).collect::<Vec<_>>(), ["khnokW3Mw24", "Rgrt_8mXrK8", "wU26xVT_vBU"], "\"Shuffle all\" is no song");
        assert_eq!((songs[0].title.as_str(), songs[0].artist.as_str()), ("Instant Crush (feat. Julian Casablancas)", "Daft Punk & Julian Casablancas"));
        let asked: Vec<Value> = fake.asked().iter().map(|r| body(r)["browseId"].clone()).collect();
        assert_eq!(asked, ["FEmusic_library_corpus_artists", "FEmusic_liked_videos"]);
    }
}
