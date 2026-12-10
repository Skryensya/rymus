// The catalogue is YouTube Music.
use crate::item::Item;
use crate::listen::domain::{Catalog, Failure, Song};
use crate::yt::Yt;

const MOST: usize = 8;

pub struct YouTubeMusic(pub Yt);

impl Catalog for YouTubeMusic {
    fn versions(&self, song: &Song) -> Result<Vec<Item>, Failure> {
        let mut rows = self.0.songs(&format!("{} {}", song.title, song.first_artist())).map_err(Failure::Service)?;
        let best = crate::playlist::best(&song.title, std::slice::from_ref(&song.artist), rows.clone());
        if let Some(i) = best.and_then(|b| rows.iter().position(|t| t.id == b.id)) {
            let found = rows.remove(i);
            rows.insert(0, found);
        }
        rows.truncate(MOST);
        Ok(rows)
    }

    fn length(&self, version: &Item) -> Option<u64> {
        self.0.length(&version.id)
    }
}
