# innertube-music

YouTube Music over InnerTube, in Rust, without a JavaScript engine:

- search, albums, artists, playlists, Home and related-track radio through the `WEB_REMIX` client (music.youtube.com);
- audio streams through the visionOS client, whose URLs need no signature deciphering, n-transform or PO token.

The crate does no I/O. It builds requests and parses answers into plain records (`Song`, `Album`,
`Artist`, `Playlist`, `Stream`) that keep YouTube's own ids. You bring the HTTP client by implementing
the `Http` trait, on any async runtime; its only dependency is `serde_json`. Some calls ask several
requests side by side (a search asks four, an artist page its shelves of releases), so a blocking
client behind ready futures sends them one after another: a search then takes as long as its four
requests together, not as long as the slowest.

Use `artist_header` for a name and picture. It takes one request, even for a channel with hundreds of
videos. Use `artist` for the full page. Use `artist_with_channel` to look for the artist's channel
while the release lists load. YouTube identifies some artists' official channels directly.
For a separate profile, the full release list helps verify the match. If your client asks for the
header and releases separately, pair `artist_summary` with `artist_releases`. The latter skips
durations for top songs that the album listing won't show.

Use `search_progressive` to show matches from suggestions while the full search runs.
If the preview shows one artist whose name matches the query exactly, the client also starts
loading that artist's page and releases. The full search never waits for the preview.
The artist page reuses track lengths and album links from search results with the same video IDs.

Use `search_listing` to load missing artist pictures on demand with `artist_header`.
For songs and playlists, `search_tracks` skips the album
search and extra picture requests. It keeps the same song order and artist credits as `search`.

YouTube sometimes lists a music video on an album. The client uses the track credits to find
the album recording. If the credits omit the recording, the client checks the album's playlist.

YouTube Music can keep one person on two pages: an artist's, with the releases, and a channel of the
same name, with the videos. A channel counts as the artist's own only when one of its videos is titled
with one of the artist's releases (`link`). A search lists the artist alone; `channel_of` gives an
artist's own channel with its videos credited to the artist, and `artist_of` goes the other way. A
channel's page lists all its videos: YouTube Music's newest 180, then youtube.com's older ones.

A playlist comes a hundred songs per request, one page after another. `playlist_in_parts` hands over the
playlist as far as it came before each next page is asked, so a long playlist can be shown at once and
grow as its pages come.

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

One `InnerTube` value per session: it learns YouTube's visitor id from the first answer and sends it
with every later request (music videos refuse to play without one). Keep `take_new_visitor()` and give
it back with `set_visitor` in the next session: a new visitor is served a different Home.

Use `InnerTube::song` for a single track's metadata. It requests one video and falls back to the
radio queue if the song is missing. Use `InnerTube::radio` for the whole queue. Both return metadata.
Call `player` for a track only when the user asks to play or download it.

`Stream::format` is the pick (Opus 160 kbps where there is one); `Stream::formats` lists every plain
audio format of the video, for a player that cannot play Opus in WebM (AAC in MP4 is itag 140).

Stream URLs are bound to the requesting IP address and expire after `Stream::expires_in`. Ask for at
most `PART` (10 MiB) per request, with a `Range` header that has an end: YouTube sends a longer range, or
one without an end, at about the speed it plays. A requester that must ask for the whole file at once can
put the range in the URL (`&range=0-{length - 1}`), which comes at full speed up to about 50 MB.

## Signing in

`InnerTube::set_cookies` signs a session in with a browser session's cookies (`auth::Cookies::parse`
reads a `Cookie` header or a cookies.txt). Signed-in requests to music.youtube.com carry them with a
`SAPISIDHASH` authorization; the stream client never does. Then `home` is the account's own,
and `library_playlists`, `library_albums`, `library_artists`, `library_songs`, `liked_songs` and `like`
work, and so do the account's playlists: `create_playlist`, `add_to_playlist`, `remove_from_playlist`
(a song read from that playlist names its place in it), `rename_playlist` and `delete_playlist`.

A Google account can have more than one channel, each with its own library. `channels` lists them
(youtube.com's channel switcher), and `set_channel` with one's `page_id` serves the session's
music.youtube.com requests as that channel; `None`, or the account's own channel (which has no page id),
serves its own.

Google rotates such a session's cookies, and stops honoring one nobody rotates. To stay signed in:

- call `rotate` before a call when `auth::rotation_due(last_rotated, now)` (every
  `auth::ROTATE_EVERY`, 10 minutes, while in use);
- after every call, store `take_changed()` when it returns new cookies (they come in rotations' and
  answers' `Set-Cookie`, so your `Http` should fill `Response::set_cookies`);
- treat only `Error::SignedOut` as the end of the session. A refused answer is retried once after a
  rotation inside the crate. Refused again after a rotation Google accepted, the call is `SignedOut`,
  and `cookies()` still holds the rotated cookies, to keep for a later look. When the cookies could not
  be rotated (too soon, or an error status) it is `Error::Refused` and the session stands; network errors
  leave it as it was too.

The cookies should come from a private window that is closed right after: a browser that keeps the
session open keeps rotating it, and its copy and yours undo each other. An app can sign in in a web
view of its own instead: open `auth::SIGN_IN_PAGE`, read the view's cookies for each page it shows
until `auth::signed_in_at(address, cookies)`, take them, and clear the view's cookies and storage.

## Status

Best effort. This is not an official API; YouTube changes either client without notice, and unofficial
clients are against YouTube's terms of service. Age-restricted videos do not play through visionOS, signed in or not: it refuses signed-in requests,
and the clients that take them serve ciphered URLs that only YouTube's JavaScript can open.

## Tests

`cargo test`. The fixtures in `tests/fixtures` are trimmed real answers, with tracking, session data,
visitor ids and addresses removed or replaced. The `fixtures` feature exposes their folder as
`innertube_music::FIXTURES`, for a dependent's own tests.

`cargo run --example live -- search <query>` (or `artist <UC...>`, `album <MPREb_...>`, `home`) asks
the real YouTube Music, signed out, and prints what the parsers make of today's answers.

## License

MIT
