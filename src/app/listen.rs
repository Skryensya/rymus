// The screen's side of "what song is this?" (e): opens the panel, runs the use case (listen/) on a thread, and shows
// the song found as a list, to play, like, save or download like any other.
use crate::i18n::tr;
use crate::listen::application::{self, Found};
use crate::listen::domain::{Failure, Meter, Microphone, Recognizer};
use crate::listen::infrastructure::youtube::YouTubeMusic;
use std::sync::atomic::{AtomicBool, Ordering};
use super::*;

// The listening panel: open while it listens, and after if nothing came of it.
pub struct Listening {
    cancel: Arc<AtomicBool>,
    pub meter: Arc<Mutex<Meter>>,
    pub failed: Option<String>,
    pub started: Instant, // the animation's clock
    pub drawn: Instant,   // when the panel was last redrawn on its own
}

pub(super) type Ports = (Box<dyn Microphone>, Box<dyn Recognizer>);

#[cfg(not(test))]
pub(super) fn ports() -> Result<Ports, Failure> {
    use crate::listen::infrastructure::{ffmpeg::Ffmpeg, shazam::Shazam};
    Ok((Box::new(Ffmpeg::open()?), Box::new(Shazam::new())))
}
// A test never opens the microphone: it always hears the same song.
#[cfg(test)]
pub(super) fn ports() -> Result<Ports, Failure> {
    use crate::listen::domain::{Song, Sound, RATE};
    struct Same;
    impl Microphone for Same {
        fn next(&mut self) -> Sound {
            Sound::Heard(vec![1000; RATE])
        }
    }
    impl Recognizer for Same {
        fn hear(&mut self, _: &[i16]) {}
        fn recognise(&mut self) -> Result<Option<Song>, Failure> {
            Ok(Some(Song { title: "Result Two".into(), artist: "Band".into(), position: None }))
        }
    }
    Ok((Box::new(Same), Box::new(Same)))
}

pub(super) fn say(failure: Failure) -> String {
    let why = match failure {
        Failure::Silence => tr!("the microphone gives only silence: allow it for your terminal in System Settings").to_string(),
        Failure::Microphone(why) if why.is_empty() => tr!("the microphone could not be opened").to_string(),
        Failure::Microphone(why) | Failure::Service(why) => why,
    };
    tr!("Listening failed: {e}", e = why)
}

impl App {
    pub(super) fn listen(&mut self) {
        self.stop_listening();
        self.show_lists(); // the panel takes the place of whatever was open
        // the microphone must not hear rymus itself
        if self.pos >= 0 && !self.paused {
            self.cmd(json!(["set_property", "pause", true]));
            self.paused_to_listen = true;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let meter = Arc::new(Mutex::new(Meter::default()));
        self.listening = Some(Listening { cancel: cancel.clone(), meter: meter.clone(), failed: None, started: Instant::now(), drawn: Instant::now() });
        self.msg.clear();
        self.note.clear();
        let (catalog, tx) = (YouTubeMusic(self.yt.clone()), self.tx.clone());
        std::thread::spawn(move || {
            let result = ports().and_then(|(mut microphone, mut recognizer)| application::find_song(microphone.as_mut(), recognizer.as_mut(), &catalog, &cancel, &meter));
            let _ = tx.send(Msg::Apply(Box::new(move |app: &mut App| {
                if cancel.load(Ordering::Relaxed) {
                    return; // closed, or closed and started again
                }
                app.resume_after_listening();
                let failed = match result {
                    Ok(Some(found)) => {
                        app.listening = None;
                        return app.show_found(found);
                    }
                    Ok(None) => tr!("No song recognised").to_string(),
                    Err(failure) => say(failure),
                };
                if let Some(l) = &mut app.listening {
                    l.failed = Some(failed);
                }
            })));
        });
    }

    pub(super) fn stop_listening(&mut self) {
        if let Some(l) = self.listening.take() {
            l.cancel.store(true, Ordering::Relaxed);
            self.resume_after_listening();
        }
    }

    // The keys while the panel is open: Esc (or e while listening) closes it; once it has failed, e or Enter tries
    // again. q still quits; the rest do nothing.
    pub(super) fn listening_key(&mut self, code: KeyCode) -> bool {
        let Some(failed) = self.listening.as_ref().map(|l| l.failed.is_some()) else { return false };
        match code {
            KeyCode::Char('e') | KeyCode::Enter if failed => self.listen(),
            KeyCode::Char('e') | KeyCode::Esc | KeyCode::Backspace => self.stop_listening(),
            KeyCode::Char('q') => return false,
            _ => {}
        }
        true
    }

    fn resume_after_listening(&mut self) {
        if std::mem::take(&mut self.paused_to_listen) {
            self.cmd(json!(["set_property", "pause", false]));
        }
    }

    // The song that was heard, first and highlighted; under it the other versions there are.
    fn show_found(&mut self, found: Found) {
        let name = found.song.name();
        if found.versions.is_empty() {
            self.msg = tr!("It is {name}, but it is not on YouTube Music", name = name);
            return;
        }
        self.open_results();
        self.back.clear();
        self.set_list(tr!("Heard: {name}", name = name), found.versions, false, 0);
        self.result_lists.insert(self.list_id); // playing from here goes on with songs like it
        self.set_note(tr!("⏎ plays it · l likes · s saves to a playlist · b downloads").into());
    }
}
