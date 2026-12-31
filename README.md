# innertube-music

A Rust client for YouTube Music over InnerTube. Search, albums, artists, playlists, Home and radio
use the `WEB_REMIX` client (music.youtube.com). Standard playback uses the visionOS client and needs
no JavaScript. [Premium audio](#premium-audio) is optional.

The crate does no I/O. It builds requests and parses answers into plain records (`Song`, `Album`,
`Artist`, `Playlist`, `Stream`) that keep YouTube's own ids. You bring the HTTP client by implementing
the `Http` trait on any async runtime. Some calls send several requests in parallel.
For example, a search sends four. A blocking client behind ready futures sends them one at a time.

Use `artist_header` for a name and picture. It takes one request, even for a channel with hundreds of
videos. Use `artist` for the full page. Use `artist_with_channel` to look for the artist's channel
while the release lists load. YouTube identifies some artists' official channels directly.
For a separate profile, the full release list helps verify the match. If your client asks for the
header and releases separately, pair `artist_summary` with `artist_releases`. The latter skips
durations for top songs that the album listing won't show.

An artist's `top_songs` are the songs behind the page's **Show all**, up to about 150. To show
the first releases and songs while the rest load, ask for `artist_overview`, then `artist_in_parts`.
The overview takes one request and already has the description and similar artists.

Use `search_progressive` to show matches from suggestions while the full search runs.
If the preview shows one artist whose name matches the query exactly, the client also starts
loading that artist's page, releases and songs. The full search never waits for the preview, and
what came by then is not asked again when the page is opened.
The artist page reuses track lengths and album links from search results with the same video IDs.

Use `search_listing` to load missing artist pictures on demand with `artist_header`.
A search lists what answers its words, whatever their order: the song itself, other takes on it, more by the
artist it names (`relevance`). Other rows YouTube adds are left out, unless no song answers at all.
An album's name brings up its tracks, and a song no search lists is looked for on its artist's page.
Use `find_tracks` to look up many songs by artist and title: one request each while YouTube Music knows the
song. YouTube refuses an address for a while (403) after a few thousand requests in a few minutes.
Searches are sent in a visitor's session, opened before the first one, so pass on every answer's
`Set-Cookie` values. A refused search is asked again in a new session, then through the account.
For songs and playlists, `search_tracks` skips the album
search and extra picture requests. It keeps the same song order and artist credits as `search`.
Signed in, a search still lists what a visitor is given, because YouTube leaves some songs out of an account's
answer. The account's own answer, asked alongside, marks the songs it liked.

YouTube sometimes lists a music video on an album. The client uses the track credits to find
the album recording. If the credits omit the recording, the client checks the album's playlist.

YouTube Music can keep one person on two pages: an artist's, with the releases, and a channel of the
same name, with the videos. A channel counts as the artist's own only when one of its videos is titled
with one of the artist's releases (`link`). A search lists the artist alone. `channel_of` gives an
artist's own channel with its videos credited to the artist, and `artist_of` goes the other way. A
channel's page lists all its videos: YouTube Music's newest 180, then youtube.com's older ones.

Use `home_feed(&http, None, None)` for Home shelves and the available `(params, label)` filters.
Pass a filter's parameters unchanged as the last argument to request its recommendations.

Use `home_in(&http, Some("JP"))` to request recommendations for Japan on every page of Home.
YouTube Music can still include local picks. To use the same country for `home`, searches and search
suggestions, create the client with `InnerTube::with_country("JP")`. With `InnerTube::default()`,
YouTube chooses the country. Playback uses the same requests either way.

YouTube Music returns up to 100 songs per playlist page. Use `playlist_in_parts` to show the songs
as each page arrives.

```rust
use innertube_music::{Http, InnerTube, Request, Response};

struct MyHttp;

impl Http for MyHttp {
    type Error = String;

    fn send(&self, r: Request) -> impl std::future::Future<Output = Result<Response, String>> + Send {
        async move {
            // POST `r.body` as application/json with `r.headers` when it is set, GET otherwise;
            // return the status and the whole body, error statuses included.
            todo!()
        }
    }
}

async fn play(yt: &InnerTube) -> Result<String, innertube_music::Error<String>> {
    let found = yt.search(&MyHttp, "daft punk one more time").await?;
    let song = found.songs.first().ok_or(innertube_music::Error::Parse("nothing found".into()))?;
    let stream = yt.player(&MyHttp, &song.video_id).await?;
    Ok(stream.format.url) // asked for in ranges of at most `PART` bytes
}
```

Use one `InnerTube` value per session. It learns the visitor ID from the first response and sends it
with later requests. Music videos need that ID. Save the ID from `take_new_visitor()` and restore it
with `set_visitor` next session to keep the same Home recommendations.

Use `InnerTube::song` for a single track's metadata. It requests one video and falls back to the
radio queue if the song is missing. Use `InnerTube::radio` for the whole queue. Both return metadata.
Call `player` for a track only when the user asks to play or download it.

The standard player prefers Opus 160 kbps in WebM. `Stream::format` holds the selected format.
If your player needs AAC in MP4, look for itag 140 in `Stream::formats`.

Stream URLs work only from the requesting IP address and expire after `Stream::expires_in`.
Use a `Range` header with an end and request at most `PART` (10 MiB) at a time.
YouTube sends longer or open-ended ranges at about playback speed. For a single request, put
`&range=0-{length - 1}` in the URL. This works at full speed up to about 50 MB.

## Premium audio

Enable the `premium` Cargo feature to try higher quality audio for a signed-in account.
Create a resolver with `Premium::default()` and keep it for the session. Use
`premium.player(&yt, &http, video_id).await` to resolve each song.

YouTube Music decides which formats the account can play for each song. The resolver prefers Opus
(itag 774), then AAC (141). If YouTube offers neither, the resolver uses a direct Opus 251 URL
from the same response when available. Otherwise it asks the standard player. If the media server
refuses a URL after resolution, pass the failed stream to
`premium.fallback(&yt, &http, video_id, stream).await` for the next available format.
The resolver waits for an Opus refusal before running JavaScript for an AAC backup.

To add a listen to the account's history, call `yt.report_play(&http, video_id).await` after playback.
The session keeps the reporting addresses for the two most recent songs until use or expiry.
Resolving a URL alone never adds a listen.

Signed-out listeners and Premium Lite channels go straight to visionOS, unless it is blocked (see below). The resolver reads the plan
from `yt.channels(&http).await`. If the session has no channel list yet, the resolver checks once
before the first signed-in playback. Listing channels again refreshes the plan, including after an upgrade.

For other plans, including unknown ones, the resolver asks YouTube Music about each song.
When the resolver needs the standard player, the extra request costs one round trip.

YouTube can take the standard player for a bot ("Sign in to confirm you're not a bot"). A signed-in
session then plays through its own account on every plan, Premium Lite included, and leaves the
standard player alone for an hour. This path does not pause after a refused URL.

Without Premium, YouTube Music serves only about the first minute of each song this way. The resolver
also asks YouTube's television player, whose URL has the whole song but opens a few seconds later:

- `Stream::opens_in` says how long `Stream::format`'s URL stays closed. It answers 403 until then.
- `Stream::start`, when present, is a URL for the first `length` bytes of the same file that opens at once.
  Play those bytes from it, then go on from `Stream::format`'s URL.

Some videos are "not available" to the standard player only. A signed-in session plays each of them
through its account too, and the next song asks the standard player first again.

If your player needs AAC in MP4, create the resolver with `Premium::aac()`. It plays standard audio, with
itag 140 in `Stream::formats`, and asks the account only when YouTube refuses the standard player.

The first URL that needs JavaScript triggers a player download. QuickJS runs only during URL resolution.
Later songs reuse the same functions without checking the player version. To keep them across restarts,
save the timestamp and source from `cached_player()` in a trusted local cache. Restore them with
`Premium::from_cache(timestamp, source)`. Delete the entry when `cached_player()` returns `None`.

A broken script or a refusal of the last Premium URL clears the cache and pauses Premium requests
for 15 minutes. A rate limit on the Music player pauses those requests for the same time and preserves
the cache. Playback uses visionOS during the pause.

## Signing in

`InnerTube::set_cookies` signs a session in with a browser session's cookies (`auth::Cookies::parse`
reads a `Cookie` header or a cookies.txt). Signed-in requests to music.youtube.com carry them with a
`SAPISIDHASH` authorization. The visionOS client always plays signed out.

After sign-in, `home` returns the account's feed. You can use `library_playlists`, `library_albums`,
`library_artists`, `library_songs` and `liked_songs`. Use `favorites` to fetch liked songs, saved albums
and subscribed artists together. Pass a video ID to `like`, an album browse ID to `save_album` or an
artist browse ID to `subscribe`. Pass `false` to undo the action. To edit playlists, use `create_playlist`,
`add_to_playlist`, `remove_from_playlist`, `rename_playlist` and `delete_playlist`. A song read from a
playlist names its place in it.

Each channel on a Google account has its own library. Use `channels` to list them.
Pass the channel's `page_id` to `set_channel` to use that library. Pass `None` for the account's own channel.

Google rotates cookies during a session. To stay signed in, keep the session up to date.

- Before each call, run `rotate` if `auth::rotation_due(last_rotated, now)` returns true.
  The interval is `auth::ROTATE_EVERY` (10 minutes) while in use.
- Fill `Response::set_cookies` from the response's `Set-Cookie` headers. After every call, save
  any cookies that `take_changed()` returns.
- Only `Error::SignedOut` ends the session. The crate retries a refused account request once after a successful
  rotation. If YouTube refuses it again, `cookies()` still holds the rotated cookies.
  A failed or early rotation can return `Error::Refused`. That error and network errors leave the session intact.

Close the private browser window after sign-in. An open browser can rotate the same cookies and invalidate
the app's copy. In an app web view, open `auth::SIGN_IN_PAGE` and check `auth::signed_in_at(address, cookies)`
on each page. When it returns true, save the cookies and clear the web view's cookies and storage.

## Status

YouTube can change these unofficial clients at any time. Unofficial clients are against YouTube's
terms of service. The visionOS client cannot play age-restricted videos.

## Tests

Run `cargo test` for the default build and `cargo test --features premium` to include Premium playback.
The fixtures in `tests/fixtures` are trimmed real answers, with tracking, session data,
visitor ids and addresses removed or replaced. The `fixtures` feature exposes their folder as
`innertube_music::FIXTURES`, for a dependent's own tests.

`cargo run --example live -- search <query>` (or `artist <UC...>`, `album <MPREb_...>`, `home`) asks
the real YouTube Music, signed out, and prints what the parsers make of today's answers.

## License

MIT
