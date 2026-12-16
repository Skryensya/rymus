// When YouTube takes this connection for a bot it refuses every song, and asking again and again keeps it that way. So
// the queue stops, your downloads are offered instead, nothing is asked for ahead of time, and one single question is
// made after 5 minutes, then 10, 20, 40… until it answers. It is remembered between runs: opening rymus again does not
// start over.
use crate::i18n::tr;
use super::*;

const WAITS: [i64; 7] = [5, 10, 20, 40, 80, 160, 240]; // minutes
const ANY_SONG: &str = "dQw4w9WgXcQ"; // asked about when there is no song waiting, or the one waiting is the problem

pub struct Refused {
    step: usize,
    next: i64, // when to ask again, in ms
    asking: bool,
    any: bool, // ask about ANY_SONG
}

fn wait(step: usize) -> i64 {
    WAITS[step.min(WAITS.len() - 1)] * 60_000
}

impl Refused {
    // From what the last run left: "step next".
    pub fn read(saved: &str) -> Option<Refused> {
        let (step, next) = saved.split_once(' ')?;
        let step: usize = step.parse().ok()?;
        // never further away than its wait, whatever the clock did meanwhile
        Some(Refused { step, next: next.parse::<i64>().ok()?.min(now_ms() + wait(step)), asking: false, any: false })
    }
    fn at(&self) -> String {
        let t = crate::platform::local_time(self.next / 1000);
        format!("{:02}:{:02}", t.tm_hour, t.tm_min)
    }
}

impl App {
    fn save_refused(&self) {
        self.db.set_setting("youtube_refused", &self.refused.as_ref().map_or(String::new(), |r| format!("{} {}", r.step, r.next)));
    }
    // A refusal while one is already known changes nothing: the question is still due when it was.
    pub(super) fn refuse(&mut self) {
        if self.refused.is_none() {
            self.refused = Some(Refused { step: 0, next: now_ms() + wait(0), asking: false, any: false });
            self.save_refused();
        }
    }
    fn say_refused(&mut self) {
        if let Some(r) = &self.refused {
            self.msg = tr!("YouTube takes rymus for a bot and plays nothing for now · it will be asked again at {time}", time = r.at());
        }
    }
    // The queue stops at `t` instead of running to its end, one refused request after another. A song that did load (a
    // downloaded one) goes on playing.
    pub(super) fn halt(&mut self, t: &Item) {
        self.refuse();
        self.retried.remove(&t.id); // trying it again later counts as the first time
        if self.settled {
            return;
        }
        let place = |uid: u64| self.queue.iter().position(|q| q.uid == uid);
        // the songs mpv went through meanwhile fail too: the first of them is the one to go back to
        let before = self.halted.and_then(place);
        if before.is_none_or(|at| place(t.uid).is_some_and(|i| i < at)) {
            self.halted = Some(t.uid);
        }
        self.cmd(json!(["stop", "keep-playlist"]));
        self.loading = false;
        self.say_refused();
        if before.is_none() {
            self.offer_downloads();
        }
    }
    fn kept(&self) -> Vec<Item> {
        self.db.downloaded_tracks().into_iter().filter(|t| self.downloads.files.get(&t.id).is_some_and(|f| f.is_file())).collect()
    }
    fn offer_downloads(&mut self) {
        let n = self.kept().len();
        if n == 0 || self.menu.is_some() || self.typing {
            return;
        }
        let Some(r) = &self.refused else { return };
        let items = vec![
            (tr!("Play your downloaded songs ({n})", n = n), Action::PlayDownloads),
            (tr!("Wait: it will be asked again at {time}", time = r.at()), Action::Nothing),
        ];
        self.menu = Some(Menu { title: tr!("YouTube is not answering").into(), items, sel: 0 });
    }
    pub(super) fn play_downloads(&mut self) {
        let songs = self.kept();
        if !songs.is_empty() {
            self.halted = None;
            self.play(songs);
        }
    }
    // Asks once when it is time.
    pub(super) fn refused_tick(&mut self) {
        let waiting = self.halted.and_then(|uid| self.queue.iter().find(|t| t.uid == uid)).map(track_url);
        let Some(r) = self.refused.as_mut().filter(|r| !r.asking && now_ms() >= r.next) else { return };
        r.asking = true;
        let any = format!("https://music.youtube.com/watch?v={ANY_SONG}");
        let url = waiting.filter(|_| !r.any).unwrap_or(any);
        let (tx, format) = (self.tx.clone(), self.format);
        std::thread::spawn(move || {
            let got = crate::ytdlp::resolve(&url, format);
            let _ = tx.send(Msg::Apply(Box::new(move |app: &mut App| app.asked(got))));
        });
    }
    fn asked(&mut self, got: Result<String, String>) {
        let Some(r) = &mut self.refused else { return }; // a song played meanwhile
        r.asking = false;
        match got {
            Ok(_) => return self.answered(),
            Err(why) if crate::ytdlp::refused(&why) => r.step = (r.step + 1).min(WAITS.len() - 1),
            Err(_) => r.any = true, // no network, or something with that song: it says nothing about the refusal
        }
        r.next = now_ms() + wait(r.step);
        self.save_refused();
        if self.halted.is_some() && self.pos < 0 {
            self.say_refused();
        }
    }
    // YouTube gives songs again.
    pub(super) fn answered(&mut self) {
        if self.refused.take().is_none() {
            return;
        }
        self.save_refused();
        crate::log::info("youtube", "answers again");
        let waiting = self.halted.and_then(|uid| self.queue.iter().find(|t| t.uid == uid)).map(|t| t.title.clone());
        if let Some(title) = waiting {
            self.msg.clear();
            self.set_note(tr!("YouTube answers again · Space plays {title}", title = title));
        } else {
            self.set_note(tr!("YouTube answers again").into());
        }
        self.note_until = Some(Instant::now() + Duration::from_secs(60)); // you may be away
        self.next_download();
        self.preload();
    }
}

#[cfg(test)]
impl App {
    pub fn ask_now(&mut self) {
        self.refused.as_mut().unwrap().next = 0;
        self.refused_tick();
    }
    pub fn refused_for(&self) -> Option<i64> {
        self.refused.as_ref().map(|r| (r.next - now_ms() + 30_000) / 60_000)
    }
}
