//! An artist and their own YouTube channel. YouTube Music can keep one person on two pages: an
//! artist's (the releases) and a channel of the same name (the videos, with no releases), each found
//! by a search. A name alone could be anyone's, so a channel is the artist's only when one of its
//! videos is titled with one of the artist's releases as well.

use crate::{Artist, ArtistPage, Song};

/// Shortest release title (in [`words`]) that links: a short one ("Intro") is in anyone's titles.
const LEAST_TITLE: usize = 6;

/// Whether `channel` is the channel of the artist `artist` shows: named the same in any case, with no
/// releases of its own, and with a video, on no album, whose title holds one of the artist's releases'.
pub fn is_channel_of(artist: &ArtistPage, channel: &ArtistPage) -> bool {
    let releases: Vec<String> = artist.albums.iter().map(|a| words(&a.title)).filter(|t| t.trim().len() >= LEAST_TITLE).collect();
    artist.artist.id != channel.artist.id
        && same_name(&artist.artist.name, &channel.artist.name)
        && channel.albums.is_empty()
        && channel.top_songs.iter().any(|s| s.album.is_none() && releases.iter().any(|r| words(&s.title).contains(r.as_str())))
}

/// The others among `found` named as `artist` is, in any case: those that may be the same person's
/// other page. Two at most, the search's first.
pub fn named_alike<'a>(artist: &'a Artist, found: &'a [Artist]) -> impl Iterator<Item = &'a Artist> + 'a {
    found.iter().filter(move |a| a.id != artist.id && same_name(&a.name, &artist.name)).take(2)
}

/// `songs` crediting `artist` where they credit `channel`, the artist's own channel.
pub fn credit(songs: &mut [Song], channel: &Artist, artist: &Artist) {
    for s in songs {
        for a in s.artists.iter_mut().filter(|a| a.id == channel.id) {
            if s.artist == a.name || s.artist == channel.name {
                s.artist.clone_from(&artist.name);
            }
            a.id.clone_from(&artist.id);
            a.name.clone_from(&artist.name);
        }
    }
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `title`'s words in lowercase, each between spaces: " kill or be killed ".
fn words(title: &str) -> String {
    let mut out = String::from(" ");
    for w in title.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        out.push_str(&w.to_lowercase());
        out.push(' ');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Album, AlbumLink, ArtistLink};

    fn page(id: &str, name: &str, albums: &[&str], videos: &[&str]) -> ArtistPage {
        let artist = Artist { id: id.into(), name: name.into(), thumbnail: None };
        let albums = albums.iter().map(|t| Album { id: format!("MPREb_{t}"), title: t.to_string(), ..Default::default() }).collect();
        let link = ArtistLink { id: id.into(), name: name.into() };
        let top_songs = videos.iter().map(|t| Song { video_id: t.to_string(), title: t.to_string(), artist: name.into(), artists: vec![link.clone()], ..Default::default() }).collect();
        ArtistPage { artist, albums, top_songs, ..Default::default() }
    }

    #[test]
    fn a_channel_is_an_artists_when_a_video_carries_a_release_title() {
        let artist = page("UCa", "Maphra", &["Kill or be Killed", "Intro"], &[]);
        let cases = [
            (page("UCc", "MAPHRA", &[], &["Jutes - Kill or be Killed (MAPHRA Vocal Cover)"]), true),
            (page("UCc", "MAPHRA", &[], &["Killed or be Killing"]), false),
            (page("UCc", "MAPHRA", &[], &["My Intro"]), false),
            (page("UCc", "Other", &[], &["Kill or be Killed"]), false),
            (page("UCc", "MAPHRA", &["Kill or be Killed"], &["Kill or be Killed"]), false),
            (page("UCa", "Maphra", &[], &["Kill or be Killed"]), false),
        ];
        for (channel, linked) in cases {
            assert_eq!(is_channel_of(&artist, &channel), linked, "{:?}", channel.top_songs[0].title);
        }
    }

    #[test]
    fn a_video_on_an_album_does_not_link() {
        let artist = page("UCa", "Maphra", &["Kill or be Killed"], &[]);
        let mut channel = page("UCc", "MAPHRA", &[], &["Kill or be Killed"]);
        channel.top_songs[0].album = Some(AlbumLink { id: "MPREb_x".into(), name: "x".into() });
        assert!(!is_channel_of(&artist, &channel));
    }

    #[test]
    fn a_channels_videos_are_credited_to_its_artist() {
        let artist = page("UCa", "Maphra", &[], &[]).artist;
        let mut channel = page("UCc", "MAPHRA", &[], &["Lovely"]);
        let other = ArtistLink { id: "UCo".into(), name: "Jutes".into() };
        channel.top_songs[0].artists.push(other.clone());
        let by = channel.artist.clone();
        credit(&mut channel.top_songs, &by, &artist);
        let s = &channel.top_songs[0];
        assert_eq!((s.artist.as_str(), s.artists[0].id.as_str(), s.artists[0].name.as_str(), &s.artists[1]), ("Maphra", "UCa", "Maphra", &other));
    }

    #[test]
    fn only_two_others_named_alike_are_looked_at() {
        let me = Artist { id: "UCa".into(), name: "Maphra".into(), thumbnail: None };
        let named = |id: &str, name: &str| Artist { id: id.into(), name: name.into(), thumbnail: None };
        let found = [me.clone(), named("UC1", "MAPHRA"), named("UC2", "Someone"), named("UC3", "maphra"), named("UC4", "Maphra")];
        let ids: Vec<&str> = named_alike(&me, &found).map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["UC1", "UC3"]);
    }
}
