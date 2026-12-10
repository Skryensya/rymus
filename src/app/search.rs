// Search results: everything in one list (All), or songs, albums and artists apart, one tab each (← →). More of them
// load as you reach the end.
use crate::find::{self, Prefs};
use crate::i18n::tr;
use crate::recommend as rec;
use super::*;

pub const KINDS: [&str; 4] = ["All", "Songs", "Albums", "Artists"];

pub struct Found {
    pub list_id: u64, // the list on screen that these are (an album opened from here is another one)
    pub tab: usize,
    pub lists: [Vec<Item>; 4],
    pub next: [Option<String>; 3], // the token of the next page of songs, albums and artists
    sel: [usize; 4],
    prefs: Prefs,
}

impl App {
    pub(super) fn run_search(&mut self, text: String) {
        // what you listen to and have searched, read before this search is added to it
        let prefs = Prefs::new(&self.db.signals(), self.db.recent_searches(), crate::db::now_ms());
        self.db.save_search(&text);
        let yt = self.yt.clone();
        let completions = prefs.completions(&text);
        let mine = prefs.local_songs(&text);
        self.run_busy(tr!("Searching…").into(), move || {
            let (pages, extra) = std::thread::scope(|s| {
                let (yt, text) = (&yt, &text);
                let pages = [0, 1, 2].map(|kind| s.spawn(move || yt.page(kind, text, None)));
                // the artists you listen to or searched that this starts: their own row, if YouTube did not give it
                let extra: Vec<_> = completions.iter().map(|name| s.spawn(move || yt.page(2, name, None).ok().and_then(|p| p.0.into_iter().find(|a| a.title.to_lowercase() == *name)))).collect();
                (
                    pages.map(|t| t.join().unwrap_or_else(|_| Err(tr!("search thread failed").into()))),
                    extra.into_iter().filter_map(|t| t.join().ok().flatten()).collect::<Vec<Item>>(),
                )
            });
            let [songs, albums, artists] = pages;
            let (songs, albums, artists) = (songs?, albums?, artists?);
            let next = [songs.1, albums.1, artists.1];
            let (mut songs, mut artists) = (songs.0, artists.0);
            // your own songs that answer it, unless YouTube gave the same song too
            let have: HashSet<String> = songs.iter().map(rec::song_key).collect();
            songs.extend(mine.into_iter().filter(|t| !have.contains(&rec::song_key(t))));
            for a in extra {
                if !artists.iter().any(|x| x.id == a.id) {
                    artists.push(a);
                }
            }
            let lists = find::tabs(&text, songs, albums.0, artists, &prefs);
            Ok(Box::new(move |app: &mut App| {
                app.query = text.clone();
                app.open_results();
                app.back.clear();
                if lists[0].is_empty() {
                    app.msg = tr!("Nothing found").into();
                }
                app.set_list(tr!("Results for \"{text}\"", text = text), lists[0].clone(), false, 0);
                app.result_lists.insert(app.list_id);
                app.found = Some(Found { list_id: app.list_id, tab: 0, lists, next, sel: [0; 4], prefs });
            }) as Apply)
        });
    }
    // The results, when they are what is on screen.
    pub fn results(&self) -> Option<&Found> {
        self.found.as_ref().filter(|f| self.tab == Tab::Search && f.list_id == self.list_id)
    }
    pub(super) fn results_tab(&mut self, to: usize) {
        if self.results().is_none() {
            return;
        }
        let sel = self.sel;
        let Some(f) = &mut self.found else { return };
        f.sel[f.tab] = sel;
        f.tab = to;
        self.items = f.lists[to].clone();
        self.sel = f.sel[to];
        self.clamp_sel();
    }
    pub(super) fn step_results_tab(&mut self, dir: usize) {
        let Some(tab) = self.results().map(|f| f.tab) else { return };
        self.results_tab((tab + dir) % KINDS.len());
    }
    // Near the end of a tab: the next page is asked for (of the three kinds in All, of one in the others), ranked like
    // the first and added under what is there. What you see does not move.
    pub(super) fn load_more_results(&mut self) {
        if self.results().is_none() || self.filtered().is_some() || self.sel + 5 < self.items.len() {
            return;
        }
        let Some(f) = &mut self.found else { return };
        let (id, tab) = (f.list_id, f.tab);
        let kinds: Vec<usize> = if tab == 0 { vec![0, 1, 2] } else { vec![tab - 1] };
        let tokens: Vec<(usize, String)> = kinds.into_iter().filter_map(|k| f.next[k].take().map(|t| (k, t))).collect(); // taken: asked once
        if tokens.is_empty() {
            return;
        }
        let (yt, tx, query) = (self.yt.clone(), self.tx.clone(), self.query.clone());
        std::thread::spawn(move || {
            let pages: Vec<(usize, String, Result<(Vec<Item>, Option<String>), String>)> = std::thread::scope(|s| {
                let (yt, query) = (&yt, &query);
                tokens
                    .iter()
                    .map(|(kind, token)| s.spawn(move || (*kind, token.clone(), yt.page(*kind, query, Some(token)))))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .filter_map(|t| t.join().ok())
                    .collect()
            });
            let _ = tx.send(Msg::Apply(Box::new(move |app: &mut App| {
                let Some(f) = app.found.as_mut().filter(|f| f.list_id == id) else { return };
                let mut fresh: [Vec<Item>; 3] = Default::default();
                let mut failed = None;
                for (kind, token, page) in pages {
                    match page {
                        Ok((rows, next)) => {
                            let have: HashSet<&str> = f.lists[kind + 1].iter().map(|t| t.id.as_str()).collect();
                            let rows: Vec<Item> = rows.into_iter().filter(|t| !have.contains(t.id.as_str())).collect();
                            f.next[kind] = next.filter(|_| !rows.is_empty());
                            fresh[kind] = rows;
                        }
                        Err(e) => {
                            f.next[kind] = Some(token); // asked again later
                            failed = Some(e);
                        }
                    }
                }
                let [songs, albums, artists] = fresh;
                let more = find::tabs(&app.query, songs, albums, artists, &f.prefs);
                let have: HashSet<String> = f.lists[0].iter().map(|t| t.id.clone()).collect();
                let all: Vec<Item> = more[0].iter().filter(|t| !have.contains(&t.id)).cloned().collect();
                for (i, rows) in more.iter().enumerate().skip(1) {
                    f.lists[i].extend(rows.iter().cloned());
                }
                f.lists[0].extend(all.clone());
                if app.list_id == id {
                    app.items.extend(if tab == 0 { all } else { more[tab].clone() });
                }
                if let Some(e) = failed {
                    app.msg = tr!("Loading more failed: {e}", e = e);
                }
            })));
        });
    }
}
