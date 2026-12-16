// Talking to mpv: its events, the settings it applies, what was heard (for Stats), and the queue it plays.
use crate::i18n::tr;
use super::*;

// How many upcoming songs get their address ahead of time, and how long after a song starts (and between two of them).
const AHEAD: usize = 2;
const AHEAD_GAP: Duration = Duration::from_secs(5);

impl App {
    // + and -: five percent of loudness louder or quieter (loudness.rs). What is shown moves at once, so keys pressed
    // faster than mpv answers still add up.
    pub(super) fn step_volume(&mut self, up: bool) {
        let to = crate::loudness::step(self.vol, up);
        self.vol = to;
        self.cmd(json!(["set_property", "volume", crate::loudness::to_engine(to as f64)]));
    }

    pub(super) fn cmd(&mut self, command: Value) {
        let filters = command[0] == "af";
        self.mpv.cmd(command);
        if filters {
            self.sync_eq(); // in case mpv rebuilt the equalizer flat
        }
    }
    // The measuring filter is the most expensive thing in the player (it measures 33 channels every frame: about a tenth of
    // a core, with mpv's whole load at 1% without it), so it is in only while the visualizer is on. But putting a filter in
    // or taking it out stops the song for a moment: a change made while a song plays waits for the next one, which starts
    // anyway. Adding it when it is there already changes nothing.
    // Off → the whole queue → this song → off.
    pub(super) fn cycle_repeat(&mut self) {
        let (next, all, one, note) = match self.repeat {
            Repeat::Off => (Repeat::All, "inf", "no", tr!("Repeat: the whole queue")),
            Repeat::All => (Repeat::One, "no", "inf", tr!("Repeat: this song")),
            Repeat::One => (Repeat::Off, "no", "no", tr!("Repeat off")),
        };
        self.repeat = next;
        self.cmd(json!(["set_property", "loop-playlist", all]));
        self.cmd(json!(["set_property", "loop-file", one]));
        self.set_note(note.into());
    }
    pub(super) fn apply_wave(&mut self, between_songs: bool) {
        if !self.wave {
            self.bands = [0.0; BANDS];
        }
        if self.wave == self.viz_on || (!between_songs && self.now().is_some() && !self.paused) {
            return;
        }
        self.cmd(if self.wave { json!(["af", "add", viz::filter(&self.mpv.viz)]) } else { json!(["af", "remove", "@viz"]) });
        self.viz_on = self.wave;
    }
    pub(super) fn apply_setting(&mut self, key: &str, v: &str) {
        match key {
            "wave" => {
                self.wave = v == "on";
                self.apply_wave(false);
            }
            "fade" => {
                self.fade = config::fade_secs(v);
                self.apply_fade();
            }
            "channels" => self.sync_eq(), // a command to the filter already there: no gap
            "vizstyle" => self.viz_style = config::choices("vizstyle").iter().position(|c| *c == v).unwrap_or(0),
            "mode" => crate::ui::set_light(v == "light"),
            "language" => crate::i18n::set(v),
            "accent" => self.accent = config::accent(v),
            "player" => self.player_top = v == "top",
            "border" => crate::ui::set_border(config::choices("border").iter().position(|c| *c == v).unwrap_or(0)),
            "pixel" => self.kitty = cover::supported() && v == "off", // the half-block drawing is used wherever kitty is false
            "normalize" => self.cmd(if v == "on" { json!(["af", "add", config::NORMALIZE]) } else { json!(["af", "remove", "@norm"]) }),
            "library" => self.scan_library(),
            "quality" => {
                self.format = config::format(v);
                self.cmd(json!(["set_property", "ytdl-format", self.format])); // tracks yt-dlp has not resolved yet
            }
            _ => {}
        }
    }
    pub(super) fn apply_fade(&mut self) {
        self.cmd(json!(["af", "add", config::FADE])); // the same one again changes nothing
        if self.fade == 0.0 {
            self.stop_tails();
            self.unfade();
        }
    }
    fn unfade(&mut self) {
        if std::mem::take(&mut self.faded) {
            self.cmd(json!(["af-command", "fade", "volume", "1", "volume@fade"]));
        }
    }
    pub(super) fn stop_tails(&mut self) {
        for mut t in [self.tail.take(), self.fading.take()].into_iter().flatten() {
            t.stop();
        }
    }
    // Crossfade: 20 s ahead (yt-dlp needs a while) a second mpv waits paused on this song's last seconds; there it
    // plays them fading out while this one moves on to the next song, fading in.
    fn crossfade(&mut self, p: f64) {
        let Some(at) = config::fade_at(self.fade, self.dur) else { return };
        let next = usize::try_from(self.pos).is_ok_and(|pos| pos + 1 < self.queue.len());
        if !next || self.crossing || p < at - 20.0 {
            return;
        }
        if p < at {
            if self.tail.is_none() {
                // the stream yt-dlp already found: no wait, and only the last seconds are fetched again
                let Some(url) = self.now().map(|t| self.streams.get(&t.uid).cloned().unwrap_or_else(|| self.source(t))) else { return };
                // the same sound as the main player: its equalizer and loudness, set once
                let mut filters = format!("lavfi=[{}],", crate::eq::graph(&self.eq_current().1, self.mono()));
                if config::value(&self.db, "normalize") == "on" {
                    filters.push_str("lavfi=[dynaudnorm=f=500],");
                }
                self.tail = Mpv::tail(&url, self.format, at, self.fade, crate::loudness::to_engine(self.vol as f64), &filters).ok();
            }
            return;
        }
        let Some(mut tail) = self.tail.take() else { return };
        // a seek past the start would replay what was just heard; a player that never came up has nothing to play
        if p > at + 1.0 || !tail.try_connect() {
            return tail.stop();
        }
        tail.cmd(json!(["set_property", "pause", false]));
        if let Some(mut old) = self.fading.replace(tail) {
            old.stop();
        }
        self.cmd(json!(["af-command", "fade", "volume", config::fade_in(self.fade), "volume@fade"]));
        self.faded = true;
        self.crossing = true;
        self.cmd(json!(["playlist-next"]));
    }
    pub(super) fn pick_setting(&mut self, key: &str, v: &str) {
        if let Some(v) = config::choose(&self.db, key, v) {
            self.apply_setting(key, v);
            self.settings = config::rows(&self.db);
            if let Some(i) = self.settings.iter().position(|r| r.id == key) {
                self.sel = i;
                self.config_menu = false;
            }
        }
    }
    pub(super) fn change_setting(&mut self, dir: i64) {
        let Some(it) = self.cur().filter(|i| i.kind == Kind::Setting).cloned() else { return };
        let v = config::step(&self.db, &it.id, dir);
        self.apply_setting(&it.id, v);
        self.settings = config::rows(&self.db);
        self.set_note(format!("{}: {}", crate::i18n::t(config::label(&it.id)), crate::i18n::t(v)));
    }
    pub(super) fn save_heard(&self, skipped: bool) {
        if let Some(id) = self.play_id {
            let duration = (self.play_dur > 0.0).then(|| self.play_dur.round() as i64);
            self.db.end_play(id, self.heard.round() as i64, duration, skipped);
        }
    }
    // A skip: you moved on (mpv reports "stop") before 30 s of a song that is longer than that.
    pub(super) fn log_end(&mut self, reason: &str) {
        self.save_heard(reason == "stop" && self.heard < 30.0 && !(self.play_dur > 0.0 && self.play_dur < 40.0));
        self.play_id = None;
    }

    // The song that was sounding is over: "played" if it reached its end, "skipped" if you moved on before.
    fn song_over(&mut self, reason: &str) {
        let event = match reason {
            "eof" => "played",
            "stop" if self.crossing => "played", // the crossfade moves on while the last seconds still sound
            "stop" => "skipped",
            _ => return, // quitting, or it could not be played
        };
        if let Some(t) = self.sounding.take() {
            let extra = json!({"seconds": self.heard.round() as i64, "duration": self.play_dur.round() as i64});
            self.hook(event, &t, extra);
        }
    }

    // False when nothing on screen changed.
    pub(super) fn on_mpv(&mut self, e: &Value) -> bool {
        match e["event"].as_str().unwrap_or("") {
            "property-change" => {
                let v = &e["data"];
                match e["name"].as_str().unwrap_or("") {
                    "audio-pts" => {
                        self.apos = v.as_f64().map(|p| (p, Instant::now())); // the position being heard
                        self.reloaded = false;
                        return false;
                    }
                    "time-pos" => {
                        // seconds actually heard: small steps forward count, seeks (big jumps) do not
                        if let (Some(raw), Some(p)) = (self.raw_pos, v.as_f64()) {
                            let step = p - raw;
                            if step > 0.0 && step < 2.0 {
                                let before = (self.heard / 5.0).floor();
                                self.heard += step;
                                if (self.heard / 5.0).floor() != before {
                                    self.save_heard(false); // every 5 s, so stats are live
                                }
                            }
                        }
                        self.raw_pos = v.as_f64();
                        if let Some(p) = self.raw_pos {
                            self.crossfade(p);
                        }
                        let t = v.as_f64().unwrap_or(0.0).floor() as i64;
                        if t == self.time {
                            return false;
                        }
                        self.time = t;
                    }
                    "duration" => {
                        self.dur = v.as_f64().unwrap_or(0.0);
                        if self.dur > 0.0 && self.dur != self.play_dur {
                            self.play_dur = self.dur;
                        }
                    }
                    "pause" => {
                        self.paused = v.as_bool().unwrap_or(false);
                        self.resumed = Instant::now();
                        if let Some(f) = &mut self.fading {
                            f.cmd(json!(["set_property", "pause", self.paused])); // the fade-out pauses with you
                        }
                    }
                    // mpv says "inf", a count, or false
                    "loop-file" | "loop-playlist" => {
                        let on = !matches!(v, Value::Bool(false) | Value::Null) && v != "no";
                        let one = e["name"] == "loop-file";
                        self.repeat = match (one, on, self.repeat) {
                            (true, true, _) => Repeat::One,
                            (false, true, Repeat::Off) => Repeat::All,
                            (true, false, Repeat::One) => Repeat::Off,
                            (false, false, Repeat::All) => Repeat::Off,
                            (_, _, r) => r,
                        };
                    }
                    "volume" => {
                        if let Some(v) = v.as_f64() {
                            // mpv's number, shown as the loudness it sounds like
                            self.vol = crate::loudness::from_engine(v).round() as i64;
                            self.db.set_setting("loudness", &self.vol.to_string());
                            for t in [&mut self.tail, &mut self.fading].into_iter().flatten() {
                                if t.try_connect() {
                                    t.cmd(json!(["set_property", "volume", v])); // the crossfade's end follows you
                                }
                            }
                        }
                    }
                    "playlist-pos" => {
                        self.pos = v.as_i64().unwrap_or(-1);
                        self.time = 0;
                        self.dur = 0.0;
                        self.apply_wave(true); // a new song starts: the time to put the measuring filter in or take it out
                        // after a restart the song was already loaded: it is the one being counted
                        if self.sounding.is_none() && self.play_id.is_some() {
                            self.sounding = self.now().cloned();
                        }
                    }
                    _ => return false,
                }
            }
            "start-file" => {
                // a song you chose comes in at once, and what was fading out stops
                if !std::mem::take(&mut self.crossing) {
                    self.stop_tails();
                    self.unfade();
                }
                self.loading = true;
                self.settled = false;
                self.entry = e["playlist_entry_id"].as_i64();
                self.msg.clear();
                self.play_dur = 0.0;
            }
            "client-message" if e["args"][0] == "rymus-like" => {
                let t = self.now().cloned();
                if t.is_some() {
                    self.rate(true, t);
                }
            }
            "file-loaded" => {
                self.loading = false;
                self.halted = None;
                self.tell_now();
                self.sleep_on_song();
                self.heard = 0.0;
                self.raw_pos = None;
                self.sounding = self.now().cloned();
                if let Some(t) = &self.sounding {
                    self.play_id = Some(self.db.start_play(t, now_ms()));
                    self.hook("playing", t, json!({}));
                }
                self.sync_eq();
                self.settled = true;
                self.apply_swaps();
                // a song that came from YouTube just now: it is answering
                if self.refused.is_some() && self.now().is_some_and(|t| self.source(t) == track_url(t) && !self.direct.contains(&t.id)) {
                    self.answered();
                }
                self.ahead_at = Instant::now() + AHEAD_GAP;
                self.preload();
                self.keep_going();
                if self.tab == Tab::Home {
                    self.load_home();
                    self.clamp_sel();
                }
            }
            "end-file" => {
                self.settled = false;
                let reason = e["reason"].as_str().unwrap_or("");
                self.song_over(reason);
                self.log_end(reason);
                // The song of a queue that was just replaced: it was counted above, but it says nothing about the
                // new queue. Read as the new queue's end it set `pos` to -1 while the new song loaded, and the
                // preload then swapped that very song out from under mpv (it never played).
                if e["playlist_entry_id"].as_i64().is_some_and(|id| self.replaced == Some(id)) {
                    return true;
                }
                self.loading = false;
                if reason == "error" {
                    // once more with yt-dlp of our own, which also says why when it cannot
                    let failed = usize::try_from(self.pos).ok().and_then(|p| self.queue.get(p)).cloned();
                    self.mpv.log_said();
                    match failed {
                        // known to be refusing: no second request to hear it again
                        Some(t) if self.refused.is_some() && !self.downloaded(&t.id) => self.halt(&t),
                        Some(t) if !self.downloaded(&t.id) && self.retried.insert(t.id.clone()) => self.retry(t),
                        Some(t) => self.msg = tr!("Could not play {title}", title = t.title),
                        None => self.msg = tr!("Playback error: {a}", a = e["file_error"].as_str().unwrap_or("unknown")),
                    }
                }
                if reason != "redirect" && reason != "error" && self.pos >= self.queue.len() as i64 - 1 {
                    self.pos = -1;
                }
            }
            _ => return false,
        }
        true
    }

    // Once something plays, the last session's row leaves Home.
    pub(super) fn drop_resume_row(&mut self) {
        self.session = None;
        for (column, pane) in [PaneId::Left, PaneId::Right].into_iter().enumerate() {
            let list = if column == 0 { &mut self.home_left } else { &mut self.home_right };
            let Some(at) = list.iter().position(|t| t.kind == Kind::Resume) else { continue };
            list.remove(at);
            let sel = if self.tab == Tab::Home && self.home_focus == pane { &mut self.sel } else { &mut self.home_sel[column] };
            if *sel > at {
                *sel -= 1;
            }
        }
        if self.tab == Tab::Home {
            self.clamp_sel();
        }
    }

    pub(super) fn set_queue(&mut self, mut tracks: Vec<Item>) {
        for t in &mut tracks {
            t.uid = self.id();
        }
        self.generation += 1;
        self.removed.clear();
        self.endless = false;
        self.queue = tracks;
        self.direct.clear();
        self.streams.clear();
        self.swaps.clear();
        self.replaced = self.entry; // its end-file is still to come
        self.settled = false;
        self.pos = 0;
        self.loading = true;
        self.paused = false;
    }
    // What the player opens for a song.
    pub(super) fn source(&self, t: &Item) -> String {
        match self.downloads.files.get(&t.id).filter(|f| f.is_file()) {
            Some(file) => file.to_string_lossy().into_owned(),
            None => crate::ytdlp::known(&track_url(t), self.format).unwrap_or_else(|| track_url(t)),
        }
    }
    pub(super) fn play(&mut self, tracks: Vec<Item>) {
        // songs you added and have not heard yet: from the queue, or from the last run if nothing has played in this one
        let waiting: Vec<Item> = match (&self.session, self.queue.is_empty(), usize::try_from(self.pos)) {
            (Some(s), true, _) => s.queue.iter().skip(1).cloned().collect(),
            (_, _, Ok(pos)) => self.queue.iter().skip(pos + 1).cloned().collect(),
            _ => vec![],
        };
        let tracks = with_added(tracks.into_iter().map(|t| Item { origin: Origin::List, ..t }).collect(), &waiting);
        self.drop_resume_row();
        self.set_queue(tracks);
        let urls: Vec<String> = self.queue.iter().map(|t| self.source(t)).collect();
        for (i, url) in urls.iter().enumerate() {
            self.cmd(json!(["loadfile", url, if i > 0 { "append" } else { "replace" }]));
        }
        self.cmd(json!(["set_property", "pause", false]));
    }
    // Continue the previous run: from the saved track and second onward.
    pub(super) fn resume(&mut self) {
        let Some(s) = self.session.take() else { return };
        self.drop_resume_row();
        self.set_queue(s.queue);
        self.endless = s.endless;
        let urls: Vec<String> = self.queue.iter().map(|t| self.source(t)).collect();
        for (i, url) in urls.iter().enumerate() {
            let command = if i > 0 { json!(["loadfile", url, "append"]) } else { json!(["loadfile", url, "replace", -1, format!("start={}", s.time)]) };
            self.cmd(command);
        }
        self.cmd(json!(["set_property", "pause", false]));
    }

    pub(super) fn save_session(&self) {
        if self.queue.is_empty() {
            return; // never played this run: keep whatever was saved
        }
        let value = if self.pos >= 0 {
            let queue: Vec<Value> = self
                .queue
                .iter()
                .skip(self.pos as usize)
                .take(500)
                .map(item_json)
                .collect();
            json!({"queue": queue, "pos": 0, "time": self.time, "endless": self.endless}).to_string()
        } else {
            String::new() // finished playing: nothing to resume
        };
        self.db.set_setting("session", &value);
    }

    pub fn shutdown(&mut self) {
        self.stop_tails();
        self.save_session();
        if self.detach && self.pos >= 0 {
            return self.leave_playing();
        }
        self.log_end("quit");
        self.mpv.stop();
    }
    // `Q`: the player goes on by itself, and the next run picks it up.
    pub(super) fn leave_playing(&mut self) {
        self.save_heard(false);
        let queue: Vec<Value> = self.queue.iter().map(item_json).collect();
        // a restart is back within a second, so the song being counted stays counted
        let counting = self.play_id.filter(|_| self.restart).map(|id| json!({"id": id, "heard": self.heard, "duration": self.play_dur}));
        let state = json!({"sock": self.mpv.path, "viz": self.mpv.viz, "queue": queue, "endless": self.endless, "counting": counting});
        self.db.set_setting("detached", &state.to_string());
        // the filters stay as they are: changing them is heard. The fade-in is undone: alone, every song would come in slowly
        self.unfade();
        if !self.mpv.keep_measurements_read() {
            self.cmd(json!(["af", "remove", "@viz"])); // nobody would read it, and the audio would stall
        }
        self.cmd(json!(["set_property", "idle", "no"])); // ends by itself when the queue does
        std::thread::sleep(Duration::from_millis(200)); // let it read all that before the socket closes
    }
    // Take over from where `Q` left: the queue is mpv's playlist entry by entry; the rest it reports itself.
    pub fn reattach(&mut self, left: Detached) {
        let mut queue = left.queue;
        for t in &mut queue {
            t.uid = self.id();
        }
        self.queue = queue;
        self.endless = left.endless;
        self.session = None;
        if let Some((id, heard, duration)) = left.counting {
            (self.play_id, self.heard, self.play_dur) = (Some(id), heard, duration);
        }
        self.viz_on = true; // the player left playing still has its measuring filter, whatever the setting says now
        self.settled = true; // mpv is in the middle of a song it loaded before
        self.cmd(json!(["set_property", "idle", "yes"]));
        self.cmd(json!(["script-message", crate::platform::BACK])); // we read the measurements again
    }

    // Resolve the stream URL of every upcoming track with yt-dlp (one at a time) and swap it into mpv's playlist, so
    // mpv can prefetch it and jumping to a queued track starts in under a second.
    pub(super) fn preload(&mut self) {
        if cfg!(test) {
            return; // tests never run yt-dlp
        }
        // refused for now, or a song ago: hopping from song to song asks only for the ones you stop at
        self.ahead = self.refused.is_none() && Instant::now() < self.ahead_at;
        if self.refused.is_some() || self.ahead {
            return;
        }
        let mut i = (self.pos + 1).max(0) as usize;
        // only the next ones: a playlist can hold hundreds of songs, the addresses expire after some hours, and every
        // one asked for and not played counts against you at YouTube
        let end = self.queue.len().min((self.pos + 1).max(0) as usize + AHEAD);
        while i < end && self.resolving.is_empty() {
            let t = &self.queue[i];
            let waiting = self.swaps.iter().any(|(_, uid, _)| *uid == t.uid);
            if !self.direct.contains(&t.id) && !self.resolving.contains(&t.id) && !waiting && self.source(t) == track_url(t) {
                self.ahead_at = Instant::now() + AHEAD_GAP;
                self.resolving.insert(t.id.clone());
                let (id, uid, url, tx, format) = (t.id.clone(), t.uid, track_url(t), self.tx.clone(), self.format);
                std::thread::spawn(move || {
                    let got = crate::ytdlp::resolve(&url, format);
                    if got.as_ref().is_err_and(|why| crate::ytdlp::refused(why)) {
                        let _ = tx.send(Msg::Apply(Box::new(|app: &mut App| app.refuse())));
                    }
                    let url = got.ok(); // a failure is told if it fails again when it plays
                    let _ = tx.send(Msg::Resolved { id, uid, url });
                });
            }
            i += 1;
        }
    }
    // A song that did not load (an old address, a yt-dlp hiccup): asked for again. mpv went on to the next one
    // meanwhile; when the audio is found it goes back to it, else the note says why.
    fn retry(&mut self, t: Item) {
        self.set_note(tr!("{title} did not load · trying again…", title = t.title));
        let (tx, url, format) = (self.tx.clone(), track_url(&t), self.format);
        crate::ytdlp::forget(&url); // the address it had may be what failed
        std::thread::spawn(move || {
            let got = crate::ytdlp::resolve(&url, format);
            let _ = tx.send(Msg::Apply(Box::new(move |app: &mut App| app.retried(t, got))));
        });
    }
    fn retried(&mut self, t: Item, got: Result<String, String>) {
        let Some(idx) = self.queue.iter().position(|q| q.uid == t.uid) else { return }; // taken off the queue meanwhile
        match got {
            Ok(url) => {
                self.direct.insert(t.id.clone());
                self.streams.insert(t.uid, url.clone());
                self.cmd(json!(["playlist-remove", idx]));
                self.cmd(json!(["loadfile", url, "insert-at", idx]));
                // back to it, unless you chose something else in the meantime
                if [idx as i64, idx as i64 + 1, -1].contains(&self.pos) {
                    self.cmd(json!(["playlist-play-index", idx]));
                }
                self.set_note(tr!("Playing {title} at the second try", title = t.title));
            }
            Err(why) => {
                self.note.clear();
                if crate::ytdlp::refused(&why) {
                    return self.halt(&t);
                }
                self.msg = tr!("Could not play {title}: {why}", title = t.title, why = why);
            }
        }
    }
    pub(super) fn resolved(&mut self, id: String, uid: u64, url: Option<String>) {
        self.resolving.remove(&id);
        match url.filter(|u| !u.is_empty()) {
            Some(url) if self.safe_to_swap() => self.swap_in(id, uid, url),
            Some(url) => self.swaps.push((id, uid, url)), // mpv is moving: once it has loaded the next song
            None if self.refused.is_some() => {} // nothing to do with the song
            None => {
                self.direct.insert(id); // do not retry a failing track forever
            }
        }
        self.preload();
    }
    // Swapping an entry is taking it out and putting the new address in its place. Taking out the entry mpv is on
    // stops it and goes on to the next, with the swapped one left behind: so only when mpv sits on a loaded song,
    // not in the last seconds of it (it may already be on the next), and never at or before `pos`.
    fn safe_to_swap(&self) -> bool {
        let ending = self.dur > 0.0 && self.raw_pos.is_some_and(|p| self.dur - p < 3.0);
        self.settled && self.pos >= 0 && !ending
    }
    fn swap_in(&mut self, id: String, uid: u64, url: String) {
        // the queue may have changed while yt-dlp ran; an entry already reached plays from YouTube's address
        let Some(idx) = self.queue.iter().position(|t| t.uid == uid).filter(|&i| i as i64 > self.pos) else { return };
        self.direct.insert(id);
        self.streams.insert(uid, url.clone());
        self.cmd(json!(["playlist-remove", idx]));
        self.cmd(json!(["loadfile", url, "insert-at", idx]));
    }
    pub(super) fn apply_swaps(&mut self) {
        for (id, uid, url) in std::mem::take(&mut self.swaps) {
            self.swap_in(id, uid, url);
        }
    }

    // ---------- queue editing (queue mirrors mpv's playlist, entry by entry) ----------
    pub(super) fn queue_track(&mut self, mut t: Item, next: bool) {
        t.uid = self.id();
        t.origin = Origin::Added;
        let url = self.source(&t);
        let at = add_position(&self.queue, self.pos, next);
        if at < self.queue.len() {
            self.queue.insert(at, t);
            self.cmd(json!(["loadfile", url, "insert-at", at]));
        } else {
            self.queue.push(t);
            self.cmd(json!(["loadfile", url, "append-play"])); // plays right away if nothing is playing
        }
        self.preload();
    }
}
