// Importing a playlist from a pasted link, without any account. YouTube Music playlists are read as they are;
// Spotify's public embed page gives names only, so each song is looked up on YouTube Music.
use crate::i18n::tr;
use crate::item::{clean, Item};
use crate::yt::{agent, Yt};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

#[derive(Debug, PartialEq)]
pub enum Link {
    Youtube(String),
    Spotify(String),
}

impl Link {
    // The same playlist pasted in any form gives the same address, which is how a second paste is recognized.
    pub fn url(&self) -> String {
        match self {
            Link::Youtube(id) => format!("https://music.youtube.com/playlist?list={id}"),
            Link::Spotify(id) => format!("https://open.spotify.com/playlist/{id}"),
        }
    }
}

fn id_at(s: &str) -> Option<String> {
    let id: String = s.chars().take_while(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).collect();
    (!id.is_empty()).then_some(id)
}

pub fn link(text: &str) -> Option<Link> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("spotify:playlist:") {
        return id_at(rest).map(Link::Spotify);
    }
    let address = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")).unwrap_or(text);
    let (host, path) = address.split_once('/')?;
    match host {
        "open.spotify.com" => id_at(path.split_once("playlist/")?.1).map(Link::Spotify),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtu.be" => {
            let query = path.split_once('?')?.1;
            let id = id_at(query.split('&').find_map(|p| p.strip_prefix("list="))?)?;
            // a song played from a mix carries the mix (RD…), which is made on the spot: the link is the song's
            (!id.starts_with("RD") || id.starts_with("RDCLAK")).then_some(Link::Youtube(id))
        }
        _ => None,
    }
}

// A link to one song. YouTube's is played as it is; the others say a title and artists, looked up on YouTube Music.
#[derive(Debug, PartialEq)]
pub enum Song {
    Youtube(String),
    Spotify(String),
    Deezer(String),
    Apple(String), // the page's address
}

pub fn song_link(text: &str) -> Option<Song> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("spotify:track:") {
        return id_at(rest).map(Song::Spotify);
    }
    let address = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")).unwrap_or(text);
    let (host, path) = address.split_once('/')?;
    let after = |key: &str| id_at(path.split_once(key)?.1);
    match host.strip_prefix("www.").unwrap_or(host) {
        "open.spotify.com" => after("track/").map(Song::Spotify),
        "youtu.be" => id_at(path).map(Song::Youtube),
        "youtube.com" | "m.youtube.com" | "music.youtube.com" => {
            let v = path.split_once('?').and_then(|(_, q)| q.split('&').find_map(|p| p.strip_prefix("v=")));
            v.and_then(id_at).or_else(|| after("shorts/")).map(Song::Youtube)
        }
        "deezer.com" => after("track/").map(Song::Deezer),
        // an album page with ?i= is one of its songs
        "music.apple.com" if path.contains("/song/") || path.contains("i=") => Some(Song::Apple(format!("https://music.apple.com/{path}"))),
        _ => None,
    }
}

fn page(url: &str) -> Result<String, String> {
    let got = agent().get(url).set("User-Agent", "Mozilla/5.0").call().map_err(|e| e.to_string())?;
    got.into_string().map_err(|e| e.to_string())
}

// The song a link is, found on YouTube Music.
pub fn find_song(yt: &Yt, song: &Song) -> Result<Item, String> {
    let wanted = match song {
        Song::Youtube(id) => return yt.song(id),
        Song::Spotify(id) => spotify_song(&page(&format!("https://open.spotify.com/embed/track/{id}"))?),
        Song::Deezer(id) => deezer_song(&serde_json::from_str(&page(&format!("https://api.deezer.com/track/{id}"))?).unwrap_or_default()),
        Song::Apple(url) => apple_song(&page(url)?),
    };
    let w = wanted.ok_or(tr!("the link's page did not say which song it is"))?;
    let by = w.artists.first().map_or("", String::as_str);
    let rows = yt.songs(&format!("{} {by}", w.title))?;
    best(&w.title, &w.artists, rows).ok_or_else(|| tr!("{title} by {artist} is not on YouTube Music", title = w.title, artist = by))
}

fn names(list: &Value) -> Vec<String> {
    list.as_array().into_iter().flatten().map(|a| clean(a["name"].as_str().unwrap_or(""))).filter(|a| !a.is_empty()).collect()
}
fn wanted(title: &Value, artists: Vec<String>) -> Option<Wanted> {
    let title = clean(title.as_str().unwrap_or(""));
    (!title.is_empty()).then_some(Wanted { title, artists })
}
fn spotify_song(html: &str) -> Option<Wanted> {
    let e = spotify_entity(html)?;
    wanted(&e["name"], names(&e["artists"]))
}
fn deezer_song(v: &Value) -> Option<Wanted> {
    let mut artists = names(&v["contributors"]);
    if artists.is_empty() {
        artists = names(&json!([v["artist"]]));
    }
    wanted(&v["title"], artists)
}
// Apple Music's page describes the song for search engines (its title tag is in the page's language).
fn apple_song(html: &str) -> Option<Wanted> {
    let json = html.split_once("application/ld+json")?.1.split_once('>')?.1.split_once("</script>")?.0;
    let v: Value = serde_json::from_str(json).ok()?;
    wanted(&v["audio"]["name"], names(&v["audio"]["byArtist"]))
}

pub struct Imported {
    pub name: String,
    pub tracks: Vec<Item>,
    pub missing: usize,
    pub partial: bool, // the source had (or may have had) more than we could read
}

struct Wanted {
    title: String,
    artists: Vec<String>,
}

// Spotify's embed page carries the playlist as JSON: its name and up to 100 songs.
const SPOTIFY_MOST: usize = 100;
fn spotify_entity(html: &str) -> Option<Value> {
    let json = html.split_once("id=\"__NEXT_DATA__\"")?.1.split_once('>')?.1.split_once("</script>")?.0;
    let mut data: Value = serde_json::from_str(json).ok()?;
    Some(data["props"]["pageProps"]["state"]["data"]["entity"].take())
}
fn spotify_page(html: &str) -> Option<(String, Vec<Wanted>)> {
    let entity = &spotify_entity(html)?;
    let text = |v: &Value| clean(v.as_str().unwrap_or(""));
    let songs = entity["trackList"]
        .as_array()?
        .iter()
        .map(|t| Wanted {
            title: text(&t["title"]),
            artists: text(&t["subtitle"]).split(',').map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect(),
        })
        .filter(|w| !w.title.is_empty())
        .collect();
    Some((text(&entity["name"]), songs))
}

// "Song (feat. X) - Remastered 2011" -> "song"
pub(crate) fn plain(s: &str) -> String {
    let mut depth = 0;
    let base = s.split(" - ").next().unwrap_or(s);
    let kept: String = base
        .chars()
        .filter(|&c| {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' => depth -= 1,
                _ => return depth <= 0 && c.is_alphanumeric(),
            }
            false
        })
        .flat_map(char::to_lowercase)
        .collect();
    if kept.is_empty() { s.to_lowercase() } else { kept }
}

// The search result that is the wanted song, if any: same artist and same title. Better nothing than another song.
pub fn best(wanted_title: &str, artists: &[String], found: Vec<Item>) -> Option<Item> {
    let title = plain(wanted_title);
    let artists: Vec<String> = artists.iter().map(|a| plain(a)).collect();
    let score = |t: &Item| {
        let by = plain_each(&t.artist);
        if !by.iter().any(|b| artists.iter().any(|a| a.contains(b.as_str()) || b.contains(a.as_str()))) {
            return None;
        }
        let other = plain(&t.title);
        if t.title.eq_ignore_ascii_case(wanted_title) {
            Some(2)
        } else if other == title {
            Some(1)
        } else {
            (other.contains(&title) || title.contains(&other)).then_some(0)
        }
    };
    let mut pick: Option<(i32, Item)> = None;
    for t in found {
        if let Some(s) = score(&t) {
            if pick.as_ref().is_none_or(|p| s > p.0) {
                pick = Some((s, t));
            }
        }
    }
    pick.map(|p| p.1)
}
fn plain_each(credit: &str) -> Vec<String> {
    credit.split(", ").filter(|a| !a.is_empty()).map(plain).collect()
}

// Looks every song up, several at a time, keeping the playlist's order. `progress` gets how many are done.
fn find_all(yt: &Yt, wanted: &[Wanted], progress: &(dyn Fn(usize, usize) + Sync)) -> Result<Vec<Item>, String> {
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let found: Mutex<Vec<Option<Item>>> = Mutex::new(vec![None; wanted.len()]);
    let failure: Mutex<Option<String>> = Mutex::new(None);
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(w) = wanted.get(i) else { break };
                let query = format!("{} {}", w.title, w.artists.first().map_or("", String::as_str));
                let ask = || {
                    crate::pace::turn(crate::pace::LOOKUP);
                    yt.songs(&query)
                };
                match ask().or_else(|e| if crate::ytdlp::refused(&e) { Err(e) } else { ask() }) {
                    Ok(rows) => found.lock().unwrap_or_else(|e| e.into_inner())[i] = best(&w.title, &w.artists, rows),
                    Err(e) => {
                        *failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                        next.store(wanted.len(), Ordering::Relaxed); // nothing will be kept: no point in asking for the rest
                    }
                }
                progress(done.fetch_add(1, Ordering::Relaxed) + 1, wanted.len());
            });
        }
    });
    // a lost connection must not leave a half imported playlist that looks complete
    if let Some(e) = failure.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(e);
    }
    Ok(found.into_inner().unwrap_or_else(|e| e.into_inner()).into_iter().flatten().collect())
}

pub fn fetch(yt: &Yt, link: &Link, progress: &(dyn Fn(usize, usize) + Sync)) -> Result<Imported, String> {
    let imported = match link {
        Link::Youtube(id) => {
            let (name, tracks, partial) = yt.playlist(id)?;
            Imported { name, tracks, missing: 0, partial }
        }
        Link::Spotify(id) => {
            let html = page(&format!("https://open.spotify.com/embed/playlist/{id}"))?;
            let (name, wanted) = spotify_page(&html).ok_or(tr!("Spotify did not show this playlist (is it public?)"))?;
            let tracks = find_all(yt, &wanted, progress)?;
            Imported { name, missing: wanted.len() - tracks.len(), partial: wanted.len() >= SPOTIFY_MOST, tracks }
        }
    };
    if imported.tracks.is_empty() {
        return Err(tr!("no songs found (is the playlist public?)").into());
    }
    Ok(imported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::Kind;

    #[test]
    fn links() {
        let yt = Some(Link::Youtube("PL4fG-a_1".into()));
        assert_eq!(link("https://music.youtube.com/playlist?list=PL4fG-a_1&si=x"), yt);
        assert_eq!(link(" youtube.com/watch?v=abc&list=PL4fG-a_1 "), yt);
        let sp = Some(Link::Spotify("37i9dQ".into()));
        assert_eq!(link("https://open.spotify.com/playlist/37i9dQ?si=abc"), sp);
        assert_eq!(link("https://open.spotify.com/intl-es/playlist/37i9dQ"), sp);
        assert_eq!(link("spotify:playlist:37i9dQ"), sp);
        for other in ["daft punk", "AC/DC", "https://youtu.be/abc", "https://evil.com/playlist?list=PL1", "https://open.spotify.com/album/1"] {
            assert_eq!(link(other), None, "{other}");
        }
    }

    #[test]
    fn song_links() {
        let yt = |id: &str| Some(Song::Youtube(id.into()));
        assert_eq!(song_link("https://youtu.be/pOMt3p1Tsqs?si=x"), yt("pOMt3p1Tsqs"));
        assert_eq!(song_link("https://www.youtube.com/watch?v=pOMt3p1Tsqs&t=10"), yt("pOMt3p1Tsqs"));
        assert_eq!(song_link("music.youtube.com/watch?v=abc&list=RDAMVMabc"), yt("abc"));
        assert_eq!(song_link("https://youtube.com/shorts/abc"), yt("abc"));
        assert_eq!(link("music.youtube.com/watch?v=abc&list=RDAMVMabc"), None); // the mix is not a playlist to import
        assert_eq!(link("music.youtube.com/playlist?list=RDCLAKabc"), Some(Link::Youtube("RDCLAKabc".into())));
        let sp = Some(Song::Spotify("0DiWol3AO6".into()));
        assert_eq!(song_link("https://open.spotify.com/intl-es/track/0DiWol3AO6?si=abc"), sp);
        assert_eq!(song_link("spotify:track:0DiWol3AO6"), sp);
        assert_eq!(song_link("https://www.deezer.com/es/track/3135556"), Some(Song::Deezer("3135556".into())));
        let apple = "https://music.apple.com/cl/album/one-more-time/697194953?i=697195462";
        assert_eq!(song_link(apple), Some(Song::Apple(apple.into())));
        for other in ["daft punk", "https://open.spotify.com/album/1", "https://music.apple.com/us/album/x/1", "https://evil.com/track/1"] {
            assert_eq!(song_link(other), None, "{other}");
        }
    }

    #[test]
    fn songs_named_by_each_page() {
        let sp = r#"<script id="__NEXT_DATA__">{"props":{"pageProps":{"state":{"data":{"entity":{"name":"One More Time","artists":[{"name":"Daft Punk"}]}}}}}}</script>"#;
        let dz = json!({"title": "Aerodynamic", "artist": {"name": "Daft Punk"}});
        let am = r#"<script type="application/ld+json">{"name":"x","audio":{"name":"Digital Love","byArtist":[{"name":"Daft Punk"}]}}</script>"#;
        for (w, title) in [(spotify_song(sp), "One More Time"), (deezer_song(&dz), "Aerodynamic"), (apple_song(am), "Digital Love")] {
            let w = w.unwrap();
            assert_eq!((w.title.as_str(), w.artists), (title, vec!["Daft Punk".to_string()]));
        }
        assert!(deezer_song(&json!({"error": {"code": 800}})).is_none());
    }

    #[test]
    fn spotify_songs_are_matched_by_title_and_artist() {
        let html = r#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"data":{"entity":
            {"name":"Mix","trackList":[{"title":"One More Time","subtitle":"Daft Punk, Romanthony"}]}}}}}}</script>"#;
        let (name, wanted) = spotify_page(html).unwrap();
        assert_eq!((name.as_str(), wanted[0].artists.len()), ("Mix", 2));
        let song = |id: &str, title: &str, artist: &str| Item { kind: Kind::Track, id: id.into(), title: title.into(), artist: artist.into(), ..Default::default() };
        let pick = |title: &str, rows: Vec<Item>| best(title, &["Daft Punk".to_string()], rows).map(|t| t.id);
        let rows = vec![song("cover", "One More Time", "Someone"), song("live", "One More Time (Live)", "Daft Punk"), song("yes", "One More Time", "Daft Punk")];
        assert_eq!(pick("One More Time", rows.clone()), Some("yes".into()));
        assert_eq!(pick("One More Time - Radio Edit", rows), Some("live".into()));
        assert_eq!(pick("Aerodynamic", vec![song("no", "One More Time", "Daft Punk")]), None);
    }
}
