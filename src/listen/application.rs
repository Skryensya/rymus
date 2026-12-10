// The use case: listen until the song is known, then find it in the catalogue. It only knows the domain's ports.
use super::domain::*;
use crate::item::Item;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub struct Found {
    pub song: Song,
    pub versions: Vec<Item>, // empty when the catalogue does not have it
    pub exact: bool,         // the first version is that song, not only something close
}

// None: no song recognised, or cancelled. `meter` follows along as it goes.
pub fn find_song(
    microphone: &mut dyn Microphone,
    recognizer: &mut dyn Recognizer,
    catalog: &dyn Catalog,
    cancel: &AtomicBool,
    meter: &Mutex<Meter>,
) -> Result<Option<Found>, Failure> {
    let Some(song) = identify(microphone, recognizer, cancel, meter)? else { return Ok(None) };
    meter.lock().unwrap_or_else(|e| e.into_inner()).found = Some(song.clone());
    let versions = catalog.versions(&song)?;
    let exact = versions.first().is_some_and(|v| crate::playlist::best(&song.title, std::slice::from_ref(&song.artist), vec![v.clone()]).is_some());
    Ok(Some(Found { song, versions, exact }))
}

fn identify(microphone: &mut dyn Microphone, recognizer: &mut dyn Recognizer, cancel: &AtomicBool, meter: &Mutex<Meter>) -> Result<Option<Song>, Failure> {
    let mut schedule = Schedule::default();
    let (mut samples, mut asked, mut silent) = (0, 0, true);
    while !cancel.load(Ordering::Relaxed) {
        let ended = match microphone.next() {
            Sound::Heard(sound) => {
                samples += sound.len();
                silent &= sound.iter().all(|&s| s == 0);
                meter.lock().unwrap_or_else(|e| e.into_inner()).add(&sound);
                recognizer.hear(&sound);
                None
            }
            Sound::Waiting => None,
            Sound::Over(why) => Some(why),
        };
        if ended.is_some() && samples == 0 {
            return Err(Failure::Microphone(ended.flatten().unwrap_or_default()));
        }
        // what is left when the sound ends is worth one last question
        if schedule.due(samples) || (ended.is_some() && samples > asked) {
            asked = samples;
            if silent {
                return Err(Failure::Silence);
            }
            if let Some(song) = recognizer.recognise()? {
                return Ok(Some(song));
            }
        }
        if ended.is_some() || schedule.over() {
            break;
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    // A microphone that gives `seconds` of one value, a second at a time.
    struct Tape(usize, i16);
    impl Microphone for Tape {
        fn next(&mut self) -> Sound {
            if self.0 == 0 {
                return Sound::Over(None);
            }
            self.0 -= 1;
            Sound::Heard(vec![self.1; RATE])
        }
    }
    // Knows the song once it has heard `needs` seconds; counts the questions.
    struct Ear {
        needs: usize,
        heard: usize,
        asked: usize,
    }
    impl Recognizer for Ear {
        fn hear(&mut self, sound: &[i16]) {
            self.heard += sound.len();
        }
        fn recognise(&mut self) -> Result<Option<Song>, Failure> {
            self.asked += 1;
            Ok((self.heard >= self.needs * RATE).then(|| Song { title: "T".into(), artist: "A".into(), position: None }))
        }
    }
    fn run(tape: Tape, needs: usize) -> (Result<Option<Song>, Failure>, Ear) {
        let (mut tape, mut ear) = (tape, Ear { needs, heard: 0, asked: 0 });
        let got = identify(&mut tape, &mut ear, &AtomicBool::new(false), &Mutex::default());
        (got, ear)
    }

    #[test]
    fn it_stops_as_soon_as_the_song_is_known() {
        let (got, ear) = run(Tape(12, 100), 5);
        assert!(got.unwrap().is_some());
        assert_eq!((ear.heard / RATE, ear.asked), (5, 3), "asked at 3, 4 and 5 seconds");
    }

    #[test]
    fn it_gives_up_after_the_longest_it_listens() {
        let (got, ear) = run(Tape(60, 100), 99);
        assert_eq!(got, Ok(None));
        assert_eq!((ear.heard / RATE, ear.asked), (LONGEST, ASKS.len()));
    }

    #[test]
    fn silence_and_a_dead_microphone_are_told_apart_and_nothing_is_asked() {
        let (got, ear) = run(Tape(12, 0), 1);
        assert_eq!((got, ear.asked), (Err(Failure::Silence), 0));
        assert_eq!(run(Tape(0, 0), 1).0, Err(Failure::Microphone(String::new())));
    }

    #[test]
    fn cancelled_it_hears_nothing() {
        let (mut tape, mut ear) = (Tape(12, 100), Ear { needs: 1, heard: 0, asked: 0 });
        assert_eq!(identify(&mut tape, &mut ear, &AtomicBool::new(true), &Mutex::default()), Ok(None));
        assert_eq!(ear.heard, 0);
    }
}
