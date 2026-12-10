// Auto-like (E): left on, the microphone listens every so often and every new song it recognises gets a like and goes
// into a playlist of this session. Its panel looks like e's and says the last song heard; Esc hides it and it goes on
// behind whatever you are doing, with the player's title saying it is on.
use crate::i18n::tr;
use crate::listen::application::{self, Found};
use crate::listen::domain::{self, AutoSession, Catalog, Failure, Meter, RATE, REST};
use crate::listen::infrastructure::youtube::YouTubeMusic;
use std::sync::atomic::{AtomicBool, Ordering};
use super::*;

pub struct AutoLike {
    cancel: Arc<AtomicBool>,
    session: AutoSession,
    next: Instant,                   // when to listen again
    pub listening: bool,             // a round is under way
    pub meter: Arc<Mutex<Meter>>,    // of that round
    pub shown: bool,                 // its panel is open
    pub started: Instant,            // the animation's clock
    pub last: Option<String>,        // the last song recognised
    playlist: Option<(i64, String)>, // made with the first like
    drawn: Instant,
}

impl AutoLike {
    pub fn liked(&self) -> usize {
        self.session.liked
    }
    pub fn playlist_name(&self) -> Option<&str> {
        self.playlist.as_ref().map(|p| p.1.as_str())
    }
    // Seconds until it listens again.
    pub fn wait(&self) -> u64 {
        self.next.saturating_duration_since(Instant::now()).as_secs_f64().ceil() as u64
    }
}

// "Auto-like 2026-12-09 21:30"
fn playlist_title() -> String {
    let t = crate::platform::local_time(crate::db::now_ms() / 1000);
    format!("Auto-like {:04}-{:02}-{:02} {:02}:{:02}", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min)
}

impl App {
    // E: starts it; with it on, opens its panel, and from the panel stops it.
    pub(super) fn toggle_auto_like(&mut self) {
        if let Some(auto) = &mut self.auto {
            if !auto.shown {
                auto.shown = true;
                return self.show_lists();
            }
            return self.stop_auto_like();
        }
        self.show_lists();
        // it is for the music around you, not for what rymus plays
        if self.pos >= 0 && !self.paused {
            self.cmd(json!(["set_property", "pause", true]));
            self.paused = true;
        }
        let now = Instant::now();
        self.auto = Some(AutoLike { cancel: Arc::new(AtomicBool::new(false)), session: Default::default(), next: now, listening: false, meter: Default::default(), shown: true, started: now, last: None, playlist: None, drawn: now });
        self.msg.clear();
        self.note.clear();
        self.auto_tick();
    }

    fn stop_auto_like(&mut self) {
        let Some(auto) = self.auto.take() else { return };
        auto.cancel.store(true, Ordering::Relaxed);
        let n = auto.session.liked;
        self.set_note(match auto.playlist {
            Some((_, name)) => tr!("Auto-like off · {n} songs in the playlist {name}", n = n, name = name),
            None => tr!("Auto-like off · no new songs").into(),
        });
    }

    // The keys while its panel is open: E stops it, Esc hides the panel, Enter opens the playlist. q still quits.
    pub(super) fn auto_key(&mut self, code: KeyCode) -> bool {
        let Some(auto) = self.auto.as_mut().filter(|a| a.shown) else { return false };
        match code {
            KeyCode::Char('E') => self.stop_auto_like(),
            KeyCode::Esc | KeyCode::Backspace => auto.shown = false,
            KeyCode::Enter => {
                if let Some((id, name)) = auto.playlist.clone() {
                    auto.shown = false;
                    self.show_saved(id, name);
                }
            }
            KeyCode::Char('q') => return false,
            _ => {}
        }
        true
    }

    // The panel moves like e's while it listens, and once a second while it rests.
    pub(super) fn auto_redraw(&mut self) -> bool {
        let Some(auto) = self.auto.as_mut().filter(|a| a.shown) else { return false };
        let every = Duration::from_millis(if auto.listening { 66 } else { 500 });
        let due = auto.drawn.elapsed() >= every;
        if due {
            auto.drawn = Instant::now();
        }
        due
    }

    // Starts a round when it is time for one. True when it did.
    pub(super) fn auto_tick(&mut self) -> bool {
        let playing = self.pos >= 0 && !self.paused;
        let one_shot = self.listening.is_some();
        let Some(auto) = &mut self.auto else { return false };
        if auto.listening || Instant::now() < auto.next {
            return false;
        }
        // while rymus plays (or e is listening) it waits its turn
        if playing || one_shot {
            auto.next = Instant::now() + REST;
            return false;
        }
        auto.listening = true;
        auto.meter = Default::default();
        let (cancel, meter) = (auto.cancel.clone(), auto.meter.clone());
        let (catalog, tx) = (YouTubeMusic(self.yt.clone()), self.tx.clone());
        std::thread::spawn(move || {
            let result = super::listen::ports().and_then(|(mut microphone, mut recognizer)| {
                application::find_song(microphone.as_mut(), recognizer.as_mut(), &catalog, &cancel, &meter)
            });
            // how much of the song is left, to know when the next one starts
            let left = result.as_ref().ok().and_then(Option::as_ref).filter(|f| f.exact).and_then(|f| {
                let listened = meter.lock().unwrap_or_else(|e| e.into_inner()).samples / RATE;
                domain::left(catalog.length(f.versions.first()?)?, f.song.position?, listened as u64)
            });
            let _ = tx.send(Msg::Apply(Box::new(move |app: &mut App| {
                if !cancel.load(Ordering::Relaxed) {
                    app.auto_heard(result, left);
                }
            })));
        });
        true
    }

    fn auto_heard(&mut self, result: Result<Option<Found>, Failure>, left: Option<u64>) {
        let playing = self.pos >= 0 && !self.paused;
        let Some(auto) = &mut self.auto else { return };
        auto.listening = false;
        auto.next = Instant::now() + domain::rest(left);
        let found = match result {
            Ok(found) => {
                auto.session.worked();
                found
            }
            Err(failure) => {
                if auto.session.failed(&failure) {
                    self.auto = None;
                    self.msg = tr!("Auto-like off. {why}", why = super::listen::say(failure));
                }
                return;
            }
        };
        // if rymus started playing meanwhile, what was heard may be rymus
        let Some(found) = found.filter(|_| !playing) else { return };
        auto.last = Some(found.song.name());
        // a like is only given when the catalogue has that very song, not just something like it
        let Some(song) = found.versions.into_iter().next().filter(|_| found.exact) else { return };
        // never takes a like back, nor likes what you disliked
        if self.likes.contains(&song.id) || self.dislikes.contains(&song.id) {
            return;
        }
        self.rate(true, Some(song.clone()));
        let Some(auto) = &mut self.auto else { return };
        auto.session.liked += 1;
        match &auto.playlist {
            Some((id, _)) => {
                self.db.add_to_playlist(*id, &song);
            }
            None => {
                let name = playlist_title();
                auto.playlist = self.db.create_playlist(&name, None, &[song]).map(|id| (id, name));
            }
        }
        self.playlists_changed();
    }

    // What the player's title says while it is on.
    pub fn auto_label(&self) -> Option<String> {
        let auto = self.auto.as_ref()?;
        let n = auto.session.liked;
        Some(if auto.listening { tr!("● auto-like listening · {n}", n = n) } else { tr!("auto-like on · {n}", n = n) })
    }

    // A test does not wait for the rest between rounds.
    #[cfg(test)]
    pub fn auto_round_now(&mut self) {
        if let Some(auto) = &mut self.auto {
            auto.next = Instant::now();
        }
        self.auto_tick();
    }
    #[cfg(test)]
    pub fn auto_listening(&self) -> bool {
        self.auto.as_ref().is_some_and(|a| a.listening)
    }
}
