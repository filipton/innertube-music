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
    if artist.artist.id == channel.artist.id || !same_name(&artist.artist.name, &channel.artist.name) || !channel.albums.is_empty() {
        return false;
    }
    let releases: Vec<_> = artist.albums.iter().map(|a| words(&a.title))
        .filter(|t| t.chars().filter(|c| c.is_alphanumeric()).count() >= LEAST_TITLE).collect();
    channel.top_songs.iter().any(|s| {
        // Artist pages can include reactions and covers uploaded by someone else.
        let by_channel = s.artists.iter().any(|a| a.id == channel.artist.id || a.id == artist.artist.id);
        if s.album.is_some() || !by_channel {
            return false;
        }
        let title = words(&s.title);
        releases.iter().any(|r| title.contains(r))
    })
}

/// Check whole groups within the four-page budget. Dropping half a group could
/// make an ambiguous match look unique.
pub(crate) fn candidates<'a>(listed: impl Iterator<Item = &'a Artist> + Clone, profiles: &std::collections::HashSet<String>, query: &str, tracks: Option<&[Song]>) -> Vec<Artist> {
    let mut channels: Vec<_> = listed.clone().filter(|a| profiles.contains(&a.id)).filter(|a| {
        tracks.is_none_or(|songs| songs.iter().flat_map(|s| &s.artists).any(|credit| credit.id == a.id))
    }).collect();
    channels.sort_by_cached_key(|a| !crate::close(query, &a.name));
    let mut group = Vec::new();
    while let Some(&channel) = channels.first() {
        let same = |a: &&Artist| same_name(&a.name, &channel.name);
        let owners = listed.clone().filter(|a| !profiles.contains(&a.id)).filter(same);
        let count = owners.clone().count();
        if count > 0 && group.len() + count + channels.iter().copied().filter(same).count() <= 4 {
            group.extend(owners.cloned());
            group.extend(channels.iter().copied().filter(same).cloned());
        }
        channels.retain(|a| a.id != channel.id && !same(a));
    }
    group
}

/// The others among `found` named as `artist` is, in any case: those that may be the same person's
/// other page. Two at most, the search's first.
pub fn named_alike<'a>(artist: &'a Artist, found: &'a [Artist]) -> impl Iterator<Item = &'a Artist> + 'a {
    found.iter().filter(move |a| a.id != artist.id && same_name(&a.name, &artist.name)).take(2)
}

/// `songs` crediting `artist` where they credit `channel`, the artist's own channel.
pub fn credit(songs: &mut [Song], channel: &Artist, artist: &Artist) {
    for s in songs {
        if !s.artists.iter().any(|a| a.id == channel.id) {
            continue;
        }
        let mut seen = false;
        s.artists.retain_mut(|a| {
            if a.id != channel.id && a.id != artist.id {
                return true;
            }
            if seen {
                edit_credit(&mut s.artist, &a.name, None);
                return false;
            }
            seen = true;
            if a.id == channel.id {
                let old = if s.artist == channel.name { &channel.name } else { &a.name };
                edit_credit(&mut s.artist, old, Some(&artist.name));
                a.id.clone_from(&artist.id);
                a.name.clone_from(&artist.name);
            }
            true
        });
    }
}

/// Preserve YouTube's separators and any unlinked collaborators.
fn edit_credit(label: &mut String, old: &str, new: Option<&str>) {
    if old.is_empty() || Some(old) == new {
        return;
    }
    let separators = [" & ", ", "];
    for (start, name) in label.match_indices(old) {
        let end = start + name.len();
        let left = separators.iter().find(|sep| label[..start].ends_with(**sep));
        let right = separators.iter().find(|sep| label[end..].starts_with(**sep));
        if (start != 0 && left.is_none()) || (end != label.len() && right.is_none()) {
            continue;
        }
        if let Some(new) = new {
            label.replace_range(start..end, new);
        } else if let Some(sep) = left {
            label.replace_range(start - sep.len()..end, "");
        } else if let Some(sep) = right {
            label.replace_range(start..end + sep.len(), "");
        }
        break;
    }
}

pub(crate) fn same_name(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    !a.is_empty() && (a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase())
}

/// `title`'s words in lowercase, each between spaces: " kill or be killed ".
pub(crate) fn words(title: &str) -> String {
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
            (page("UCc", "  MAPHRA  ", &[], &["Kill or be Killed"]), true),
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
    fn another_channels_upload_cannot_prove_ownership() {
        let artist = page("UCa", "Maphra", &["Doomed"], &[]);
        let mut channel = page("UCc", "MAPHRA", &[], &["Doomed"]);
        channel.top_songs[0].artists[0].id = "someone-else".into();
        assert!(!is_channel_of(&artist, &channel));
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
        channel.top_songs[0].artists[0].name = "maphra".into();
        channel.top_songs[0].artists.push(other.clone());
        let by = channel.artist.clone();
        credit(&mut channel.top_songs, &by, &artist);
        let s = &channel.top_songs[0];
        assert_eq!((s.artist.as_str(), s.artists[0].id.as_str(), s.artists[0].name.as_str(), &s.artists[1]), ("Maphra", "UCa", "Maphra", &other));
    }

    #[test]
    fn a_channel_credit_keeps_collaborators_and_does_not_repeat_the_artist() {
        let artist = page("UCa", "Maphra", &[], &[]).artist;
        let channel = page("UCc", "MAPHRA", &[], &[]).artist;
        let mut songs = page("UCc", "MAPHRA", &[], &["one", "two"]).top_songs;
        songs[0].artist = "MAPHRA & Jutes".into();
        songs[0].artists.push(ArtistLink { id: "UCj".into(), name: "Jutes".into() });
        songs[1].artist = "Maphra, MAPHRA & Guest".into();
        songs[1].artists.insert(0, ArtistLink { id: artist.id.clone(), name: artist.name.clone() });
        credit(&mut songs, &channel, &artist);
        assert_eq!(songs[0].artist, "Maphra & Jutes");
        assert_eq!(songs[0].artists[1].id, "UCj");
        assert_eq!(songs[1].artist, "Maphra & Guest");
        assert_eq!(songs[1].artists.len(), 1);
    }

    #[test]
    fn a_short_title_in_another_script_is_still_short() {
        let artist = page("UCa", "Name", &["東京"], &[]);
        let channel = page("UCc", "Name", &[], &["東京 tour"]);
        assert!(!is_channel_of(&artist, &channel));
    }

    #[test]
    fn verify_the_query_first_and_never_part_of_a_set_of_namesakes() {
        let mut artists = Vec::new();
        let mut profiles = std::collections::HashSet::new();
        for name in ["Other", "Maphra"] {
            let channel = format!("{name}-channel");
            profiles.insert(channel.clone());
            artists.push(page(&channel, name, &[], &[]).artist);
            artists.push(page(name, name, &[], &[]).artist);
        }
        artists.push(page("another", "Other", &[], &[]).artist);
        let picked = candidates(artists.iter(), &profiles, "Mahpra", None);
        assert_eq!(picked.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["Maphra", "Maphra-channel"]);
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
