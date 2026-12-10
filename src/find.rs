// The search: songs, albums and artists in one list, ordered by how well each answers what was typed and, between
// near equals, by what you listen to and what you have searched before. Pure functions; fetching is app/search.rs.
use crate::db::Signals;
use crate::item::{Item, Kind};
use crate::recommend as rec;
use crate::yt;
use std::collections::HashMap;

// What counts for one search: the artists you listen to (0 to 1, the most listened to is 1) and your recent searches.
#[derive(Clone, Default)]
pub struct Prefs {
    artists: HashMap<String, f64>,
    tracks: HashMap<String, f64>, // song id -> how much you play it, 0 to 1
    known: Vec<(Item, f64)>,      // the songs you play or like, the most played first
    searches: Vec<String>,        // newest first, lowercase
}

// How much each thing can add to the 0-1 score of the text. Together they never beat a perfect match of the text
// with a poor one: they decide between results that answer the input about equally.
const LISTENED: f64 = 0.3;
const SEARCHED: f64 = 0.2;
const TYPING_IT: f64 = 0.1;
const THIS_SONG: f64 = 0.15;
// A result further down its own list loses a little, so songs and albums alternate instead of one kind first.
const PER_POSITION: f64 = 0.002;

impl Prefs {
    pub fn new(signals: &Signals, searches: Vec<String>, now: i64) -> Prefs {
        let model = rec::taste(signals, now);
        let top = model.artists.iter().map(|a| a.score).fold(0.0, f64::max);
        let artists = if top > 0.0 {
            model.artists.iter().filter(|a| a.score > 0.0).map(|a| (a.name.to_lowercase(), a.score / top)).collect()
        } else {
            HashMap::new()
        };
        let best = model.tracks.iter().map(|t| t.score).fold(0.0, f64::max);
        let mut known: Vec<(Item, f64)> = model.tracks.iter().filter(|t| t.score > 0.0 && best > 0.0).map(|t| (t.track.clone(), t.score / best)).collect();
        known.sort_by(|a, b| b.1.total_cmp(&a.1));
        let tracks = known.iter().map(|(t, s)| (t.id.clone(), *s)).collect();
        Prefs { artists, tracks, known, searches: searches.into_iter().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect() }
    }

    // Names of yours that what is being typed starts: artists you listen to and things you searched, the likeliest
    // first. They are looked up too, because YouTube Music answers "rad" with what is most popular, not with the
    // "radiohead" you play.
    pub fn completions(&self, query: &str) -> Vec<String> {
        let q = query.trim().to_lowercase();
        if q.chars().count() < 2 {
            return vec![];
        }
        let mut listened: Vec<(&String, f64)> = self.artists.iter().filter(|(a, _)| a.starts_with(&q) && **a != q).map(|(a, s)| (a, *s)).collect();
        listened.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut names: Vec<String> = vec![];
        let searched = self.searches.iter().filter(|s| s.starts_with(&q) && **s != q);
        for name in listened.into_iter().map(|(a, _)| a).chain(searched) {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        names.truncate(2);
        names
    }

    // The artist a result is about, lowercase.
    fn who(it: &Item) -> String {
        match it.kind {
            Kind::Artist => it.title.to_lowercase(),
            Kind::Album => it.author.split(", ").next().unwrap_or("").to_lowercase(),
            _ => it.main_artist().to_lowercase(),
        }
    }

    fn boost(&self, it: &Item, query: &str) -> f64 {
        let who = Prefs::who(it);
        let q = query.trim().to_lowercase();
        let listened = self.artists.get(&who).map_or(0.0, |a| LISTENED * a.sqrt());
        // a search of yours that names this artist (or, for an album or a song, its own title)
        let about = |s: &str| s == who || (it.kind != Kind::Artist && s == it.title.to_lowercase());
        let mut searched = 0.0;
        // what is typed is the start of an artist you listen to: "rad" for the "radiohead" you play
        let mut typing = if q.chars().count() >= 2 && who != q && who.starts_with(&q) && self.artists.contains_key(&who) { TYPING_IT } else { 0.0 };
        for (i, s) in self.searches.iter().enumerate().take(30) {
            // the same search again says nothing new: its text already counted
            if *s == q || !about(s) {
                continue;
            }
            searched += SEARCHED * 0.9f64.powi(i as i32);
            // what is typed is the start of something you have searched: "rad" while "radiohead" is in your history
            if !q.is_empty() && s.starts_with(&q) && *s != q {
                typing = TYPING_IT;
            }
        }
        let this_song = self.tracks.get(&it.id).map_or(0.0, |t| THIS_SONG * t.sqrt());
        listened + this_song + searched.min(SEARCHED) + typing
    }

    // Songs of yours that answer what was typed, though YouTube Music did not give them: it answers "haunted" with
    // the many songs called that, and not with the one you play. At most five, the most played first.
    pub fn local_songs(&self, query: &str) -> Vec<Item> {
        self.known.iter().map(|(t, _)| t).filter(|t| t.kind == Kind::Track && yt::fit(t, query) >= 0.5).take(5).cloned().collect()
    }
}

// The tabs of the results: everything in one list, then songs, albums and artists, each best answer first.
pub fn tabs(query: &str, songs: Vec<Item>, albums: Vec<Item>, artists: Vec<Item>, prefs: &Prefs) -> [Vec<Item>; 4] {
    let all = merge(query, [songs.clone(), albums.clone(), artists.clone()], prefs);
    [all, merge(query, [songs, vec![], vec![]], prefs), merge(query, [vec![], albums, vec![]], prefs), merge(query, [vec![], vec![], artists], prefs)]
}

// The three lists (each in the order YouTube Music gave, already by text), as one: the best answer first.
pub fn merge(query: &str, lists: [Vec<Item>; 3], prefs: &Prefs) -> Vec<Item> {
    let mut scored: Vec<(f64, Item)> = vec![];
    for list in lists {
        for (pos, it) in list.into_iter().enumerate() {
            let score = yt::fit(&it, query) + prefs.boost(&it, query) - PER_POSITION * pos as f64;
            scored.push((score, it));
        }
    }
    // stable: equal scores keep songs before albums before artists, each in YouTube's own order
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, it)| it).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, title: &str, artist: &str) -> Item {
        Item { kind: Kind::Track, id: id.into(), title: title.into(), artist: artist.into(), ..Default::default() }
    }
    fn album(id: &str, title: &str, author: &str) -> Item {
        Item { kind: Kind::Album, id: id.into(), title: title.into(), author: author.into(), ..Default::default() }
    }
    fn artist(id: &str, name: &str) -> Item {
        Item { kind: Kind::Artist, id: id.into(), title: name.into(), author: "Artist".into(), ..Default::default() }
    }
    fn prefs(listened: &[(&str, f64)], searches: &[&str]) -> Prefs {
        Prefs { artists: listened.iter().map(|(a, s)| (a.to_string(), *s)).collect(), searches: searches.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }
    fn ids(v: &[Item]) -> Vec<&str> {
        v.iter().map(|i| i.id.as_str()).collect()
    }

    #[test]
    fn the_artist_you_typed_comes_first_then_their_songs_and_albums_alternate() {
        let got = merge(
            "daft punk",
            [vec![song("s1", "One More Time", "Daft Punk"), song("s2", "Around the World", "Daft Punk")], vec![album("a1", "Discovery", "Daft Punk"), album("a2", "Homework", "Daft Punk")], vec![artist("r1", "Daft Punk")]],
            &Prefs::default(),
        );
        assert_eq!(ids(&got), ["r1", "s1", "a1", "s2", "a2"]);
    }

    #[test]
    fn what_you_typed_beats_what_you_listen_to() {
        // "yellow" by an artist you never play still comes before an unrelated song by your favourite
        let p = prefs(&[("coldplay", 1.0)], &[]);
        let got = merge("yellow submarine", [vec![song("b", "Fix You", "Coldplay"), song("a", "Yellow Submarine", "The Beatles")], vec![], vec![]], &p);
        assert_eq!(ids(&got), ["a", "b"]);
    }

    #[test]
    fn between_equal_answers_the_artist_you_listen_to_comes_first() {
        let p = prefs(&[("band b", 0.8)], &[]);
        let got = merge("love song", [vec![song("a", "Love Song", "Band A"), song("b", "Love Song", "Band B")], vec![], vec![]], &p);
        assert_eq!(ids(&got), ["b", "a"]);
    }

    #[test]
    fn an_artist_you_searched_before_rises_and_more_so_while_you_type_its_start() {
        let p = prefs(&[], &["radiohead"]);
        let artists = || vec![artist("x", "Radio Dept."), artist("y", "Radiohead")];
        let got = merge("rad", [vec![], vec![], artists()], &p);
        assert_eq!(ids(&got), ["y", "x"]);
        // without that history the order is the one given
        let plain = merge("rad", [vec![], vec![], artists()], &Prefs::default());
        assert_eq!(ids(&plain), ["x", "y"]);
    }

    #[test]
    fn an_artist_you_listen_to_rises_while_you_type_its_start() {
        // "rad" literally names one artist, which stays first; the one you play comes before other plain matches
        let p = prefs(&[("radiohead", 0.05)], &[]);
        let got = merge("rad", [vec![], vec![album("a", "Rad", "Someone")], vec![artist("r", "RAD"), artist("h", "Radiohead")]], &p);
        assert_eq!(ids(&got), ["r", "h", "a"]);
        let plain = merge("rad", [vec![], vec![album("a", "Rad", "Someone")], vec![artist("r", "RAD"), artist("h", "Radiohead")]], &Prefs::default());
        assert_eq!(ids(&plain), ["r", "a", "h"], "without it, the album that is called Rad comes first");
    }

    #[test]
    fn a_song_you_never_listened_to_is_not_penalised_for_it() {
        let got = merge("blue", [vec![song("a", "Blue", "Someone")], vec![], vec![]], &prefs(&[("other", 1.0)], &[]));
        assert_eq!(ids(&got), ["a"]);
    }

    #[test]
    fn the_artist_row_comes_before_their_songs_when_only_the_name_was_typed() {
        let got = merge("daft", [vec![song("s", "One More Time", "Daft Punk")], vec![album("a", "Discovery", "Daft Punk")], vec![artist("r", "Daft Punk")]], &Prefs::default());
        assert_eq!(ids(&got), ["r", "s", "a"]);
        // but a song with that title is the answer to its own name
        let got = merge("one more time", [vec![song("s", "One More Time", "Daft Punk")], vec![], vec![artist("r", "One More Time Band")]], &Prefs::default());
        assert_eq!(ids(&got)[0], "s");
    }

    #[test]
    fn what_you_have_listened_to_or_searched_completes_what_is_typed() {
        let p = prefs(&[("radiohead", 1.0), ("radical face", 0.2)], &["radio dept.", "rad"]);
        assert_eq!(p.completions("rad"), ["radiohead", "radical face"], "the most listened to first, two at most");
        assert_eq!(prefs(&[], &["radio dept."]).completions("rad"), ["radio dept."], "a search of yours too");
        assert!(p.completions("radiohead").is_empty(), "nothing to complete once it is all typed");
        assert!(p.completions("r").is_empty(), "one letter is too little");
    }

    #[test]
    fn prefs_are_built_from_plays_and_likes() {
        use crate::db::{Play, Signals};
        let now = 1_000_000_000_000i64;
        let play = |artist: &str, ago_days: i64| Play { track: song(artist, "T", artist), at: now - ago_days * 86_400_000, seconds: 200, duration: Some(240), skipped: false };
        let signals = Signals { plays: vec![play("Radiohead", 1), play("Radiohead", 2), play("Gorillaz", 3)], liked: vec![], disliked: Default::default() };
        let p = Prefs::new(&signals, vec!["Kid A ".into()], now);
        assert!(p.artists.get("radiohead").copied().unwrap_or(0.0) > 0.9, "{:?}", p.artists);
        assert!(p.artists.contains_key("gorillaz"));
        assert_eq!(p.searches, ["kid a"], "searches are trimmed and lowercase");
        let r = artist("h", "Radiohead");
        assert!(p.boost(&r, "rad") > 0.3 + 0.09, "listened and being typed: {}", p.boost(&r, "rad"));
    }

    #[test]
    fn searching_the_same_words_again_does_not_favour_what_is_called_like_them() {
        let p = prefs(&[], &["rad"]);
        let got = merge("rad", [vec![song("a", "Rad", "Do Bim")], vec![], vec![artist("r", "RAD")]], &p);
        assert_eq!(ids(&got), ["r", "a"]);
        assert!(p.boost(&song("a", "Rad", "Do Bim"), "rad") == 0.0, "{}", p.boost(&song("a", "Rad", "Do Bim"), "rad"));
        // a different search of yours that this one's result is called like does count
        assert!(prefs(&[], &["kid a"]).boost(&album("k", "Kid A", "Radiohead"), "radio") > 0.0);
    }

    #[test]
    fn a_song_you_play_is_found_even_when_youtube_does_not_give_it() {
        let mine = Item { id: "m".into(), ..song("m", "Haunted", "Phoebe Bridgers") };
        let p = Prefs { known: vec![(mine.clone(), 1.0), (song("o", "Kyoto", "Phoebe Bridgers"), 0.5)], tracks: [("m".to_string(), 1.0)].into(), artists: [("phoebe bridgers".to_string(), 1.0)].into(), ..Default::default() };
        let local = p.local_songs("haunted");
        assert_eq!(ids(&local), ["m"], "only what answers the input");
        let mut songs = vec![song("t", "Haunted", "Taylor Swift"), song("b", "Haunted", "Beyoncé")];
        songs.extend(local);
        let got = merge("haunted", [songs, vec![], vec![]], &p);
        assert_eq!(ids(&got)[0], "m", "the one you play comes first, among songs called the same");
    }

    #[test]
    fn the_tabs_hold_everything_and_each_kind_on_its_own() {
        let t = tabs("daft punk", vec![song("s", "One More Time", "Daft Punk")], vec![album("a", "Discovery", "Daft Punk")], vec![artist("r", "Daft Punk")], &Prefs::default());
        assert_eq!(ids(&t[0]), ["r", "s", "a"]);
        assert_eq!((ids(&t[1]), ids(&t[2]), ids(&t[3])), (vec!["s"], vec!["a"], vec!["r"]));
    }
}
