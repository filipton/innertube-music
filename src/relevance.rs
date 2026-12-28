//! Which of an answer's rows are what was searched for. YouTube pads an answer with songs that only
//! sound like the query, or takes a rare name for a common one ("Teset" for "Reset"), and says neither.

use std::collections::HashSet;

use crate::{Album, Artist, Playlist, Song};

/// Words that say how a song is wanted, not which.
const FILLERS: [&str; 15] = ["a", "and", "audio", "by", "feat", "featuring", "ft", "hd", "hq", "lyric", "lyrics", "official", "the", "video", "x"];

/// Words in a title's additions that make it another take on the song.
const TAKES: [&str; 18] = ["8d", "acapella", "acoustic", "bootleg", "cover", "demo", "instrumental", "karaoke", "live", "mashup", "nightcore", "remix", "reverb", "rework", "slowed", "sped", "tribute", "vip"];

/// Words in a title's additions that make it someone else's copy of the song.
const COPIES: [&str; 7] = ["cover", "famous", "karaoke", "originally", "parody", "style", "tribute"];

/// Fewer songs than this holding a query's words are no list of their own.
const FEW: usize = 5;

/// How far apart two lengths of one recording may be, in seconds.
const SAME_LENGTH_S: u32 = 2;

/// A word shorter than this stands for itself alone: "le" is not the start of "LenDawgg".
const PREFIX: usize = 3;

/// The longest artist name, in words, looked for within a query.
const NAME: usize = 3;

/// A search's words, compared without case, accents and apostrophes.
pub(crate) struct Query {
    words: Vec<String>,
    /// A letter or two of a word may differ.
    loose: bool,
}

/// What the songs that answer a search say of its albums, artists and playlists.
pub(crate) struct Answered {
    query: Query,
    /// The words of each artist the query names.
    named: Vec<Vec<String>>,
    /// Their ids, and those of everyone else on the songs.
    named_ids: HashSet<String>,
    artist_ids: HashSet<String>,
    /// Of these, the first song's.
    leading_ids: HashSet<String>,
    album_ids: HashSet<String>,
}

/// What to ask YouTube for `query`: "(Original Mix)", as shops name a song, is not in most of its titles and
/// brings up other songs called so.
pub(crate) fn asked(query: &str) -> String {
    let lower = query.to_ascii_lowercase();
    let Some(at) = lower.find("original mix") else { return query.to_string() };
    let rest = format!("{} {}", query[..at].trim_end_matches(['(', '[', '-', ' ']), query[at + "original mix".len()..].trim_start_matches([')', ']', ' ']));
    if words(&rest).is_empty() { query.to_string() } else { rest.trim().to_string() }
}

/// `query` with its last word first, and with its last two: most write an artist after the title, and most
/// artists have a name that short. None for a single word.
pub(crate) fn turned(query: &str) -> Vec<String> {
    let words: Vec<&str> = query.split_whitespace().filter(|w| w.contains(char::is_alphanumeric)).collect();
    (1..words.len().min(3)).map(|n| words.len() - n).map(|at| [&words[at..], &words[..at]].concat().join(" ")).collect()
}

/// The artist and the title `query` may be made of, whichever comes first, the longest names first.
pub(crate) fn split(query: &str) -> Vec<(String, String)> {
    let words: Vec<&str> = query.split_whitespace().filter(|w| w.contains(char::is_alphanumeric)).collect();
    let mut splits = Vec::new();
    for n in (1..=NAME.min(words.len().saturating_sub(1))).rev() {
        for (name, title) in [words.split_at(n), { let (title, name) = words.split_at(words.len() - n); (name, title) }] {
            let split = (name.join(" "), title.join(" "));
            if [name, title].iter().all(|part| tells(part)) && !splits.contains(&split) {
                splits.push(split);
            }
        }
    }
    splits
}

/// Whether the words say more than how a song is wanted.
fn tells(part: &[&str]) -> bool {
    part.iter().flat_map(|w| words(w)).any(|w| !FILLERS.contains(&w.as_str()))
}

impl Query {
    pub fn new(query: &str) -> Self {
        let all = words(&asked(query));
        let telling: Vec<String> = all.iter().filter(|w| !FILLERS.contains(&w.as_str())).cloned().collect();
        Query { words: if telling.is_empty() { all } else { telling }, loose: false }
    }

    /// Whether every word is in the song's title or artists.
    pub fn answered_by(&self, s: &Song) -> bool {
        self.within(&words(&format!("{} {}", s.title, s.artist)))
    }

    /// Whether the song answers and is no upload that happens to hold the words ("Jay X Type Beat - Something
    /// Good" for Beat X's "Something Good").
    pub fn surely(&self, s: &Song) -> bool {
        self.answered_by(s) && (!s.video || self.says(&words(&s.artist)))
    }

    /// Whether the song answers, give or take a letter or two a word.
    pub fn nearly(&self, s: &Song) -> bool {
        Query { words: self.words.clone(), loose: true }.answered_by(s)
    }

    /// [`Query::answered_by`], but for someone else's copy: "Numb (Linkin Park Cover)" is not Linkin Park's.
    pub fn names(&self, s: &Song) -> bool {
        self.answered_by(s) && !self.copy(&s.title)
    }

    /// Whether every word is in `title`.
    pub fn titles(&self, title: &str) -> bool {
        self.within(&words(title))
    }

    fn within(&self, text: &[String]) -> bool {
        !self.words.is_empty() && self.words.iter().all(|q| text.iter().any(|w| self.same(q, w)))
    }

    /// Whether `w` is, or starts with, the query's word `q`, the last of which may be half typed; scripts without spaces run words together.
    fn same(&self, q: &str, w: &str) -> bool {
        w == q || (w.starts_with(q) && (q.chars().count() >= PREFIX || self.words.last().is_some_and(|last| last == q))) || (!q.is_ascii() && w.contains(q)) || (self.loose && q.chars().count() > 3 && crate::close(q, w))
    }

    /// Whether the query says all of `name`'s words.
    fn says(&self, name: &[String]) -> bool {
        let telling: Vec<&String> = name.iter().filter(|w| !FILLERS.contains(&w.as_str())).collect();
        // A letter or two are the start of too many names.
        let half = |q: &str| telling.len() > 1 || q.chars().count() >= PREFIX;
        !telling.is_empty() && telling.iter().all(|w| self.words.iter().any(|q| q == *w || (half(q) && self.same(q, w))))
    }

    /// Whether the title says it is someone else's copy, unasked for.
    fn copy(&self, title: &str) -> bool {
        let added = words(&parted(title).1);
        added.iter().any(|w| COPIES.contains(&w.as_str())) && !self.words.iter().any(|w| COPIES.contains(&w.as_str()))
    }

    /// Whether the title is another take than the query asks for: a remix, a live recording.
    fn another_take(&self, title: &str) -> bool {
        let added = words(&parted(title).1);
        added.iter().any(|w| TAKES.contains(&w.as_str())) && !added.iter().any(|w| self.words.contains(w))
    }

    /// The album the query names, of YouTube's best `albums`, when its artist has no song called so: its songs
    /// answer as well as someone's song called like it.
    pub fn album_meant<'a>(&self, songs: &[Song], albums: &'a [Album]) -> Option<&'a Album> {
        let named = albums.iter().find(|a| self.says(&words(&parted(&a.title).0)) && self.within(&words(&format!("{} {}", a.title, a.artist))))?;
        let titled = songs.iter().any(|s| self.answered_by(s) && s.artists.iter().any(|by| named.artists.iter().any(|a| a.id == by.id)));
        (!titled).then_some(named)
    }

    /// The songs that answer the query first: by title and artist, the song itself before other takes on
    /// it, YouTube Music's before videos and uploads; then those on an album it names, then more by the
    /// artist it names. The others go, and so do repeats of one recording. When no song answers (a mood, a
    /// line of the lyrics), all stay as YouTube has them, videos last. `albums` are the unfiltered answer's.
    pub fn arrange(mut self, songs: &mut Vec<Song>, albums: &[Album]) -> Option<Answered> {
        // An album counts when the query says its name: a long one can hold any words.
        let meant = self.album_meant(songs, albums);
        let on_meant = |s: &Song| meant.is_some_and(|m| s.artists.iter().any(|by| m.artists.iter().any(|a| a.id == by.id))
            // The unfiltered rows do not say theirs.
            && s.album.as_ref().is_none_or(|a| words(&parted(&a.name).0) == words(&parted(&m.title).0)));
        let answers = |q: &Query, s: &Song| q.answered_by(s) || on_meant(s) || s.album.as_ref().is_some_and(|a| q.says(&words(&parted(&a.name).0)) && q.within(&words(&format!("{} {} {}", s.title, s.artist, a.name))));
        if !songs.iter().any(|s| answers(&self, s)) {
            self.loose = true;
            if !songs.iter().any(|s| answers(&self, s)) {
                songs.sort_by_key(|s| s.video);
                return None;
            }
        }
        let (mut named, mut named_ids, mut artist_ids) = (Vec::new(), HashSet::new(), HashSet::new());
        for a in songs.iter().filter(|s| answers(&self, s)).flat_map(|s| &s.artists) {
            let name = words(&a.name);
            if self.says(&name) {
                named_ids.insert(a.id.clone());
                if !named.contains(&name) {
                    named.push(name);
                }
            }
            artist_ids.insert(a.id.clone());
        }
        // A word that is one artist's name and many songs' title ("Sleepless") names no artist.
        let own_id = |s: &Song| s.artists.iter().any(|a| named_ids.contains(&a.id));
        let (own_songs, others): (Vec<&Song>, Vec<&Song>) = songs.iter().filter(|s| !s.video && self.answered_by(s) && !self.copy(&s.title)).partition(|s| own_id(s));
        if own_songs.len() < others.len() {
            named.clear();
            named_ids.clear();
        }
        // The artist of the album that is asked for is asked for too.
        if let Some(album) = meant {
            named.push(words(&album.artist));
            named_ids.extend(album.artists.iter().map(|a| a.id.clone()));
        }
        // Many words that few titles hold, with no artist or version among them, may be a mood: the rest stays too.
        let version = self.words.iter().any(|w| TAKES.contains(&w.as_str()) || COPIES.contains(&w.as_str()));
        let mood = named.is_empty() && meant.is_none() && !version && self.words.len() > 2 && songs.iter().filter(|s| self.answered_by(s)).count() < FEW;
        // The artist's own song is there: a fan's upload of it, a karaoke version or a tribute is not wanted too.
        let own = |s: &Song| s.artists.iter().any(|a| named_ids.contains(&a.id)) || (s.artists.is_empty() && self.says(&words(&s.artist)));
        let whole = songs.iter().any(|s| !s.video && own(s) && self.answered_by(s));
        let place = |s: &Song| match () {
            _ if whole && !own(s) && (s.video || !self.answered_by(s) || self.copy(&s.title)) => (4, false, s.video),
            _ if on_meant(s) => (0, false, s.video),
            _ if self.answered_by(s) => (u8::from(self.another_take(&s.title)), !own(s), s.video),
            _ if answers(&self, s) => (2, !own(s), s.video),
            _ if own(s) => (3, false, s.video),
            _ => (4, false, s.video),
        };
        songs.sort_by_cached_key(place);
        songs.retain(|s| mood || place(s).0 < 4);
        let mut kept: Vec<Song> = Vec::with_capacity(songs.len());
        for s in songs.drain(..) {
            let again = |k: &Song| {
                k.duration > 0 && s.duration > 0 && k.duration.abs_diff(s.duration) <= SAME_LENGTH_S && k.video == s.video && k.explicit == s.explicit
                    && words(&k.title) == words(&s.title) && words(&k.artist) == words(&s.artist)
            };
            if !kept.iter().any(again) {
                kept.push(s);
            }
        }
        *songs = kept;
        if mood {
            return None;
        }
        let album_ids = songs.iter().filter(|s| answers(&self, s)).filter_map(|s| s.album.as_ref()).map(|a| a.id.clone()).collect();
        let leading_ids = songs.first().into_iter().flat_map(|s| &s.artists).map(|a| a.id.clone()).collect();
        Some(Answered { query: self, named, named_ids, artist_ids, leading_ids, album_ids })
    }
}

impl Answered {
    /// The albums that answer the query or have a song that does, then the named artist's others.
    pub fn albums(&self, albums: &mut Vec<Album>) {
        let own = |a: &Album| a.artists.iter().any(|a| self.named_ids.contains(&a.id));
        // Beside the artist's own, another's called after them is a tribute.
        let any_own = albums.iter().any(own);
        let place = |a: &Album| match () {
            _ if any_own && !own(a) && !self.album_ids.contains(&a.id) => 2,
            _ if self.album_ids.contains(&a.id) || self.query.within(&words(&format!("{} {}", a.title, a.artist))) => 0,
            _ if own(a) => 1,
            _ => 2,
        };
        albums.sort_by_key(place);
        albums.retain(|a| place(a) < 2);
    }

    /// The artists the query names, then those on the songs that answer it.
    pub fn artists(&self, artists: &mut Vec<Artist>, query: &str) {
        let named = |a: &Artist| self.named_ids.contains(&a.id) || crate::close(query, &a.name);
        // Beside the one named, a longer name is another's ("Daft punk discovery1234").
        let place = |a: &Artist| match () {
            _ if self.named_ids.contains(&a.id) => 0,
            // A song's title is many a fan's name too.
            _ if self.leading_ids.contains(&a.id) => 1,
            _ if named(a) || (self.named.is_empty() && self.query.within(&words(&a.name))) => 2,
            _ if self.artist_ids.contains(&a.id) => 3,
            _ => 4,
        };
        artists.sort_by_key(place);
        artists.retain(|a| place(a) < 4);
    }

    /// The playlists called what the query says, or after the artist it names.
    pub fn playlists(&self, playlists: &mut Vec<Playlist>) {
        playlists.retain(|p| {
            let title = words(&p.title);
            self.query.within(&title) || self.named.iter().any(|name| name.iter().all(|w| title.contains(w)))
        });
    }
}

/// Of `albums`, the edition of `album` that adds the least to its name: the record itself before its
/// anniversary's.
pub(crate) fn plain_edition<'a>(album: &'a Album, albums: &'a [Album]) -> &'a Album {
    let (name, _) = parted(&album.title);
    albums.iter().chain([album]).filter(|a| words(&parted(&a.title).0) == words(&name) && a.artists.iter().any(|by| album.artists.iter().any(|b| b.id == by.id)))
        .min_by_key(|a| words(&a.title).len()).unwrap_or(album)
}

/// `title` without what it adds in brackets or after " - ", and what it adds.
fn parted(title: &str) -> (String, String) {
    let (name, after) = title.split_once(" - ").filter(|(name, _)| !name.trim().is_empty()).unwrap_or((title, ""));
    let (mut bare, mut added, mut depth) = (String::new(), String::new(), 0u32);
    for c in name.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => bare.push(c),
            _ => added.push(c),
        }
    }
    (bare, format!("{added} {after}"))
}

fn words(text: &str) -> Vec<String> {
    let text: String = text.chars().filter(|c| !matches!(c, '\'' | '’')).collect();
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.chars().flat_map(char::to_lowercase).map(plain).collect()).collect()
}

/// A lowercase Latin letter without its accent.
fn plain(c: char) -> char {
    match c {
        'à'..='æ' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ð' | 'ď' | 'đ' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'œ' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ß' | 'ś' | 'ŝ' | 'ş' | 'š' => 's',
        'ţ' | 'ť' | 'ŧ' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        c => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AlbumLink, ArtistLink};

    fn song(title: &str, artist: &str) -> Song {
        let artists = artist.split(" & ").map(|n| ArtistLink { id: format!("UC{n}"), name: n.into() }).collect();
        Song { video_id: format!("{title}/{artist}"), title: title.into(), artist: artist.into(), artists, duration: 200, ..Default::default() }
    }

    fn left(query: &str, songs: &[Song]) -> Vec<String> {
        let mut songs = songs.to_vec();
        Query::new(query).arrange(&mut songs, &[]);
        songs.into_iter().map(|s| s.title).collect()
    }

    /// YouTube's answer to "Sleepless Pan-Pot", 2026-12-28.
    fn sleepless() -> Vec<Song> {
        vec![
            song("Sleepless (Stephan Bodzin Remix)", "Pan-Pot"),
            Song { video_id: "again".into(), duration: 201, ..song("Sleepless (Stephan Bodzin Remix)", "Pan-Pot") },
            song("Kaltstrom (Extended Mix)", "Pan-Pot"),
            song("Sleepless", "Flume & Jezzabell Doran"),
            song("Sleepless", "TataClique"),
            Song { video: true, ..song("Pan-Pot - Sleepless", "Some Channel") },
            song("Sleepless (feat. L.O.U.)", "Pan-Pot"),
        ]
    }

    #[test]
    fn the_song_itself_leads_and_what_only_sounds_like_it_goes() {
        let good = ["Sleepless (feat. L.O.U.)", "Sleepless (Stephan Bodzin Remix)", "Kaltstrom (Extended Mix)"];
        for query in ["Sleepless Pan-Pot", "pan pot sleepless", "Pan-Pot - Sleepless (Original Mix)", "sleepless by pan-pot lyrics", "sleepless pan-p", "slepless pan-pot"] {
            let mut left = left(query, &sleepless());
            left.sort_by_key(|t| good.iter().position(|g| g == t));
            assert_eq!(left, good, "{query}");
        }
        assert_eq!(left("Sleepless Pan-Pot", &sleepless())[0], good[0]);
        assert_eq!(left("sleepless bodzin remix", &sleepless()), [good[1]], "the take asked for");
    }

    /// A copy goes only when the artist's own song is there and the copy was not asked for.
    #[test]
    fn copies_and_fan_uploads_give_way_to_the_song() {
        let own = song("Here I Go Again (Radio Mix)", "Whitesnake");
        let remixed = song("Here I Go Again (Whitesnake Remix)", "Someone");
        let upload = Song { video: true, ..song("Whitesnake - Here I Go Again", "A Fan") };
        let karaoke = song("Here I Go Again (Karaoke Version) [Originally Performed By Whitesnake]", "Zoom Karaoke");
        let all = [karaoke.clone(), upload.clone(), remixed.clone(), own.clone()];
        assert_eq!(left("here i go again whitesnake", &all), [own.title.clone(), remixed.title.clone()]);
        assert_eq!(left("here i go again whitesnake", &[karaoke.clone(), upload.clone()]).len(), 2, "all there is");
        assert_eq!(left("whitesnake here i go again karaoke", &all), [karaoke.title]);
        assert_eq!(left("here i go again", &[own, upload]).len(), 2, "no artist named");
    }

    #[test]
    fn an_upload_that_happens_to_hold_the_words_is_no_sure_answer() {
        let q = Query::new("Beat X Something Good");
        let upload = Song { video: true, ..song("Jay X Type Beat - Something Good", "Profit Money") };
        assert!(q.answered_by(&upload) && !q.surely(&upload));
        assert!(q.surely(&song("Something Good", "Beat X")) && q.surely(&Song { video: true, ..song("Something Good", "Beat X") }));
    }

    #[test]
    fn a_query_turned_has_the_artist_first() {
        assert_eq!(turned("everlasting nearly monday"), ["monday everlasting nearly", "nearly monday everlasting"]);
        assert_eq!(turned("Sleepless - Pan-Pot"), ["Pan-Pot Sleepless"]);
        assert!(turned("Teset").is_empty() && turned("").is_empty());
    }

    #[test]
    fn nothing_goes_when_no_song_answers() {
        assert_eq!(left("songs to fall asleep to", &sleepless()).len(), 7);
        assert_eq!(left("- !", &sleepless()).len(), 7);
    }

    #[test]
    fn a_mood_a_title_or_an_album_happens_to_hold_keeps_the_rest() {
        let album = |name: &str| Some(AlbumLink { id: name.into(), name: name.into() });
        let lullaby = Song { album: album("15 Songs to Fall Asleep: Music to Relax"), ..song("Lullaby", "Deep Sleep Band") };
        assert_eq!(left("songs to fall asleep to", &[song("Weightless", "Marconi Union"), lullaby, song("Nocturne", "Ada")]).len(), 3);
        let titled = [song("Weightless", "Marconi Union"), song("Songs to Fall Asleep To", "Ada")];
        assert_eq!(left("songs to fall asleep to", &titled), ["Songs to Fall Asleep To", "Weightless"]);
        let on = Song { album: album("Random Access Memories (10th Anniversary Edition)"), ..song("Get Lucky", "Daft Punk") };
        assert_eq!(left("random access memories", &[song("Memories", "Ada"), on])[0], "Get Lucky");
    }

    /// One artist called as many songs are is not who was asked for.
    #[test]
    fn a_title_that_is_also_an_artists_name_keeps_every_song_called_so() {
        let mut songs = vec![song("Goodbye", "Sleepless"), song("Sleepless", "Ada"), song("Sleepless", "Bo"), Song { video: true, ..song("Sleepless (live)", "Cy") }];
        let found = Query::new("sleepless").arrange(&mut songs, &[]).unwrap();
        assert_eq!(songs.len(), 4);
        let by = |artist: &str| Album { title: "Sleepless".into(), artist: artist.into(), artists: song("", artist).artists, ..Default::default() };
        let mut albums = vec![by("Sleepless"), by("Ada")];
        found.albums(&mut albums);
        assert_eq!(albums.len(), 2);
    }

    #[test]
    fn beside_an_artist_and_their_albums_tributes_go() {
        let mut songs = vec![song("One More Time", "Daft Punk"), song("Aerodynamic", "Daft Punk"), song("Daft Punk", "Ada")];
        let found = Query::new("daft punk").arrange(&mut songs, &[]).unwrap();
        let album = |title: &str, artist: &str| Album { id: title.into(), title: title.into(), artist: artist.into(), artists: song("", artist).artists, ..Default::default() };
        let mut albums = vec![album("The Ultimate Daft Punk", "8-Bit Arcade"), album("Discovery", "Daft Punk")];
        found.albums(&mut albums);
        assert_eq!(albums.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), ["Discovery"]);
        let artist = |name: &str| Artist { id: format!("UC{name}"), name: name.into(), thumbnail: None };
        let mut artists = vec![artist("Daft punk discovery1234"), artist("Daft Punk")];
        found.artists(&mut artists, "daft punk");
        assert_eq!(artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Daft Punk"]);
    }

    #[test]
    fn accents_apostrophes_and_joined_scripts_are_read_as_typed() {
        for (query, title, artist) in [("za kazdym razem", "ZA KAŻDYM RAZEM", "Jula"), ("Motörhead dont", "Don’t Let Daddy Kiss Me", "Motorhead"), ("駆ける yoasobi", "夜に駆ける", "YOASOBI"), ("the the", "Uncertain Smile", "The The")] {
            assert!(Query::new(query).answered_by(&song(title, artist)), "{query}");
        }
        assert!(!Query::new("Teset").answered_by(&song("Reset", "Karl Lingard")));
        assert_eq!(asked("Sleepless (Original Mix) Pan-Pot"), "Sleepless Pan-Pot");
        assert_eq!(asked("original mix"), "original mix");
    }

    #[test]
    fn a_cover_naming_the_artist_in_brackets_is_not_the_artists() {
        let q = Query::new("Linkin Park Numb");
        let cover = song("Numb (Linkin Park Cover)", "Marpha");
        assert!(q.answered_by(&cover) && !q.names(&cover));
        assert!(q.names(&song("Numb (Remastered)", "Linkin Park")));
        assert!(Query::new("Moby In This World Boris Brejcha Remix").names(&song("In This World (Boris Brejcha Remix)", "Moby")));
    }

    #[test]
    fn albums_artists_and_playlists_go_by_the_songs_found() {
        let mut songs = sleepless();
        songs[6].album = Some(AlbumLink { id: "other".into(), name: "The Other".into() });
        let found = Query::new("Sleepless Pan-Pot").arrange(&mut songs, &[]).unwrap();
        let album = |id: &str, title: &str, artist: &str| Album { id: id.into(), title: title.into(), artist: artist.into(), artists: song("", artist).artists, ..Default::default() };
        let mut albums = vec![album("a", "Forever Reign", "Masicka"), album("b", "Remixes", "Pan-Pot"), album("other", "The Other", "Pan-Pot")];
        found.albums(&mut albums);
        assert_eq!(albums.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["other", "b"]);
        let artist = |name: &str| Artist { id: format!("UC{name}"), name: name.into(), thumbnail: None };
        let mut artists = vec![artist("Masicka"), artist("DJ SleepLess"), artist("Pan-Pot")];
        found.artists(&mut artists, "Sleepless Pan-Pot");
        assert_eq!(artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Pan-Pot"]);
        let mut playlists: Vec<Playlist> = ["Sleepless Nights", "This is Pan-Pot"].map(|t| Playlist { title: t.into(), ..Default::default() }).into();
        found.playlists(&mut playlists);
        assert_eq!(playlists.len(), 1);
    }

    /// An album's name brings up its songs, not only the songs called like it; a title track keeps leading.
    #[test]
    fn the_songs_of_the_album_a_query_names_answer_it() {
        let by = |s: Song, id: &str| Song { artists: vec![crate::ArtistLink { id: id.into(), name: s.artist.clone() }], ..s };
        let album = |title: &str, artist: &str, id: &str| Album { id: format!("al-{title}"), title: title.into(), artist: artist.into(), artists: vec![crate::ArtistLink { id: id.into(), name: artist.into() }], ..Default::default() };
        let titles = |query: &str, mut songs: Vec<Song>, albums: &[Album]| {
            Query::new(query).arrange(&mut songs, albums);
            songs.into_iter().map(|s| s.title).collect::<Vec<_>>()
        };
        let songs = vec![
            by(song("Giorgio by Moroder", "Daft Punk"), "dp"),
            by(song("Random Access Memories", "Somebody"), "x"),
            by(song("Instant Crush", "Daft Punk"), "dp"),
            by(song("Another", "Somebody"), "x"),
        ];
        let ram = [album("Random Access Memories (Drumless Edition)", "Daft Punk", "dp")];
        assert_eq!(titles("random access memories", songs.clone(), &ram), ["Giorgio by Moroder", "Instant Crush", "Random Access Memories"]);
        assert_eq!(titles("random access memories", songs, &[])[0], "Random Access Memories");
        let songs = vec![by(song("Beat It", "Michael Jackson"), "mj"), by(song("Thriller", "Michael Jackson"), "mj")];
        assert_eq!(titles("thriller", songs, &[album("Thriller", "Michael Jackson", "mj")])[0], "Thriller");
    }

    #[test]
    fn a_query_splits_into_an_artist_and_a_title() {
        let of = |q: &str| split(q).into_iter().map(|(a, t)| format!("{a}|{t}")).collect::<Vec<_>>();
        assert_eq!(of("le gronk - derby"), ["le gronk|derby", "gronk derby|le", "le|gronk derby", "derby|le gronk"]);
        assert_eq!(of("derby"), [""; 0]);
        assert!(of("Papi Pier by the sea").contains(&"Papi Pier|by the sea".into()));
        assert!(!of("sleep by the").iter().any(|s| s.starts_with("by the|")), "no artist is called only that");
    }

    #[test]
    fn a_short_word_is_not_the_start_of_another() {
        let mut songs = vec![song("Brady & Gronk", "LenDawgg"), song("trail running", "le gronk")];
        for s in &mut songs {
            s.artists = vec![crate::ArtistLink { id: s.artist.clone(), name: s.artist.clone() }];
        }
        Query::new("le gronk").arrange(&mut songs, &[]);
        assert_eq!(songs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["trail running"]);
    }
}
