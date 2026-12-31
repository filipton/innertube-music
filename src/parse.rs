//! WEB_REMIX answers into plain records. Defensive: an item missing what it needs is dropped, not the page.

use serde_json::Value;

/// A link to an artist's channel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArtistLink {
    /// Channel id (`UC...`).
    pub id: String,
    pub name: String,
}

/// A link to an album.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlbumLink {
    /// Browse id (`MPREb_...`).
    pub id: String,
    pub name: String,
}

/// A song (a video that plays).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Song {
    pub video_id: String,
    pub title: String,
    /// The artists as YouTube writes them ("A & B"); empty when it does not say.
    pub artist: String,
    /// The artists it links to, in order.
    pub artists: Vec<ArtistLink>,
    pub album: Option<AlbumLink>,
    /// Seconds; 0 when not shown.
    pub duration: u32,
    /// Position on its album, from 1; 0 outside an album page.
    pub track: u32,
    /// 0 when not known.
    pub year: u32,
    /// Thumbnail base URL ([`thumbnail_url`] sizes it).
    pub thumbnail: Option<String>,
    /// A live stream (YouTube's live badge): no length, and it never ends.
    pub live: bool,
    /// A music video or an upload, not one of YouTube Music's songs (its `musicVideoType` says so).
    pub video: bool,
    /// The account liked it: a signed-in answer's like button on the song says so.
    pub liked: bool,
    /// Marked explicit (YouTube Music's "E" badge).
    pub explicit: bool,
    /// Its place in the playlist it was read from, which removing it from there names; None outside a
    /// playlist.
    pub set_video_id: Option<String>,
}

/// Whether `item` plays a music video or an upload rather than a song: the first `musicVideoType` in it
/// is another than `MUSIC_VIDEO_TYPE_ATV`.
fn plays_video(item: &Value) -> bool {
    fn kind(v: &Value) -> Option<&str> {
        match v {
            Value::Object(m) => m.get("musicVideoType").and_then(Value::as_str).or_else(|| m.values().find_map(kind)),
            Value::Array(a) => a.iter().find_map(kind),
            _ => None,
        }
    }
    kind(item).is_some_and(|k| k != "MUSIC_VIDEO_TYPE_ATV")
}

/// Whether `item`'s first like button (`likeStatus`, in a signed-in answer) is pressed.
fn liked(item: &Value) -> bool {
    fn status(v: &Value) -> Option<&str> {
        match v {
            Value::Object(m) => m.get("likeStatus").and_then(Value::as_str).or_else(|| m.values().find_map(status)),
            Value::Array(a) => a.iter().find_map(status),
            _ => None,
        }
    }
    status(item) == Some("LIKE")
}

/// An album, single or EP.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Album {
    /// Browse id (`MPREb_...`).
    pub id: String,
    pub title: String,
    /// The artists as YouTube writes them.
    pub artist: String,
    /// The artists it links to, in order.
    pub artists: Vec<ArtistLink>,
    /// 0 when not shown.
    pub year: u32,
    /// "Album", "Single", "EP", ... as shown; None when not shown.
    pub release_type: Option<String>,
    pub thumbnail: Option<String>,
}

/// An artist's channel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Artist {
    /// Channel id (`UC...`).
    pub id: String,
    pub name: String,
    pub thumbnail: Option<String>,
}

/// A playlist.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Playlist {
    /// Browse id (`VL...`).
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    /// Who made it, as shown.
    pub author: Option<String>,
    /// Songs in it as its header counts them; None when it does not say.
    pub song_count: Option<u32>,
    pub thumbnail: Option<String>,
    /// One of the account's own, which it can change: its page says so, a card in a list does not.
    pub own: bool,
}

/// One of the Google account's channels, as YouTube's channel switcher lists them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Channel {
    pub name: String,
    /// Its handle (`@...`), when it has one.
    pub handle: Option<String>,
    pub thumbnail: Option<String>,
    /// The one YouTube serves when no other is asked for.
    pub selected: bool,
    /// What a request names to be served as this channel ([`crate::InnerTube::set_channel`]); None for the
    /// account's own channel, which is served when none is named.
    pub page_id: Option<String>,
    /// The Google account's id: the same for each of its channels, wherever it signs in, and for as long as
    /// the account lives. The account's part of the channel's data sync id, which is `<page id>||<account
    /// id>` for a channel the account manages and `<account id>||` for its own.
    pub account_id: Option<String>,
}

/// Songs, albums, artists and playlists of a search, in YouTube's order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchResults {
    pub songs: Vec<Song>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
    pub playlists: Vec<Playlist>,
    /// Where the songs and albums go on: a filtered search reads one page of each.
    pub more: SearchMore,
}

/// The tokens of a search's next page of songs and of albums, for [`crate::InnerTube::search_more`];
/// none when YouTube has no more.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchMore {
    pub songs: Option<String>,
    pub albums: Option<String>,
}

impl SearchResults {
    /// An unambiguous exact artist match in a suggestion preview.
    pub fn preview_artist(&self, query: &str) -> Option<&str> {
        let [artist] = self.artists.as_slice() else { return None };
        crate::link::same_name(query, &artist.name).then_some(&artist.id)
    }
}

/// An album and its songs, which carry the album's name, year and, where they lack their own, its
/// thumbnail and artist.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlbumPage {
    /// Whether the account saved the album.
    pub saved: bool,
    pub album: Album,
    pub songs: Vec<Song>,
}

/// An artist, its albums and singles, its top songs (a channel's videos when it has none), similar
/// artists and description.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArtistPage {
    /// Whether the account subscribes to this channel.
    pub subscribed: bool,
    pub artist: Artist,
    pub albums: Vec<Album>,
    pub top_songs: Vec<Song>,
    pub similar: Vec<Artist>,
    pub description: Option<String>,
}

/// A playlist and the songs of its first page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlaylistPage {
    pub playlist: Playlist,
    pub songs: Vec<Song>,
    /// Whether the account saved the playlist to its library; None where its page offers no saving (the
    /// account's own).
    pub saved: Option<bool>,
}

/// One titled row of a feed (the home page's "Quick picks", "New releases", ...).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shelf {
    pub title: String,
    pub items: Vec<Item>,
}

/// One song, album, artist or playlist of a list or shelf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Song(Song),
    Album(Album),
    Artist(Artist),
    Playlist(Playlist),
}

/// Where a browse link leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leads {
    Album,
    Artist,
    Playlist,
    /// A podcast episode.
    Episode,
    Elsewhere,
}

fn leads(page_type: &str) -> Leads {
    match page_type {
        "MUSIC_PAGE_TYPE_ALBUM" | "MUSIC_PAGE_TYPE_AUDIOBOOK" => Leads::Album,
        "MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL" => Leads::Artist,
        "MUSIC_PAGE_TYPE_PLAYLIST" => Leads::Playlist,
        "MUSIC_PAGE_TYPE_NON_MUSIC_AUDIO_TRACK_PAGE" => Leads::Episode,
        _ => Leads::Elsewhere,
    }
}

/// One run of text, and the page or video it links to.
struct Run<'a> {
    text: &'a str,
    browse: Option<(&'a str, Leads)>,
    video: Option<&'a str>,
}

fn str_at<'a>(v: &'a Value, pointer: &str) -> Option<&'a str> {
    v.pointer(pointer).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The browse link of an endpoint holder (a run or an item).
fn browse(v: &Value) -> Option<(&str, Leads)> {
    let b = v.pointer("/navigationEndpoint/browseEndpoint")?;
    let page = str_at(b, "/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType").unwrap_or("");
    Some((str_at(b, "/browseId")?, leads(page)))
}

/// Whether `item` wears YouTube's live badge.
fn live(item: &Value) -> bool {
    ["badges", "subtitleBadges"].iter().filter_map(|k| item.get(k)?.as_array()).flatten().any(|b| b.get("liveBadgeRenderer").or_else(|| b.get("liveBadge")).is_some())
}

/// Whether `item` wears YouTube Music's explicit badge.
fn explicit(item: &Value) -> bool {
    ["badges", "subtitleBadges"].iter().filter_map(|k| item.get(k)?.as_array()).flatten()
        .any(|b| str_at(b, "/musicInlineBadgeRenderer/icon/iconType") == Some("MUSIC_EXPLICIT_BADGE"))
}

/// The runs of a text object (`{"runs": [...]}`).
fn runs(text: &Value) -> Vec<Run<'_>> {
    let Some(list) = text.get("runs").and_then(Value::as_array) else { return Vec::new() };
    list.iter()
        .map(|r| Run { text: r.get("text").and_then(Value::as_str).unwrap_or(""), browse: browse(r), video: str_at(r, "/navigationEndpoint/watchEndpoint/videoId") })
        .collect()
}

fn joined(runs: &[Run]) -> String {
    runs.iter().map(|r| r.text).collect()
}

/// `runs` after their first segment.
fn after_first<'b, 'a>(runs: &'b [Run<'a>]) -> &'b [Run<'a>] {
    runs.iter().position(|r| r.text.trim() == "•").map_or(&[], |i| &runs[i + 1..])
}

/// Runs split at YouTube's " • " separators.
fn segments<'a, 'b>(runs: &'b [Run<'a>]) -> impl Iterator<Item = &'b [Run<'a>]> {
    runs.split(|r| r.text.trim() == "•").filter(|s| !s.is_empty())
}

/// Seconds of "3:08" or "1:02:03".
fn seconds(text: &str) -> Option<u32> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() < 2 || parts.len() > 3 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    parts.iter().try_fold(0u32, |total, p| Some(total * 60 + p.parse::<u32>().ok()?))
}

/// A year standing alone ("2013").
fn year(text: &str) -> Option<u32> {
    let t = text.trim();
    (t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit())).then(|| t.parse().ok()).flatten()
}

/// The songs "150 songs" or "2 tracks" counts.
fn song_count(text: &str) -> Option<u32> {
    let (n, unit) = text.trim().split_once(' ')?;
    matches!(unit, "song" | "songs" | "track" | "tracks").then(|| n.replace(',', "").parse().ok()).flatten()
}

/// Whether a thumbnail URL takes its size after `=` (Google's image servers).
fn sized_host(url: &str) -> bool {
    url.split('/').nth(2).is_some_and(|h| h.ends_with(".googleusercontent.com") || h.ends_with(".ggpht.com"))
}

/// The base URL of a thumbnail object: the largest one's URL, without its size where it takes one.
fn thumbnail(v: &Value) -> Option<String> {
    let list = v.pointer("/musicThumbnailRenderer/thumbnail/thumbnails").or_else(|| v.pointer("/thumbnails"))?.as_array()?;
    let url = list.last()?.get("url")?.as_str()?;
    Some(match url.rsplit_once('=') {
        Some((base, _)) if sized_host(url) => base.to_string(),
        _ => url.to_string(),
    })
}

/// The URL to fetch thumbnail `base` at `px` square: Google's image servers scale it and crop it to the
/// square (`-p`; an artist's picture is a wide banner), other URLs (video stills) come as they are.
pub fn thumbnail_url(base: &str, px: u32) -> String {
    if sized_host(base) {
        format!("{base}=w{px}-h{px}-p-l90-rj")
    } else {
        base.to_string()
    }
}

/// The artists a segment links to, and the segment's text as the display string.
fn artists_of(segment: &[Run]) -> Option<(String, Vec<ArtistLink>)> {
    let links: Vec<ArtistLink> = segment.iter().filter_map(|r| match r.browse {
        Some((b, Leads::Artist)) => Some(ArtistLink { id: b.to_string(), name: r.text.to_string() }),
        _ => None,
    }).collect();
    (!links.is_empty()).then(|| (joined(segment), links))
}

/// The text runs of a list item's flex and fixed columns, in order.
fn columns(item: &Value) -> Vec<Vec<Run<'_>>> {
    fn column<'a>(c: &'a Value, key: &str) -> Option<Vec<Run<'a>>> {
        c.get(key).and_then(|r| r.get("text")).map(runs)
    }
    let flex = item.get("flexColumns").and_then(Value::as_array).into_iter().flatten().filter_map(|c| column(c, "musicResponsiveListItemFlexColumnRenderer"));
    let fixed = item.get("fixedColumns").and_then(Value::as_array).into_iter().flatten().filter_map(|c| column(c, "musicResponsiveListItemFixedColumnRenderer"));
    flex.chain(fixed).collect()
}

/// Song `video` titled `title`, its artists, album and length read from `lines` (the columns after the
/// title, or a card's subtitle).
fn song_of(video: &str, title: String, thumbnail: Option<String>, live: bool, lines: &[&[Run]]) -> Song {
    let mut song = Song { video_id: video.to_string(), title, thumbnail, live, ..Default::default() };
    for (i, line) in lines.iter().enumerate() {
        for (k, seg) in segments(line).enumerate() {
            if let Some((name, links)) = artists_of(seg).filter(|_| song.artists.is_empty()) {
                song.artist = name;
                song.artists = links;
            } else if let Some((b, Leads::Album)) = seg.iter().find_map(|r| r.browse) {
                song.album = Some(AlbumLink { id: b.to_string(), name: joined(seg) });
            } else if let Some(s) = seconds(&joined(seg)) {
                song.duration = s;
            } else if i == 0 && k == 0 && song.artist.is_empty() && !counted(&joined(seg)) {
                song.artist = joined(seg);
            }
        }
    }
    song
}

/// A song row's second column without the kind some rows of an unfiltered search open it with: "Video • Ada •
/// 7M views" and "Ada • 7M views" are both by Ada.
fn unkinded<'b, 'a>(subtitle: &'b [Run<'a>]) -> &'b [Run<'a>] {
    match subtitle.first() {
        Some(r) if r.browse.is_none() && matches!(r.text.trim(), "Song" | "Track" | "Video") => after_first(subtitle),
        _ => subtitle,
    }
}

/// Whether `text` counts something, rather than naming someone.
fn counted(text: &str) -> bool {
    song_count(text).is_some() || [" views", " view", " videos", " plays", " play"].iter().any(|unit| text.ends_with(unit))
}

/// What an item's subtitle says once its kind is left out: an unfiltered search opens it with the kind
/// ("Song", "Playlist", ...), which for an album is its release type.
fn unlabelled<'b, 'a>(kind: Leads, subtitle: &'b [Run<'a>]) -> &'b [Run<'a>] {
    if kind == Leads::Album {
        subtitle
    } else {
        after_first(subtitle)
    }
}

/// A `musicResponsiveListItemRenderer`: a song when it plays a video, else what it links to. A podcast
/// episode is none: nori plays no podcasts. `labelled`: its second column opens with its kind, as in an
/// unfiltered search.
fn list_item(item: &Value, labelled: bool) -> Option<Item> {
    let cols = columns(item);
    if cols.first()?.iter().any(|r| matches!(r.browse, Some((_, Leads::Episode)))) {
        return None;
    }
    let title = joined(&cols[0]);
    let thumb = item.get("thumbnail").and_then(thumbnail);
    let video = str_at(item, "/playlistItemData/videoId").or_else(|| cols[0].iter().find_map(|r| r.video));
    if let Some(v) = video {
        let lines: Vec<&[Run]> = cols[1..].iter().enumerate().map(|(i, c)| if labelled && i == 0 { unkinded(c) } else { c.as_slice() }).collect();
        let set_video_id = str_at(item, "/playlistItemData/playlistSetVideoId").map(str::to_string);
        return Some(Item::Song(Song { video: plays_video(item), liked: liked(item), explicit: explicit(item), set_video_id, ..song_of(v, title, thumb, live(item), &lines) }));
    }
    let (b, kind) = browse(item)?;
    let subtitle = cols.get(1).map_or(&[][..], Vec::as_slice);
    let mut found = linked(kind, b, title, thumb, if labelled { unlabelled(kind, subtitle) } else { subtitle })?;
    // A search's row names who made a playlist after its kind: "Playlist • Angel Journey • 281K views".
    if let (Item::Playlist(p), true) = (&mut found, labelled) {
        p.author = p.author.take().or_else(|| made_by(subtitle));
    }
    Some(found)
}

/// A card (`musicTwoRowItemRenderer`): a song when it plays a video, else the album, artist or
/// playlist it links to.
fn card(item: &Value) -> Option<Item> {
    let title = joined(&runs(item.get("title")?));
    let subtitle = item.get("subtitle").map(runs).unwrap_or_default();
    let thumb = item.get("thumbnailRenderer").and_then(thumbnail);
    if let Some(v) = str_at(item, "/navigationEndpoint/watchEndpoint/videoId") {
        let mut song = Song { video_id: v.to_string(), title, thumbnail: thumb, live: live(item), liked: liked(item), explicit: explicit(item), ..Default::default() };
        if let Some((name, links)) = segments(&subtitle).find_map(artists_of) {
            song.artist = name;
            song.artists = links;
        }
        return Some(Item::Song(song));
    }
    let (b, kind) = browse(item)?;
    linked(kind, b, title, thumb, &subtitle)
}

/// Who made a playlist, as its card's or row's subtitle names them: "Playlist • Angel Journey • 281K
/// views" (a search's), "Playlist • Ada • 20 songs". None where the subtitle names no one.
fn made_by(subtitle: &[Run]) -> Option<String> {
    let mut parts = segments(subtitle).map(|s| joined(s));
    if parts.next()? != "Playlist" {
        return None;
    }
    let who = parts.next()?;
    (!who.is_empty() && !counted(&who)).then_some(who)
}

/// The album or artist a link to `browse_id` (`kind`) shows, titled `title`, with `subtitle`'s artists,
/// year and release type.
fn linked(kind: Leads, browse_id: &str, title: String, thumb: Option<String>, subtitle: &[Run]) -> Option<Item> {
    Some(match kind {
        Leads::Album => {
            let mut a = Album { id: browse_id.to_string(), title, thumbnail: thumb, ..Default::default() };
            for (k, seg) in segments(subtitle).enumerate() {
                let text = joined(seg);
                if let Some((name, links)) = artists_of(seg) {
                    a.artist = name;
                    a.artists = links;
                } else if let Some(y) = year(&text) {
                    a.year = y;
                } else if k == 0 {
                    a.release_type = Some(text);
                } else if a.artist.is_empty() {
                    a.artist = text;
                }
            }
            Item::Album(a)
        }
        Leads::Artist => Item::Artist(Artist { id: browse_id.to_string(), name: title, thumbnail: thumb }),
        Leads::Playlist => Item::Playlist(Playlist {
            id: browse_id.to_string(),
            title,
            description: Some(joined(subtitle)).filter(|d| !d.is_empty()),
            author: made_by(subtitle),
            song_count: segments(subtitle).find_map(|s| song_count(&joined(s))),
            thumbnail: thumb,
            ..Default::default()
        }),
        Leads::Episode | Leads::Elsewhere => return None,
    })
}

/// Every list item in a shelf's `contents` ([`list_item`] says what `labelled` is).
fn shelf_items(shelf: &Value, labelled: bool) -> impl Iterator<Item = Item> + '_ {
    rows(shelf.get("contents"), labelled)
}

/// The items of a list's `rows`.
fn rows(rows: Option<&Value>, labelled: bool) -> impl Iterator<Item = Item> + '_ {
    rows.and_then(Value::as_array).into_iter().flatten().filter_map(|c| c.get("musicResponsiveListItemRenderer")).filter_map(move |i| list_item(i, labelled))
}

fn continuation_item(item: &Value) -> Option<&str> {
    let endpoint = item.get("continuationItemRenderer")?.get("continuationEndpoint")?;
    str_at(endpoint, "/continuationCommand/token").or_else(|| {
        sections(endpoint, "/commandExecutorCommand/commands")
            .filter_map(|c| c.get("continuationCommand"))
            .find(|c| c["request"] == "CONTINUATION_REQUEST_TYPE_BROWSE")
            .and_then(|c| str_at(c, "/token"))
    })
}

fn more_rows(rows: Option<&Value>) -> Option<String> {
    rows?.as_array()?.iter().rev().find_map(continuation_item).map(str::to_string)
}

fn next_page(list: &Value) -> Option<String> {
    sections(list, "/continuations").find_map(|c| str_at(c, "/nextContinuationData/continuation")).map(str::to_string)
        .or_else(|| more_rows(list.get("contents")))
}

fn songs(items: impl Iterator<Item = Item>) -> Vec<Song> {
    items
        .filter_map(|i| match i {
            Item::Song(s) => Some(s),
            _ => None,
        })
        .collect()
}

/// An unfiltered search's top result (`musicCardShelfRenderer`): what its title links to, then the
/// items under it, whose songs without an artist are the top result's.
fn top_result(card: &Value) -> Vec<Item> {
    let title = card.get("title").map(runs).unwrap_or_default();
    let subtitle = card.get("subtitle").map(runs).unwrap_or_default();
    let thumb = card.get("thumbnail").and_then(thumbnail);
    let top = title.first().and_then(|first| match (first.video, first.browse) {
        (Some(v), _) => Some(Item::Song(Song { video: plays_video(card), liked: liked(card), explicit: explicit(card), ..song_of(v, joined(&title), thumb, live(card), &[after_first(&subtitle)]) })),
        (None, Some((b, kind))) => linked(kind, b, joined(&title), thumb, unlabelled(kind, &subtitle)),
        (None, None) => None,
    });
    let by = match &top {
        Some(Item::Artist(a)) => Some(a.clone()),
        _ => None,
    };
    let under = shelf_items(card, true).map(|mut item| {
        if let (Item::Song(s), Some(a)) = (&mut item, &by) {
            if s.artist.is_empty() {
                s.artist = a.name.clone();
                s.artists = vec![ArtistLink { id: a.id.clone(), name: a.name.clone() }];
            }
        }
        item
    });
    top.into_iter().chain(under).collect()
}

/// The sections of a browse or search answer at `pointer`.
fn sections<'a>(v: &'a Value, pointer: &str) -> impl Iterator<Item = &'a Value> {
    v.pointer(pointer).and_then(Value::as_array).into_iter().flatten()
}

const SEARCH_TABS: &str = "/contents/tabbedSearchResultsRenderer/tabs";
const BROWSE_TABS: &str = "/contents/singleColumnBrowseResultsRenderer/tabs";
const RECORD_TABS: &str = "/contents/twoColumnBrowseResultsRenderer/tabs";

/// Inactive tabs can precede the loaded one. Never merge a library tab into the search results.
fn tab_list<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let mut first = None;
    for tab in sections(v, path).filter_map(|t| t.get("tabRenderer")) {
        if let Some(list) = tab.pointer("/content/sectionListRenderer") {
            if tab["selected"] == true {
                return Some(list);
            }
            first.get_or_insert(list);
        }
    }
    first
}

fn tab_sections<'a>(v: &'a Value, path: &str) -> impl Iterator<Item = &'a Value> {
    tab_list(v, path).into_iter().flat_map(|list| sections(list, "/contents"))
}

fn suggestion_rows(v: &Value) -> impl Iterator<Item = &Value> {
    sections(v, "/contents").flat_map(|section| {
        let direct = sections(section, "/searchSuggestionsSectionRenderer/contents");
        let shelves = sections(section, "/sectionListRenderer/contents")
            .flat_map(|s| sections(s, "/musicShelfRenderer/contents"));
        direct.chain(shelves)
    })
}

/// The searches YouTube Music suggests for what was typed, best first.
pub(crate) fn suggestions(v: &Value) -> Vec<String> {
    suggestion_rows(v).filter_map(|row| str_at(row, "/searchSuggestionRenderer/navigationEndpoint/searchEndpoint/query"))
        .map(String::from).collect()
}

/// Suggested searches also include a few actual results. Require every word, allowing
/// the last one to be unfinished. A matching artist alone cannot answer a song query.
pub(crate) fn suggested_results(v: &Value, query: &str) -> SearchResults {
    let mut found = SearchResults::default();
    let query = crate::link::words(query);
    let mut terms = query.split_whitespace();
    let Some(last) = terms.next_back() else { return found };
    let matches = |title: &str, artist: &str| {
        let words = crate::link::words(&format!("{title} {artist}"));
        words.split_whitespace().any(|w| w.starts_with(last)) && terms.clone().all(|q| words.split_whitespace().any(|w| w == q))
    };
    let profiles = profile_ids(v);
    let official = |links: &[ArtistLink]| !links.iter().any(|a| profiles.contains(&a.id));
    let mut seen = std::collections::HashSet::new();
    for row in suggestion_rows(v).filter_map(|r| r.get("musicResponsiveListItemRenderer")) {
        if row["isPlayable"] == false || row["musicItemRendererDisplayPolicy"] == "MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT" {
            continue;
        }
        match list_item(row, true) {
            Some(Item::Artist(a)) if !profiles.contains(&a.id) && matches(&a.name, "") && seen.insert(a.id.clone()) => found.artists.push(a),
            Some(Item::Album(a)) if !a.title.trim().is_empty() && official(&a.artists) && matches(&a.title, &a.artist) && seen.insert(a.id.clone()) => found.albums.push(a),
            Some(Item::Song(s)) if !s.video && !s.live && !s.title.trim().is_empty() && official(&s.artists)
                && matches(&s.title, &s.artist) && seen.insert(s.video_id.clone()) => found.songs.push(s),
            _ => continue,
        }
        if seen.len() == 5 {
            break;
        }
    }
    found
}

/// Only profile links can be the video side of a split artist. Both kinds become
/// artist records, so keep the distinction while matching the search pages.
pub(crate) fn profile_ids(v: &Value) -> std::collections::HashSet<String> {
    fn visit(v: &Value, ids: &mut std::collections::HashSet<String>) {
        match v {
            Value::Object(map) => {
                if let Some(b) = map.get("browseEndpoint") {
                    if str_at(b, "/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType") == Some("MUSIC_PAGE_TYPE_USER_CHANNEL") {
                        if let Some(id) = str_at(b, "/browseId") {
                            ids.insert(id.to_string());
                        }
                    }
                }
                for child in map.values() {
                    visit(child, ids);
                }
            }
            Value::Array(list) => list.iter().for_each(|child| visit(child, ids)),
            _ => {}
        }
    }
    let mut ids = std::collections::HashSet::new();
    // A first page lists its rows under `contents`, a further one under `continuationContents`.
    visit(&v["contents"], &mut ids);
    visit(&v["continuationContents"], &mut ids);
    ids
}

/// A search answer's songs, albums, artists and playlists, in YouTube's order: a filtered search's
/// shelf, or an unfiltered one's top result and the items after it, one per section.
pub(crate) fn search(v: &Value) -> SearchResults {
    let mut found = SearchResults::default();
    for s in tab_sections(v, SEARCH_TABS) {
        let items: Vec<Item> = if let Some(shelf) = s.get("musicShelfRenderer") {
            shelf_items(shelf, false).collect()
        } else if let Some(card) = s.get("musicCardShelfRenderer") {
            top_result(card)
        } else {
            s.get("itemSectionRenderer").into_iter().flat_map(|i| shelf_items(i, true)).collect()
        };
        for item in items {
            match item {
                Item::Song(s) => found.songs.push(s),
                Item::Album(a) => found.albums.push(a),
                Item::Artist(a) => found.artists.push(a),
                Item::Playlist(p) => found.playlists.push(p),
            }
        }
    }
    found
}

/// The token of a filtered search's next page: its shelf's. None for an unfiltered search or at its end.
pub(crate) fn search_next(v: &Value) -> Option<String> {
    tab_sections(v, SEARCH_TABS).find_map(|s| next_page(s.get("musicShelfRenderer")?))
}

/// The token of the page after a further one ([`search_more`]); None at the end.
pub(crate) fn search_more_next(v: &Value) -> Option<String> {
    next_page(v.pointer("/continuationContents/musicShelfContinuation")?)
}

/// A filtered search's further page ([`search_next`]): its shelf's rows, as [`search`] finds them.
pub(crate) fn search_more(v: &Value) -> SearchResults {
    let mut found = SearchResults::default();
    if let Some(shelf) = v.pointer("/continuationContents/musicShelfContinuation") {
        for item in shelf_items(shelf, false) {
            match item {
                Item::Song(s) => found.songs.push(s),
                Item::Album(a) => found.albums.push(a),
                Item::Artist(a) => found.artists.push(a),
                Item::Playlist(p) => found.playlists.push(p),
            }
        }
    }
    found
}

/// The header of a two-column browse page (album, playlist); one of the account's own playlists wraps
/// it in the header its page edits it with.
fn responsive_header(v: &Value) -> Option<&Value> {
    tab_sections(v, RECORD_TABS).find_map(|s| s.get("musicResponsiveHeaderRenderer").or_else(|| s.pointer("/musicEditablePlaylistDetailHeaderRenderer/header/musicResponsiveHeaderRenderer")))
}

/// A video row on an album carries the recording's duration and track credits.
fn recording(row: &Value) -> Option<&str> {
    let items = row.pointer("/menu/menuRenderer/items")?.as_array()?;
    items.iter().find_map(|item| {
        let id = str_at(item, "/menuNavigationItemRenderer/navigationEndpoint/browseEndpoint/browseId")?.strip_prefix("MPTC")?;
        (id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))).then_some(id)
    })
}

fn album_song(row: &Value, playlist: Option<&str>) -> Option<Song> {
    let row = row.get("musicResponsiveListItemRenderer")?;
    let Item::Song(mut song) = list_item(row, false)? else { return None };
    if playlist.is_some() && song.video && song.duration > 0 {
        if let Some(id) = recording(row).filter(|id| *id != song.video_id) {
            song.video_id = id.to_string();
            song.video = false;
        }
    }
    Some(song)
}

/// Where an album's or a playlist's page keeps its lists.
const LISTS: &str = "/contents/twoColumnBrowseResultsRenderer/secondaryContents/sectionListRenderer/contents";

/// An album page (`browse` of `MPREb_...`, which is `id`).
pub(crate) fn album(v: &Value, id: &str) -> AlbumPage {
    let header = responsive_header(v).unwrap_or(&Value::Null);
    let mut album = Album { id: id.to_string(), title: header.get("title").map(|t| joined(&runs(t))).unwrap_or_default(), thumbnail: header.get("thumbnail").and_then(thumbnail), ..Default::default() };
    if let Some((name, links)) = header.get("straplineTextOne").map(runs).as_deref().and_then(artists_of) {
        album.artist = name;
        album.artists = links;
    }
    let subtitle = header.get("subtitle").map(runs).unwrap_or_default();
    for (k, seg) in segments(&subtitle).enumerate() {
        match year(&joined(seg)) {
            Some(y) => album.year = y,
            None if k == 0 => album.release_type = Some(joined(seg)),
            None => {}
        }
    }
    let playlist = album_playlist(v);
    let mut songs: Vec<_> = sections(v, LISTS).flat_map(|s| sections(s, "/musicShelfRenderer/contents"))
        .filter_map(|row| album_song(row, playlist)).collect();
    for (i, s) in songs.iter_mut().enumerate() {
        s.track = i as u32 + 1;
        s.album = Some(AlbumLink { id: album.id.clone(), name: album.title.clone() });
        s.year = album.year;
        if s.thumbnail.is_none() {
            s.thumbnail = album.thumbnail.clone();
        }
        if s.artist.is_empty() {
            s.artist = album.artist.clone();
            s.artists = album.artists.clone();
        }
    }
    let saved = library_toggle(header).unwrap_or_else(|| liked(header));
    AlbumPage { album, songs, saved }
}

/// Whether a page's header shows its release or playlist saved to the library, where it has the button.
fn library_toggle(header: &Value) -> Option<bool> {
    sections(header, "/buttons").filter_map(|b| b.get("toggleButtonRenderer"))
        .find(|b| str_at(b, "/toggledIcon/iconType") == Some("BOOKMARK"))
        .and_then(|b| b["isToggled"].as_bool())
}

/// The playlist an album page's Play button plays (`OLAK5uy_...`): the album's songs as songs, where the
/// page may list some as their music videos.
pub(crate) fn album_playlist(v: &Value) -> Option<&str> {
    let buttons = responsive_header(v)?.get("buttons")?.as_array()?;
    buttons.iter().find_map(|b| b.pointer("/musicPlayButtonRenderer/playNavigationEndpoint/watchPlaylistEndpoint/playlistId")).and_then(Value::as_str)
}

/// Some releases omit the Play button. Only accept an album playlist from the track list.
pub(crate) fn saved_playlist(v: &Value) -> Option<&str> {
    album_playlist(v).filter(|id| !id.is_empty()).or_else(|| {
        sections(v, LISTS).flat_map(|s| sections(s, "/musicShelfRenderer/contents"))
            .filter_map(|row| str_at(row, "/musicResponsiveListItemRenderer/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/playlistId"))
            .find(|id| id.starts_with("OLAK5uy_"))
    })
}

pub(crate) fn subscription(v: &Value) -> Option<&Value> {
    let header = v.get("header")?;
    header.get("musicImmersiveHeaderRenderer").or_else(|| header.get("musicVisualHeaderRenderer"))?
        .pointer("/subscriptionButton/subscribeButtonRenderer")
}

/// A topic page with a different subscription channel and a canonical handle
/// already points to its official YouTube channel.
pub(crate) fn official_channel(v: &Value, id: &str) -> bool {
    str_at(v, "/microformat/microformatDataRenderer/urlCanonical")
        .is_some_and(|url| url.starts_with("https://music.youtube.com/@"))
        && subscription(v).and_then(|b| str_at(b, "/channelId"))
            .is_some_and(|channel| channel.starts_with("UC") && channel != id)
}

/// An artist page (`browse` of `UC...`, which is `id`). Albums and songs without artists of their own
/// are the artist's. A channel without top songs (a profile's) shows its videos in a carousel instead.
pub(crate) fn artist(v: &Value, id: &str) -> ArtistPage {
    let header = v.get("header").and_then(|h| h.get("musicImmersiveHeaderRenderer").or_else(|| h.get("musicVisualHeaderRenderer"))).unwrap_or(&Value::Null);
    let name = header.get("title").map(|t| joined(&runs(t))).unwrap_or_default();
    // A profile's header has its avatar in front of its banner (`thumbnail`), if it has a banner at all.
    let picture = header.get("foregroundThumbnail").or_else(|| header.get("thumbnail")).and_then(thumbnail);
    let subscribed = subscription(v).is_some_and(|b| b["subscribed"] == true);
    let mut page = ArtistPage { subscribed, artist: Artist { id: id.to_string(), name, thumbnail: picture }, ..Default::default() };
    let mut videos: Vec<Song> = Vec::new();
    for s in tab_sections(v, BROWSE_TABS) {
        if let Some(shelf) = s.get("musicShelfRenderer") {
            page.top_songs.extend(shelf_items(shelf, false).filter_map(|i| match i {
                Item::Song(s) => Some(s),
                _ => None,
            }));
        } else if let Some(shelf) = s.get("musicCarouselShelfRenderer") {
            for item in shelf.get("contents").and_then(Value::as_array).into_iter().flatten().filter_map(|c| c.get("musicTwoRowItemRenderer")).filter_map(card) {
                match item {
                    Item::Album(a) if !page.albums.iter().any(|b| b.id == a.id) => page.albums.push(credited_to(a, &page.artist)),
                    Item::Artist(a) => page.similar.push(a),
                    Item::Song(s) if !videos.iter().any(|v| v.video_id == s.video_id) => videos.push(s),
                    _ => {}
                }
            }
        } else if let Some(about) = s.get("musicDescriptionShelfRenderer") {
            page.description = about.get("description").map(|d| joined(&runs(d))).filter(|b| !b.trim().is_empty());
        }
    }
    if page.top_songs.is_empty() {
        page.top_songs = videos;
    }
    by(&page.artist, &mut page.top_songs);
    page
}

/// `album`, by `artist` where it names no one.
fn credited_to(mut album: Album, artist: &Artist) -> Album {
    if album.artist.is_empty() {
        album.artist = artist.name.clone();
        album.artists = vec![ArtistLink { id: artist.id.clone(), name: artist.name.clone() }];
    }
    album
}

/// Gives `songs` without artists of their own `artist`.
pub(crate) fn by(artist: &Artist, songs: &mut [Song]) {
    for s in songs.iter_mut().filter(|s| s.artist.is_empty()) {
        s.artist = artist.name.clone();
        s.artists = vec![ArtistLink { id: artist.id.clone(), name: artist.name.clone() }];
    }
}

/// The playlist behind the Show all of an artist page's songs.
pub(crate) fn all_songs(v: &Value) -> Option<String> {
    tab_sections(v, BROWSE_TABS).find_map(|s| str_at(s, "/musicShelfRenderer/bottomEndpoint/browseEndpoint/browseId")?.strip_prefix("VL")).map(String::from)
}

/// The `browse` request body for all of a channel's videos, when its page (`v`) has no top songs and
/// shows only the first of its videos, with a More: None for an artist with top songs.
pub(crate) fn all_videos(v: &Value) -> Option<Value> {
    let mut more = None;
    for s in tab_sections(v, BROWSE_TABS) {
        if s.get("musicShelfRenderer").is_some() {
            return None;
        }
        let Some(shelf) = s.get("musicCarouselShelfRenderer") else { continue };
        let videos = shelf.get("contents").and_then(Value::as_array).into_iter().flatten().any(|c| c.pointer("/musicTwoRowItemRenderer/navigationEndpoint/watchEndpoint").is_some());
        if more.is_none() && videos {
            more = shelf.pointer("/header/musicCarouselShelfBasicHeaderRenderer/moreContentButton/buttonRenderer/navigationEndpoint/browseEndpoint");
        }
    }
    let more = more?;
    Some(serde_json::json!({ "browseId": more.get("browseId")?, "params": more.get("params")? }))
}

/// A channel's videos, as the answer to [`all_videos`]' request lists them, by `artist` where they
/// name no one.
pub(crate) fn channel_videos(v: &Value, artist: &Artist) -> Vec<Song> {
    let mut songs: Vec<Song> = grid(v).filter_map(|i| match i {
        Item::Song(s) => Some(s),
        _ => None,
    }).collect();
    by(artist, &mut songs);
    songs
}

/// The videos of a further page of [`all_videos`]' grid, by `artist` where they name no one.
pub(crate) fn channel_videos_more(v: &Value, artist: &Artist) -> Vec<Song> {
    let mut songs: Vec<Song> = library_more(v).into_iter().filter_map(|i| match i {
        Item::Song(s) => Some(s),
        _ => None,
    }).collect();
    by(artist, &mut songs);
    songs
}

/// The `browse` request bodies listing all of an artist's releases where its page (`v`) shows the first
/// of them: the More of its albums' and its singles' shelves (`MPAD...`).
pub(crate) fn all_releases(v: &Value) -> Vec<Value> {
    tab_sections(v, BROWSE_TABS)
        .filter_map(|s| s.pointer("/musicCarouselShelfRenderer/header/musicCarouselShelfBasicHeaderRenderer/moreContentButton/buttonRenderer/navigationEndpoint/browseEndpoint"))
        .filter(|b| b.get("browseId").and_then(Value::as_str).is_some_and(|id| id.starts_with("MPAD")))
        .map(|b| {
            let mut body = serde_json::json!({ "browseId": b["browseId"] });
            if let Some(params) = b.get("params") {
                body["params"] = params.clone();
            }
            body
        })
        .collect()
}

/// The releases an answer to one of [`all_releases`]' requests lists, by `artist` where they name no one.
pub(crate) fn releases(v: &Value, artist: &Artist) -> Vec<Album> {
    grid(v).filter_map(|i| match i {
        Item::Album(a) => Some(credited_to(a, artist)),
        _ => None,
    }).collect()
}

/// A combined discography is usable only if the whole grid arrived, including
/// every release the artist's shelves show. Preserve albums before singles.
pub(crate) fn discography(v: &Value, page: &ArtistPage) -> Option<Vec<Album>> {
    let items = tab_sections(v, BROWSE_TABS).find_map(|s| s.pointer("/gridRenderer/items"))?.as_array()?;
    let mut albums = releases(v, &page.artist);
    if albums.is_empty() || albums.len() != items.len() || !page.albums.iter().all(|a| albums.iter().any(|b| a.id == b.id)) {
        return None;
    }
    albums.sort_by_key(|a| matches!(a.release_type.as_deref(), Some("Single" | "EP")));
    Some(albums)
}

/// The cards of a page that is one grid (a More's answer).
fn grid(v: &Value) -> impl Iterator<Item = Item> + '_ {
    let items = tab_sections(v, BROWSE_TABS).find_map(|s| s.pointer("/gridRenderer/items")).and_then(Value::as_array);
    items.into_iter().flatten().filter_map(|i| i.get("musicTwoRowItemRenderer")).filter_map(card)
}

/// A playlist's page (`browse` of `VL...`, which is `id`), its first hundred rows, and the token of the
/// rows after them.
pub(crate) fn playlist(v: &Value, id: &str) -> (PlaylistPage, Option<String>) {
    let header = responsive_header(v).unwrap_or(&Value::Null);
    let songs = songs(sections(v, LISTS).filter_map(|s| s.get("musicPlaylistShelfRenderer")).flat_map(|s| shelf_items(s, false)));
    let more = sections(v, LISTS).find_map(|s| next_page(s.get("musicPlaylistShelfRenderer")?));
    // "150 songs • 11+ hours", or with its views first: "9M views • 248 tracks • 19 hours".
    let counted = header.get("secondSubtitle").map(runs).and_then(|r| segments(&r).find_map(|s| song_count(&joined(s))));
    let playlist = Playlist {
        id: id.to_string(),
        title: header.get("title").map(|t| joined(&runs(t))).unwrap_or_default(),
        description: header.pointer("/description/musicDescriptionShelfRenderer/description").map(|d| joined(&runs(d))).filter(|d| !d.is_empty()),
        // Older pages name who made it in a strapline, newer ones beside their avatars.
        author: header.get("straplineTextOne").map(|t| joined(&runs(t)))
            .or_else(|| str_at(header, "/facepile/avatarStackViewModel/text/content").map(String::from))
            .filter(|o| !o.is_empty()),
        song_count: counted,
        thumbnail: header.get("thumbnail").and_then(thumbnail),
        own: tab_sections(v, RECORD_TABS).any(|s| s.get("musicEditablePlaylistDetailHeaderRenderer").is_some()),
    };
    let saved = library_toggle(header);
    (PlaylistPage { playlist, songs, saved }, more)
}

/// A playlist's rows after its first page (`browse` of a continuation): their songs, and the token of
/// the rows after them.
pub(crate) fn playlist_more(v: &Value) -> Option<(Vec<Song>, Option<String>)> {
    if let Some(shelf) = v.pointer("/continuationContents/musicPlaylistShelfContinuation") {
        let list = shelf.get("contents").filter(|v| v.is_array())?;
        return Some((songs(rows(Some(list), false)), next_page(shelf)));
    }
    let list = sections(v, "/onResponseReceivedActions")
        .find_map(|action| action.pointer("/appendContinuationItemsAction/continuationItems").filter(|v| v.is_array()))?;
    Some((songs(rows(Some(list), false)), more_rows(Some(list))))
}

/// The watch queue returned by `next`, in playback order.
pub(crate) fn watch_queue(v: &Value) -> Vec<Song> {
    sections(v, "/contents/singleColumnMusicWatchNextResultsRenderer/tabbedRenderer/watchNextTabbedResultsRenderer/tabs")
        .filter_map(|tab| tab.pointer("/tabRenderer/content/musicQueueRenderer/content/playlistPanelRenderer/contents").and_then(Value::as_array))
        .flatten()
        .filter_map(|item| item.get("playlistPanelVideoRenderer").or_else(|| song_of_pair(item)))
        .filter(|item| item["isPlayable"] != false)
        .filter_map(panel_video)
        .collect()
}

/// A song that also has a music video comes as a pair, the two halves either way round: the half that is
/// the song (`MUSIC_VIDEO_TYPE_ATV`, the audio YouTube Music plays), else the pair's first.
fn song_of_pair(item: &Value) -> Option<&Value> {
    let pair = item.get("playlistPanelVideoWrapperRenderer")?;
    let first = pair.pointer("/primaryRenderer/playlistPanelVideoRenderer");
    let others = sections(pair, "/counterpart").filter_map(|c| c.pointer("/counterpartRenderer/playlistPanelVideoRenderer"));
    let mut fallback = None;
    for video in first.into_iter().chain(others).filter(|v| v["isPlayable"] != false) {
        if str_at(video, "/navigationEndpoint/watchEndpoint/watchEndpointMusicSupportedConfigs/watchEndpointMusicConfig/musicVideoType") == Some("MUSIC_VIDEO_TYPE_ATV") {
            return Some(video);
        }
        fallback.get_or_insert(video);
    }
    fallback
}

/// The songs a `music/get_queue` answer gives for the videos asked; a video with an audio-only twin
/// comes wrapped, its own first.
pub(crate) fn queue(v: &Value) -> Vec<Song> {
    queue_rows(v).filter_map(panel_video).collect()
}

fn queue_rows(v: &Value) -> impl Iterator<Item = &Value> {
    sections(v, "/queueDatas")
        .filter_map(|q| q.pointer("/content/playlistPanelVideoRenderer").or_else(|| q.pointer("/content/playlistPanelVideoWrapperRenderer/primaryRenderer/playlistPanelVideoRenderer")))
}

pub(crate) fn preview_queue(v: &Value) -> Vec<Song> {
    queue_rows(v).filter(|row| row["isPlayable"] != false).filter_map(panel_video)
        .collect()
}

/// A `playlistPanelVideoRenderer`.
fn panel_video(item: &Value) -> Option<Song> {
    let title = joined(&runs(item.get("title")?));
    let video_id = item.get("videoId")?.as_str()?.to_string();
    if title.is_empty() || video_id.is_empty() {
        return None;
    }
    let byline = item.get("longBylineText").or_else(|| item.get("shortBylineText")).map(runs).unwrap_or_default();
    let (artist, artists) = segments(&byline).find_map(artists_of).unwrap_or_else(|| (segments(&byline).next().map(joined).unwrap_or_default(), Vec::new()));
    let album = segments(&byline).find_map(|seg| {
        let (id, Leads::Album) = seg.iter().find_map(|r| r.browse)? else { return None };
        Some(AlbumLink { id: id.to_string(), name: joined(seg) })
    });
    let duration = item.get("lengthText").map(runs).and_then(|r| seconds(&joined(&r))).unwrap_or(0);
    Some(Song { video_id, title, artist, artists, album, duration, thumbnail: item.get("thumbnail").and_then(thumbnail), live: live(item), liked: liked(item), explicit: explicit(item), ..Default::default() })
}

fn home_shelf(section: &Value) -> Option<Shelf> {
    let shelf = section.get("musicCarouselShelfRenderer").or_else(|| section.get("musicShelfRenderer"))?;
    let title = words(shelf.pointer("/header/musicCarouselShelfBasicHeaderRenderer/title").or_else(|| shelf.get("title"))?)?;
    let items = shelf
        .get("contents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| c.get("musicResponsiveListItemRenderer").and_then(|i| list_item(i, false)).or_else(|| c.get("musicTwoRowItemRenderer").and_then(card)))
        .collect::<Vec<_>>();
    (!items.is_empty()).then_some(Shelf { title, items })
}

/// Only Home browse endpoints can be replayed as a Home filter. A selected chip's
/// endpoint can deselect it, so choices come from the unfiltered first page.
pub(crate) fn home_filters(v: &Value) -> Vec<(String, String)> {
    let chips = tab_list(v, BROWSE_TABS).and_then(|list| list.pointer("/header/chipCloudRenderer/chips"));
    chips.and_then(Value::as_array).into_iter().flatten().filter_map(|item| {
        let chip = item.get("chipCloudChipRenderer")?;
        let endpoint = chip.pointer("/navigationEndpoint/browseEndpoint")?;
        if endpoint.get("browseId")? != "FEmusic_home" || chip["isSelected"] == true {
            return None;
        }
        let params = endpoint.get("params")?.as_str().filter(|s| !s.is_empty())?;
        Some((params.to_owned(), words(chip.get("text")?)?))
    }).collect()
}

/// History groups its rows under localized headings such as "This week". The headings
/// are neither play timestamps nor reliable boundaries for a rolling period.
pub(crate) fn history(v: &Value) -> Option<(Vec<Song>, Option<String>)> {
    let list = tab_list(v, BROWSE_TABS)
        .or_else(|| v.pointer("/continuationContents/sectionListContinuation"))?;
    let groups = list.get("contents")?.as_array()?;
    let shelves = groups.iter().flat_map(|s| std::iter::once(s).chain(sections(s, "/itemSectionRenderer/contents")))
        .filter_map(|s| s.get("musicShelfRenderer"));
    let entries = songs(shelves.flat_map(|s| shelf_items(s, false)));
    if entries.is_empty() && groups.iter().any(|g| g.get("musicNotifierShelfRenderer").is_some()) {
        return None;
    }
    Some((entries, next_page(list)))
}

/// A feed page (`browse` of `FEmusic_home`, or its continuation): its shelves, and the token of the
/// page after it.
pub(crate) fn feed(v: &Value) -> (Vec<Shelf>, Option<String>) {
    let list = tab_list(v, BROWSE_TABS)
        .or_else(|| v.pointer("/continuationContents/sectionListContinuation"))
        .unwrap_or(&Value::Null);
    let shelves = sections(list, "/contents").filter_map(home_shelf).collect();
    (shelves, next_page(list))
}

/// A library page (`browse` of `FEmusic_liked_playlists`, `FEmusic_liked_albums`, ...): the cards of its
/// grid, or the items of its list.
/// A library list's further page (a `browse` continuation): a grid's cards or a shelf's rows, in
/// either shape YouTube answers one in.
pub(crate) fn library_more(v: &Value) -> Vec<Item> {
    let cards_and_rows = |list: &Value| -> Vec<Item> {
        list.as_array().into_iter().flatten().filter_map(|c| match (c.get("musicTwoRowItemRenderer"), c.get("musicResponsiveListItemRenderer")) {
            (Some(card_item), _) => card(card_item),
            (None, Some(row)) => list_item(row, false),
            _ => None,
        }).collect()
    };
    let mut items = Vec::new();
    for pointer in ["/continuationContents/gridContinuation/items", "/continuationContents/musicShelfContinuation/contents"] {
        if let Some(list) = v.pointer(pointer) {
            items.extend(cards_and_rows(list));
        }
    }
    for action in v.get("onResponseReceivedActions").and_then(Value::as_array).into_iter().flatten() {
        if let Some(list) = action.pointer("/appendContinuationItemsAction/continuationItems") {
            items.extend(cards_and_rows(list));
        }
    }
    items
}

/// The token of a library list's next page, in a first page or a further one: a grid's or shelf's
/// `nextContinuationData`, or a list's closing `continuationItemRenderer`. None at its end.
pub(crate) fn library_next(v: &Value) -> Option<String> {
    fn find(v: &Value) -> Option<&str> {
        match v {
            Value::Object(o) => {
                if let Some(t) = o.get("nextContinuationData").and_then(|d| d.get("continuation")).and_then(Value::as_str) {
                    return Some(t);
                }
                if let Some(t) = continuation_item(v) {
                    return Some(t);
                }
                o.values().find_map(find)
            }
            Value::Array(a) => a.iter().find_map(find),
            _ => None,
        }
    }
    find(tab_list(v, BROWSE_TABS).unwrap_or(v)).map(str::to_string)
}

/// The videos tab of a youtube.com channel in the order its "Oldest" chip sorts it: the token of that
/// order's first page.
pub(crate) fn oldest_videos(v: &Value) -> Option<String> {
    fn chip(v: &Value) -> Option<&Value> {
        match v {
            Value::Object(o) => match o.get("chipViewModel") {
                Some(c) if c.get("text").and_then(Value::as_str) == Some("Oldest") => Some(c),
                _ => o.values().find_map(chip),
            },
            Value::Array(a) => a.iter().find_map(chip),
            _ => None,
        }
    }
    str_at(chip(v)?, "/tapCommand/innertubeCommand/continuationCommand/token").map(str::to_string)
}

/// A page of a youtube.com channel's videos (an answer to [`oldest_videos`]' token or to a further
/// one's), by `artist`, and the token of the next page; None at its end.
pub(crate) fn youtube_channel_videos(v: &Value, artist: &Artist) -> (Vec<Song>, Option<String>) {
    let actions = v.get("onResponseReceivedActions").and_then(Value::as_array).into_iter().flatten();
    let items = actions.filter_map(|a| a.pointer("/reloadContinuationItemsCommand/continuationItems").or_else(|| a.pointer("/appendContinuationItemsAction/continuationItems")));
    let (mut songs, mut next) = (Vec::new(), None);
    for item in items.filter_map(Value::as_array).flatten() {
        if let Some(t) = str_at(item, "/continuationItemRenderer/continuationEndpoint/continuationCommand/token") {
            next = Some(t.to_string());
        }
        let Some(l) = item.pointer("/richItemRenderer/content/lockupViewModel") else { continue };
        if str_at(l, "/contentType") != Some("LOCKUP_CONTENT_TYPE_VIDEO") {
            continue;
        }
        let (Some(id), Some(title)) = (str_at(l, "/contentId"), str_at(l, "/metadata/lockupMetadataViewModel/title/content")) else { continue };
        let image = l.pointer("/contentImage/thumbnailViewModel");
        // "8:17" on the still; a live stream's badge says "LIVE".
        let badge = image.and_then(|i| i.get("overlays")).and_then(Value::as_array).into_iter().flatten()
            .flat_map(|o| o.pointer("/thumbnailBottomOverlayViewModel/badges").and_then(Value::as_array).into_iter().flatten())
            .find_map(|b| str_at(b, "/thumbnailBadgeViewModel/text"));
        songs.push(Song {
            video_id: id.to_string(),
            title: title.to_string(),
            duration: badge.and_then(seconds).unwrap_or(0),
            thumbnail: image.and_then(|i| i.pointer("/image/sources")).and_then(|s| thumbnail(&serde_json::json!({ "thumbnails": s }))),
            video: true,
            ..Default::default()
        });
    }
    by(artist, &mut songs);
    (songs, next)
}

/// The playlists youtube.com's own library lists (its first page, or a further one), but those YouTube
/// Music cannot open: "Liked videos" (`LL`) and "Watch later" (`WL`). Its own and those saved from
/// other channels; YouTube Music's library lists only the ones made or saved there.
pub(crate) fn youtube_library_playlists(v: &Value) -> Vec<Playlist> {
    fn lockups<'a>(v: &'a Value, out: &mut Vec<&'a Value>) {
        match v {
            Value::Object(o) => match o.get("lockupViewModel") {
                Some(l) => out.push(l),
                None => o.values().for_each(|x| lockups(x, out)),
            },
            Value::Array(a) => a.iter().for_each(|x| lockups(x, out)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    lockups(v, &mut found);
    found.into_iter().filter(|l| str_at(l, "/contentType") == Some("LOCKUP_CONTENT_TYPE_PLAYLIST")).filter_map(|l| {
        let id = str_at(l, "/contentId").filter(|id| !matches!(*id, "LL" | "WL"))?;
        let meta = l.pointer("/metadata/lockupMetadataViewModel")?;
        let image = l.pointer("/contentImage/collectionThumbnailViewModel/primaryThumbnail/thumbnailViewModel")?;
        let badges = image.get("overlays").and_then(Value::as_array).into_iter().flatten()
            .flat_map(|o| o.pointer("/thumbnailOverlayBadgeViewModel/thumbnailBadges").and_then(Value::as_array).into_iter().flatten());
        // "26 videos", "1 video".
        let song_count = badges.filter_map(|b| str_at(b, "/thumbnailBadgeViewModel/text")).find_map(|t| {
            let (n, unit) = t.split_once(' ')?;
            matches!(unit, "video" | "videos" | "song" | "songs").then(|| n.replace(',', "").parse().ok()).flatten()
        });
        // Its first row names who made it ("Pasja informatyki • Playlist"), or how it is shared when it is the account's.
        let made_by = str_at(meta, "/metadata/contentMetadataViewModel/metadataRows/0/metadataParts/0/text/content")
            .filter(|by| !matches!(*by, "Private" | "Public" | "Unlisted"));
        Some(Playlist {
            id: format!("VL{id}"),
            title: str_at(meta, "/title/content")?.to_string(),
            author: made_by.map(String::from),
            song_count,
            thumbnail: image.pointer("/image/sources").and_then(|s| thumbnail(&serde_json::json!({ "thumbnails": s }))),
            ..Default::default()
        })
    }).collect()
}

pub(crate) fn library(v: &Value) -> Vec<Item> {
    let mut items = Vec::new();
    for s in tab_sections(v, BROWSE_TABS) {
        // The grid stands alone or inside an item section.
        let inner = s.pointer("/itemSectionRenderer/contents").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        for holder in std::iter::once(s).chain(inner) {
            if let Some(grid) = holder.pointer("/gridRenderer/items").and_then(Value::as_array) {
                items.extend(grid.iter().filter_map(|c| c.get("musicTwoRowItemRenderer")).filter_map(card));
            }
            if let Some(shelf) = holder.get("musicShelfRenderer") {
                items.extend(shelf_items(shelf, false));
            }
        }
    }
    items
}

/// Whether an answer was given to a visitor without an account (`logged_in` 0).
pub(crate) fn logged_out(v: &Value) -> bool {
    v.pointer("/responseContext/serviceTrackingParams")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("params").and_then(Value::as_array))
        .flatten()
        .any(|p| p.get("key").and_then(Value::as_str) == Some("logged_in") && p.get("value").and_then(Value::as_str) == Some("0"))
}

/// A text object's words, whether `simpleText` or runs.
fn words(text: &Value) -> Option<String> {
    let w = text.get("simpleText").and_then(Value::as_str).map_or_else(|| joined(&runs(text)), str::to_string);
    Some(w).filter(|w| !w.is_empty())
}

fn account_items(v: &Value) -> impl Iterator<Item = &Value> {
    sections(v, "/actions").flat_map(|action| sections(action, "/updateChannelSwitcherPageAction/page/channelSwitcherPageRenderer/contents"))
        .filter_map(|c| c.get("accountItemRenderer"))
}

fn page_id(item: &Value) -> Option<&str> {
    let tokens = item.pointer("/serviceEndpoint/selectActiveIdentityEndpoint/supportedTokens")?.as_array()?;
    tokens.iter().find_map(|t| str_at(t, "/pageIdToken/pageId"))
}

/// The Google account's id: the account part of YouTube's data sync id.
fn account_id(item: &Value) -> Option<String> {
    let tokens = item.pointer("/serviceEndpoint/selectActiveIdentityEndpoint/supportedTokens")?.as_array()?;
    let (first, account) = tokens.iter().find_map(|t| str_at(t, "/datasyncIdToken/datasyncIdToken"))?.split_once("||")?;
    Some(if account.is_empty() { first } else { account }).filter(|a| !a.is_empty()).map(str::to_string)
}

/// The account's channels, from its channel switcher (`account/accounts_list`).
pub(crate) fn channels(v: &Value) -> Vec<Channel> {
    account_items(v).filter_map(|item| {
        Some(Channel {
            name: words(item.get("accountName")?)?,
            handle: item.get("channelHandle").and_then(words),
            thumbnail: item.get("accountPhoto").and_then(thumbnail),
            selected: item.get("isSelected").and_then(Value::as_bool).unwrap_or(false),
            page_id: page_id(item).map(str::to_owned),
            account_id: account_id(item),
        })
    }).collect()
}

/// The switcher marks the default identity as selected. Other channels need a page ID.
#[cfg(feature = "premium")]
#[derive(Default)]
pub(crate) struct LiteChannels {
    selected: bool,
    pages: Vec<String>,
}

#[cfg(feature = "premium")]
impl LiteChannels {
    pub(crate) fn from_switcher(v: &Value) -> Self {
        let mut lite = Self::default();
        for item in account_items(v) {
            // Another subscription may include Music Premium.
            let Some([plan]) = item["unlimitedStatus"].as_array().map(Vec::as_slice) else { continue };
            if words(plan).is_some_and(|s| s.trim().eq_ignore_ascii_case("Premium Lite")) {
                lite.selected |= item["isSelected"] == true;
                if let Some(id) = page_id(item) {
                    lite.pages.push(id.to_owned());
                }
            }
        }
        lite
    }

    pub(crate) fn contains(&self, channel: Option<&str>) -> bool {
        channel.map_or(self.selected, |id| self.pages.iter().any(|page| page == id))
    }
}

/// The signed-in account's name, as its menu shows it.
pub(crate) fn account_name(v: &Value) -> Option<String> {
    let header = sections(v, "/actions").find_map(|a| a.pointer("/openPopupAction/popup/multiPageMenuRenderer/header/activeAccountHeaderRenderer"))?;
    Some(joined(&runs(header.get("accountName")?))).filter(|n| !n.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A radio's songs that have a music video come paired with it: the song is queued, not the video, and
    /// neither is dropped.
    #[test]
    fn a_radio_queues_the_song_of_a_pair() {
        use serde_json::json;
        let half = |id: &str, title: &str, kind: &str| json!({ "playlistPanelVideoRenderer": {
            "title": { "runs": [{ "text": title }] }, "videoId": id, "lengthText": { "runs": [{ "text": "3:00" }] },
            "navigationEndpoint": { "watchEndpoint": { "watchEndpointMusicSupportedConfigs": { "watchEndpointMusicConfig": { "musicVideoType": kind } } } },
        } });
        let pair = |first: Value, other: Value| json!({ "playlistPanelVideoWrapperRenderer": {
            "primaryRenderer": first, "counterpart": [{ "counterpartRenderer": other }],
        } });
        let answer = json!({ "contents": { "singleColumnMusicWatchNextResultsRenderer": { "tabbedRenderer": { "watchNextTabbedResultsRenderer": { "tabs": [
            { "tabRenderer": { "content": { "musicQueueRenderer": { "content": { "playlistPanelRenderer": { "contents": [
                pair(half("vid1", "One (video)", "MUSIC_VIDEO_TYPE_OMV"), half("aud1", "One", "MUSIC_VIDEO_TYPE_ATV")),
                pair(half("aud2", "Two", "MUSIC_VIDEO_TYPE_ATV"), half("vid2", "Two (video)", "MUSIC_VIDEO_TYPE_OMV")),
                half("ugc3", "Three", "MUSIC_VIDEO_TYPE_UGC"),
                {"playlistPanelVideoRenderer":{"isPlayable":false,"videoId":"gone","title":{"runs":[{"text":"Gone"}]}}},
                {"playlistPanelVideoWrapperRenderer":{
                    "primaryRenderer":half("vid4", "Four", "MUSIC_VIDEO_TYPE_OMV"),
                    "counterpart":[{}, {"counterpartRenderer":half("aud4", "Four", "MUSIC_VIDEO_TYPE_ATV")}]
                }},
            ] } } } } } },
        ] } } } } });
        let ids: Vec<String> = watch_queue(&answer).into_iter().map(|s| s.video_id).collect();
        assert_eq!(ids, ["aud1", "aud2", "ugc3", "aud4"]);
    }
    use crate::tests::fixture;

    fn json(name: &str) -> Value {
        serde_json::from_str(&fixture(name)).unwrap()
    }

    const HEADERS: &str = "/contents/twoColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents";
    const DAFT_PUNK: &str = "UCRr1xG_2WIDs18a6cIiCxeA";

    #[test]
    fn unrelated_actions_do_not_hide_the_account_or_playlist() {
        let shifted = |name| {
            let mut answer = json(name);
            let key = if name == "playlist_more" { "onResponseReceivedActions" } else { "actions" };
            answer[key].as_array_mut().unwrap().insert(0, serde_json::json!({"signalAction":{}}));
            answer
        };
        assert_eq!(account_name(&shifted("account_menu")).as_deref(), Some("Ann Example"));
        assert_eq!(channels(&shifted("accounts_list")).len(), 2);
        let expected = playlist_more(&json("playlist_more")).unwrap();
        assert_eq!(playlist_more(&shifted("playlist_more")).unwrap(), expected);
        let mut items = json("playlist_more")["onResponseReceivedActions"][0]["appendContinuationItemsAction"]["continuationItems"].take();
        items.as_array_mut().unwrap().push(serde_json::json!({"continuationItemRenderer":{"continuationEndpoint":{"commandExecutorCommand":{"commands":[
            {"continuationCommand":{"request":"OTHER","token":"wrong"}},
            {"continuationCommand":{"request":"CONTINUATION_REQUEST_TYPE_BROWSE","token":"NEXT"}}
        ]}}}}));
        let shelf = serde_json::json!({"continuationContents":{"musicPlaylistShelfContinuation":{"contents":items}}});
        assert_eq!(playlist_more(&shelf), Some((expected.0, Some("NEXT".into()))));
        assert_eq!(library_next(&shelf).as_deref(), Some("NEXT"));
    }

    #[test]
    fn loaded_tabs_can_follow_other_tabs_and_home_can_use_plain_shelves() {
        let shifted = |name, path: &str| {
            let mut answer = json(name);
            let tabs = answer.pointer_mut(path).unwrap().as_array_mut().unwrap();
            tabs.insert(0, serde_json::json!({"tabRenderer":{"title":"Other"}}));
            answer
        };
        let mut home = shifted("home", BROWSE_TABS);
        let list = home.pointer_mut(&format!("{BROWSE_TABS}/1/tabRenderer/content/sectionListRenderer/contents")).unwrap();
        let items = list[0]["musicCarouselShelfRenderer"]["contents"].take();
        list[0] = serde_json::json!({"musicShelfRenderer":{"title":{"simpleText":"Quick picks"}, "contents":items}});
        assert_eq!(feed(&home), feed(&json("home")));
        assert_eq!(search(&shifted("search_songs", SEARCH_TABS)), search(&json("search_songs")));
        assert_eq!(artist(&shifted("artist", BROWSE_TABS), "a"), artist(&json("artist"), "a"));
        assert_eq!(album(&shifted("album", RECORD_TABS), "b"), album(&json("album"), "b"));
        assert_eq!(library(&shifted("library_albums", BROWSE_TABS)), library(&json("library_albums")));
    }

    #[test]
    fn new_page_tokens_can_follow_an_unrelated_command() {
        let mut more = json("search_songs_more");
        more["continuationContents"]["musicShelfContinuation"]["continuations"] = serde_json::json!([
            {"reloadContinuationData":{"continuation":"other"}}, {"nextContinuationData":{"continuation":"next"}}
        ]);
        assert_eq!(search_more_next(&more).as_deref(), Some("next"));
        let mut home = json("home_more");
        let list = &mut home["continuationContents"]["sectionListContinuation"];
        list["contents"].as_array_mut().unwrap().push(serde_json::json!({
            "continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"more"}}}
        }));
        assert_eq!(feed(&home).1.as_deref(), Some("more"));
    }

    #[test]
    fn search_songs() {
        let found = search(&json("search_songs"));
        assert!(found.albums.is_empty() && found.artists.is_empty());
        let s = &found.songs[0];
        assert_eq!((s.video_id.as_str(), s.title.as_str(), s.artist.as_str()), ("0wTOi2TCSSk", "Robot Rock (Edit)", "Daft Punk"));
        assert_eq!(s.artists, [ArtistLink { id: DAFT_PUNK.into(), name: "Daft Punk".into() }]);
        assert_eq!(s.album, Some(AlbumLink { id: "MPREb_NP5KiWDRCje".into(), name: "Robot Rock (Edit)".into() }));
        assert_eq!(s.duration, 188);
        assert_eq!(s.thumbnail.as_deref(), Some("https://yt3.googleusercontent.com/UH71RzkuVtjABf5KsL72KN32LlWBidolaYW1Cyp2-7top8E1WsaiE7OvF3KPnRj08u44Z2_0Rpkty9CDng"));
        let albums: Vec<(&str, u32)> = found.songs.iter().map(|s| (s.album.as_ref().map_or("", |a| a.name.as_str()), s.duration)).collect();
        assert_eq!(albums, [("Robot Rock (Edit)", 188), ("Homework", 329), ("Homework", 317)]);
    }

    #[test]
    fn search_albums_and_artists() {
        let found = search(&json("search_albums"));
        assert!(found.songs.is_empty());
        let a = &found.albums[0];
        assert_eq!((a.id.as_str(), a.title.as_str(), a.artist.as_str(), a.year), ("MPREb_K8qWMWVqXGi", "Random Access Memories", "Daft Punk", 2013));
        assert_eq!((a.artists[0].id.as_str(), a.release_type.as_deref()), (DAFT_PUNK, Some("Album")));
        assert_eq!(found.albums[1].release_type.as_deref(), Some("Single"));
        assert_eq!(found.albums[1].artist, "Skathi");
        let found = search(&json("search_artists"));
        assert_eq!(found.artists.iter().map(|a| (a.id.as_str(), a.name.as_str())).collect::<Vec<_>>(), [(DAFT_PUNK, "Daft Punk"), ("UClYV6hHlupm_S_ObS1W-DYw", "The Weeknd"), ("UCJw8VyO6e3v6S0327AsgwcQ", "Pharrell")]);
        assert!(found.artists[0].thumbnail.is_some());
    }

    /// An unfiltered answer: the top result's songs are its artist's, no kind label is taken for a name,
    /// a profile is an artist, and podcasts and their episodes are dropped.
    /// A row of an unfiltered search is by the same artist whether or not it opens with its kind.
    #[test]
    fn a_video_row_without_its_kind_keeps_its_artist() {
        let row = |column: Value| {
            let item = serde_json::json!({ "playlistItemData": { "videoId": "v" }, "flexColumns": [
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Party" }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": column } } },
            ] });
            let Some(Item::Song(s)) = list_item(&item, true) else { panic!("a song") };
            (s.artist, s.artists.len(), s.duration)
        };
        let ada = serde_json::json!({ "text": "Ada", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCa", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_USER_CHANNEL" } } } } });
        let (dot, views, length) = (serde_json::json!({ "text": " • " }), serde_json::json!({ "text": "7M views" }), serde_json::json!({ "text": "3:48" }));
        assert_eq!(row(serde_json::json!([ada, dot, views, dot, length])), ("Ada".into(), 1, 228));
        assert_eq!(row(serde_json::json!([{ "text": "Video" }, dot, ada, dot, views, dot, length])), ("Ada".into(), 1, 228));
        assert_eq!(row(serde_json::json!([views, dot, length])), (String::new(), 0, 228), "no count is an artist");
    }

    #[test]
    fn search_every_kind() {
        let found = search(&json("search_all"));
        let songs: Vec<(&str, &str, &str, u32)> = found.songs.iter().map(|s| (s.title.as_str(), s.artist.as_str(), s.artists[0].id.as_str(), s.duration)).collect();
        assert_eq!(songs, [
            ("Fragments of Time (feat. Todd Edwards)", "Daft Punk", DAFT_PUNK, 280),
            ("Aerodynamic", "Daft Punk", DAFT_PUNK, 213),
            ("Technologic", "Daft Punk", DAFT_PUNK, 0),
            ("Daft Punk — Fresh (Extended)", "Endless Stream", "UCHZfDgh3RUXo8sgIbHQWeZw", 0),
        ]);
        let a = &found.albums[0];
        assert_eq!((a.title.as_str(), a.artist.as_str(), a.year, a.release_type.as_deref()), ("Random Access Memories", "Daft Punk", 2013, Some("Album")));
        assert_eq!(found.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Daft Punk", "The Weeknd", "dafter"]);
        let p = &found.playlists[0];
        assert_eq!((p.id.as_str(), p.title.as_str(), p.description.as_deref()), ("VLPLqP3lYoQXDt7bqs9876k5BLSeTihDiyCu", "Daft Punk Underrated Hit Songs", Some("TimeStats • 223 views")));
        assert_eq!(found.playlists.len(), 1);
    }

    /// A video as the top result is a song, by whoever its subtitle names after the kind.
    #[test]
    fn a_video_top_result() {
        let card = serde_json::json!({
            "title": { "runs": [{ "text": "late night set", "navigationEndpoint": { "watchEndpoint": { "videoId": "v1" } } }] },
            "subtitle": { "runs": [{ "text": "Video" }, { "text": " • " }, { "text": "jazz house studio" }, { "text": " • " }, { "text": "9.9M views" }, { "text": " • " }, { "text": "2:25:08" }] },
        });
        let [Item::Song(s)] = &top_result(&card)[..] else { panic!() };
        assert_eq!((s.video_id.as_str(), s.title.as_str(), s.artist.as_str(), s.duration), ("v1", "late night set", "jazz house studio", 8708));
    }

    #[test]
    fn detail_pages_read_the_accounts_bookmark_and_subscription() {
        let mut release = json("album_videos");
        let path = format!("{HEADERS}/0/musicResponsiveHeaderRenderer/buttons/0/toggleButtonRenderer/isToggled");
        assert!(!album(&release, "MPREb_x").saved);
        *release.pointer_mut(&path).unwrap() = Value::Bool(true);
        assert!(album(&release, "MPREb_x").saved);

        let mut channel = json("artist_channel");
        assert!(!artist(&channel, "UCtopic").subscribed);
        channel["header"]["musicVisualHeaderRenderer"]["subscriptionButton"]["subscribeButtonRenderer"]["subscribed"] = Value::Bool(true);
        assert!(artist(&channel, "UCtopic").subscribed);
    }

    /// Album tracks carry no album, thumbnail or year of their own: they take the album's.
    #[test]
    fn album_page() {
        let p = album(&json("album"), "MPREb_K8qWMWVqXGi");
        let a = &p.album;
        assert_eq!((a.title.as_str(), a.artist.as_str(), a.artists[0].id.as_str(), a.year), ("Random Access Memories", "Daft Punk", DAFT_PUNK, 2013));
        assert_eq!(a.release_type.as_deref(), Some("Album"));
        let t: Vec<(u32, &str, u32)> = p.songs.iter().map(|s| (s.track, s.title.as_str(), s.duration)).collect();
        assert_eq!(t, [(1, "Give Life Back to Music", 276), (2, "The Game of Love", 323), (3, "Giorgio by Moroder", 545)]);
        for s in &p.songs {
            assert_eq!((s.album.as_ref().map(|a| (a.id.as_str(), a.name.as_str())), s.year, s.artist.as_str()), (Some(("MPREb_K8qWMWVqXGi", "Random Access Memories")), 2013, "Daft Punk"));
            assert_eq!(s.thumbnail, a.thumbnail);
        }
        assert_eq!(p.songs[0].video_id, "IluRBvnYMoY");
    }

    /// A channel's page shows its first videos; its More asks for them all, and they list as songs by it.
    #[test]
    fn a_channel_lists_all_its_videos_through_its_more() {
        let page = json("artist_channel");
        let more = all_videos(&page).unwrap();
        assert_eq!(more["browseId"], "UCRv7T0DoP6Ndf469wcGiQNg");
        assert!(more["params"].as_str().is_some_and(|p| p.starts_with("6gPg")), "{more}");
        assert_eq!(all_videos(&json("artist")), None, "an artist with top songs");
        let artist = Artist { id: "UCRv7T0DoP6Ndf469wcGiQNg".into(), name: "jazz house".into(), thumbnail: None };
        let all = channel_videos(&json("artist_channel_videos"), &artist);
        assert_eq!(all.iter().map(|s| s.video_id.as_str()).collect::<Vec<_>>(), ["hE0h9PUcQ_s", "RzStn1l4iDw", "lXCi_kLIC5M", "lzPuJfnVQMI"]);
        assert!(all.iter().all(|s| s.artists.len() == 1 && s.artists[0].id == artist.id), "{:?}", all[0].artists);
    }

    /// A profile's channel has no top songs: its videos are its songs, by it.
    #[test]
    fn a_channel_page_shows_its_videos() {
        let p = artist(&json("artist_channel"), "UCRv7T0DoP6Ndf469wcGiQNg");
        assert!(p.albums.is_empty());
        assert!(p.artist.thumbnail.as_deref().is_some_and(|t| t.starts_with("https://yt3.googleusercontent.com/e0SKqnwy") && !t.contains('=')), "the avatar, not the banner: {:?}", p.artist.thumbnail);
        let mut bannerless = json("artist_channel");
        bannerless["header"]["musicVisualHeaderRenderer"].as_object_mut().unwrap().remove("thumbnail");
        assert_eq!(artist(&bannerless, "UCRv7T0DoP6Ndf469wcGiQNg").artist.thumbnail, p.artist.thumbnail, "a profile without a banner");
        assert_eq!(p.top_songs.iter().map(|s| s.video_id.as_str()).collect::<Vec<_>>(), ["hE0h9PUcQ_s", "RzStn1l4iDw", p.top_songs[2].video_id.as_str()]);
        assert!(p.top_songs.iter().all(|s| s.artists.len() == 1 && s.artists[0].id == "UCRv7T0DoP6Ndf469wcGiQNg" && s.artist == p.artist.name), "{:?}", p.top_songs[0]);
    }

    #[test]
    fn artist_page() {
        let p = artist(&json("artist"), DAFT_PUNK);
        assert_eq!(p.artist.name, "Daft Punk");
        assert_eq!(p.top_songs.len(), 3);
        assert!(p.top_songs.iter().all(|s| !s.video_id.is_empty() && !s.title.is_empty()));
        // Albums and singles, not the playlists it is featured on.
        assert_eq!(p.albums.len(), 6);
        assert!(p.albums.iter().all(|a| a.id.starts_with("MPREb_") && a.artist == "Daft Punk" && a.artists[0].id == DAFT_PUNK && a.year > 1990));
        assert_eq!(p.albums[0].title, "Random Access Memories (Drumless Edition)");
        assert_eq!(p.similar.len(), 3);
        assert!(p.similar.iter().all(|a| a.id.starts_with("UC") && a.id != DAFT_PUNK));
        assert!(p.description.as_deref().is_some_and(|b| b.starts_with("Daft Punk were a French electronic music duo")));
        assert!(p.artist.thumbnail.as_deref().is_some_and(|u| u.starts_with("https://lh3.googleusercontent.com/") && sized_host(u)));
    }

    #[test]
    fn explicit_songs_wear_the_badge() {
        let (more, _) = playlist_more(&json("playlist_more")).unwrap();
        assert!(more[0].explicit && more[1..].iter().all(|s| !s.explicit));
        let found = search(&json("search_typo_songs"));
        assert_eq!(found.songs.iter().filter(|s| s.explicit).count(), 2);
    }

    #[test]
    fn playlist_page() {
        let (p, _) = playlist(&json("playlist"), "VLOLAK5uy_lNVBcjNtiCwq-n95uoxJ-Gd4vsfMkyZNs");
        assert_eq!((p.playlist.title.as_str(), p.playlist.song_count), ("Top songs", Some(150)));
        let s = &p.songs[0];
        assert_eq!((s.title.as_str(), s.artist.as_str(), s.duration), ("Instant Crush (feat. Julian Casablancas)", "Daft Punk & Julian Casablancas", 338));
        assert_eq!(s.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Daft Punk", "Julian Casablancas"]);
        assert_eq!(s.album, Some(AlbumLink { id: "MPREb_K8qWMWVqXGi".into(), name: "Random Access Memories".into() }));
        assert_eq!(p.songs[1].artist, "Daft Punk, Pharrell Williams & Nile Rodgers");
        assert_eq!(p.songs.len(), 3);
        assert_eq!((s.set_video_id.as_deref(), &p.songs[1].set_video_id), (Some("56B44F6D10557CC6"), &None), "its place, where the playlist names one");
    }

    /// Someone's playlist says whether the account saved it, by its header's library button; the
    /// fixture's has none, as on the account's own.
    #[test]
    fn a_playlist_says_whether_it_is_saved() {
        assert_eq!(playlist(&json("playlist"), "VLx").0.saved, None);
        let mut v = json("playlist");
        let header = "/contents/twoColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/0/musicResponsiveHeaderRenderer";
        let button = |toggled| serde_json::json!([{ "toggleButtonRenderer": { "defaultIcon": { "iconType": "BOOKMARK_BORDER" }, "toggledIcon": { "iconType": "BOOKMARK" }, "isToggled": toggled } }]);
        v.pointer_mut(header).unwrap()["buttons"] = button(true);
        assert_eq!(playlist(&v, "VLx").0.saved, Some(true));
        v.pointer_mut(header).unwrap()["buttons"] = button(false);
        assert_eq!(playlist(&v, "VLx").0.saved, Some(false));
    }

    /// Someone's playlist counts its songs after its views, as tracks.
    #[test]
    fn a_playlist_counted_after_its_views() {
        let mut v = json("playlist");
        let header = "/contents/twoColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/0/musicResponsiveHeaderRenderer/secondSubtitle";
        *v.pointer_mut(header).unwrap() = serde_json::json!({ "runs": [{ "text": "9M views" }, { "text": " • " }, { "text": "1,248 tracks" }, { "text": " • " }, { "text": "19 hours" }] });
        assert_eq!(playlist(&v, "VLx").0.playlist.song_count, Some(1248));
    }

    /// One of the account's own playlists keeps its header inside the one its page edits it with.
    #[test]
    fn an_own_playlist_is_titled() {
        let mut v = json("playlist");
        assert!(!playlist(&v, "VLx").0.playlist.own);
        let sections = v.pointer_mut(HEADERS).unwrap();
        let header = sections[0]["musicResponsiveHeaderRenderer"].take();
        sections[0] = serde_json::json!({ "musicEditablePlaylistDetailHeaderRenderer": { "header": { "musicResponsiveHeaderRenderer": header } } });
        let own = playlist(&v, "VLx").0.playlist;
        assert_eq!((own.title.as_str(), own.own), ("Top songs", true));
    }

    #[test]
    fn durations_years_and_thumbnails() {
        assert_eq!(seconds("3:08"), Some(188));
        assert_eq!(seconds("1:02:03"), Some(3723));
        for not in ["98M plays", "3:", ":08", "1:2:3:4", "2013"] {
            assert_eq!(seconds(not), None, "{not}");
        }
        assert_eq!((year("2013"), year("13 songs"), year("20134")), (Some(2013), None, None));
        assert_eq!(["150 songs", "1 track", "1,204 tracks", "Daft Punk", "2013", "songs"].map(song_count), [Some(150), Some(1), Some(1204), None, None, None]);
        let t = serde_json::json!({ "thumbnails": [{ "url": "https://i.ytimg.com/vi/x/hq720.jpg" }] });
        assert_eq!(thumbnail(&t).as_deref(), Some("https://i.ytimg.com/vi/x/hq720.jpg"));
        assert_eq!(thumbnail_url("https://i.ytimg.com/vi/x/hq720.jpg", 320), "https://i.ytimg.com/vi/x/hq720.jpg");
        assert_eq!(thumbnail_url("https://yt3.googleusercontent.com/abc", 320), "https://yt3.googleusercontent.com/abc=w320-h320-p-l90-rj", "cropped to the square");
    }

    /// The home feed's shelves: songs from list items, playlists and albums from cards, and the
    /// continuation of the page after.
    #[test]
    fn home_feed() {
        let mut home = json("home");
        assert!(home_filters(&home).is_empty());
        let chip = |name, selected| serde_json::json!({"chipCloudChipRenderer": {
            "text": {"simpleText": name}, "isSelected": selected,
            "navigationEndpoint": {"browseEndpoint": {"browseId": "FEmusic_home", "params": "abc%3D"}}
        }});
        home["contents"]["singleColumnBrowseResultsRenderer"]["tabs"][0]["tabRenderer"]["content"]["sectionListRenderer"]["header"] =
            serde_json::json!({"chipCloudRenderer": {"chips": [chip("All", true), chip("Focus", false), {}]}});
        assert_eq!(home_filters(&home), [("abc%3D".into(), "Focus".into())]);
        let (shelves, next) = feed(&home);
        assert_eq!(next.as_deref(), Some("FIXTURE_CONTINUATION"));
        assert_eq!(shelves.iter().map(|s| (s.title.as_str(), s.items.len())).collect::<Vec<_>>(), [("Quick picks", 3), ("All hits", 2)]);
        let Item::Song(s) = &shelves[0].items[0] else { panic!() };
        assert_eq!((s.video_id.as_str(), s.artist.as_str(), s.artists[0].id.as_str()), ("hHZ4ej144rc", "Vito Bambino", "UC2goE-vgYa9vhMss8WlOm3w"));
        assert_eq!(s.album.as_ref().map(|a| a.id.as_str()), Some("MPREb_belO7bZVmAt"));
        let Item::Playlist(p) = &shelves[1].items[0] else { panic!() };
        assert_eq!((p.id.as_str(), p.title.as_str()), ("VLRDCLAK5uy_nHSqCJjDrW9HBhCNdF6tWPdnOMngOv0wA", "Pop Gold"));
        assert!(p.description.as_deref().is_some_and(|d| d.starts_with("Ed Sheeran, Alicia Keys")));
        assert!(p.thumbnail.as_deref().is_some_and(sized_host));
        let (more, next) = feed(&json("home_more"));
        assert_eq!(next, None);
        let releases = more.iter().find(|s| s.title == "New releases").unwrap();
        assert!(releases.items.iter().all(|i| matches!(i, Item::Album(a) if a.id.starts_with("MPREb_") && !a.title.is_empty())));
    }

    /// Signed-in answers name the account; a visitor's answer says it is no one's.
    #[test]
    fn account_and_visitor_answers() {
        assert_eq!(account_name(&json("account_menu")).as_deref(), Some("Ann Example"));
        assert!(logged_out(&json("signed_out")));
        assert!(!logged_out(&json("library_albums")));
        assert!(!logged_out(&json("album")), "an answer that does not say");
    }

    /// An item without columns or link is dropped; the rest of the page stays.
    #[test]
    fn a_broken_item_drops_alone() {
        let mut v = json("search_songs");
        let shelf = v.pointer_mut("/contents/tabbedSearchResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/1/musicShelfRenderer/contents").unwrap();
        shelf.as_array_mut().unwrap()[0] = serde_json::json!({ "musicResponsiveListItemRenderer": { "flexColumns": [] } });
        assert_eq!(search(&v).songs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Da Funk", "Alive"]);
    }

    /// A live video's row (search's badge), card (a subtitle badge) and queue entry are live; others not.
    #[test]
    fn live_streams_are_marked() {
        let mut v = json("search_songs");
        let shelf = v.pointer_mut("/contents/tabbedSearchResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents/1/musicShelfRenderer/contents/0/musicResponsiveListItemRenderer").unwrap();
        shelf["badges"] = serde_json::json!([{ "liveBadgeRenderer": { "label": "LIVE" } }]);
        assert_eq!(search(&v).songs.iter().map(|s| s.live).collect::<Vec<_>>(), [true, false, false]);
        let card = serde_json::json!({
            "title": { "runs": [{ "text": "lofi radio" }] },
            "subtitleBadges": [{ "liveBadgeRenderer": {} }],
            "navigationEndpoint": { "watchEndpoint": { "videoId": "v1" } },
        });
        assert!(matches!(super::card(&card), Some(Item::Song(Song { live: true, .. }))));
        let entry = serde_json::json!({ "title": { "runs": [{ "text": "lofi radio" }] }, "videoId": "v1", "badges": [{ "liveBadge": {} }] });
        assert!(panel_video(&entry).is_some_and(|s| s.live && s.duration == 0));
    }
}
