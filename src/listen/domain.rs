// What listening for a song is, without saying how: no microphone, network or screen here.
use crate::item::Item;
use std::collections::VecDeque;
use std::time::Duration;

pub const RATE: usize = 16_000; // samples per second of the sound listened to (mono)

// Seconds of sound after which it is worth asking which song it is. 3 is the least that tends to be enough; the last
// is the longest it listens.
pub const ASKS: [usize; 7] = [3, 4, 5, 6, 8, 10, 12];
pub const LONGEST: usize = ASKS[ASKS.len() - 1];

// Listening on and off by itself: how long it rests between songs, and when it is no use going on.
pub const REST: Duration = Duration::from_secs(60); // when it does not know how much of the song is left
const SOONEST: u64 = 15;
const LATEST: u64 = 150; // even in a long song: someone may skip it
const MARGIN: u64 = 5; // into the next song

// How long to rest after hearing a song with `left` seconds to go: until just after it ends, within limits.
pub fn rest(left: Option<u64>) -> Duration {
    left.map_or(REST, |left| Duration::from_secs((left + MARGIN).clamp(SOONEST, LATEST)))
}

// What is left of a song `length` seconds long, when `listened` seconds were heard starting at `position`. None when
// they do not add up: the position can be that of another edition of the song.
pub fn left(length: u64, position: u64, listened: u64) -> Option<u64> {
    length.checked_sub(position + listened)
}

const GIVE_UP: usize = 5; // failures of the service in a row

#[derive(Default)]
pub struct AutoSession {
    pub liked: usize,
    failures: usize,
}

impl AutoSession {
    pub fn worked(&mut self) {
        self.failures = 0;
    }
    // True when it should stop: without a microphone at once, with the service down after a few tries.
    pub fn failed(&mut self, failure: &Failure) -> bool {
        self.failures += 1;
        !matches!(failure, Failure::Service(_)) || self.failures >= GIVE_UP
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Song {
    pub title: String,
    pub artist: String,        // every artist in one line: "A, B & C"
    pub position: Option<u64>, // the second of the song where what was heard begins
}

impl Song {
    pub fn name(&self) -> String {
        format!("{} · {}", self.title, self.artist)
    }
    pub fn first_artist(&self) -> &str {
        self.artist.split([',', '&']).next().unwrap_or("").trim()
    }
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    Microphone(String), // it could not be opened or stopped giving sound; why, if known
    Silence,            // it gives only zeros: what a system gives a program that may not use it
    Service(String),    // the recogniser or the catalogue did not answer
}

// When to ask: each moment of ASKS once.
#[derive(Default)]
pub struct Schedule {
    next: usize,
}

impl Schedule {
    pub fn due(&mut self, samples: usize) -> bool {
        let passed = ASKS[self.next..].iter().take_while(|&&s| samples >= s * RATE).count();
        self.next += passed;
        passed > 0
    }
    pub fn over(&self) -> bool {
        self.next == ASKS.len()
    }
}

const SLICE: usize = RATE / 20; // sound per bar of the meter: a twentieth of a second
const BARS: usize = 64; // bars remembered

// How listening is going, for whoever wants to show it.
#[derive(Default)]
pub struct Meter {
    pub levels: VecDeque<f64>, // loudness of each slice, 0 to 1, newest last
    pub samples: usize,
    pub found: Option<Song>, // while it is looked up in the catalogue
    power: f64,              // of the slice being filled
}

impl Meter {
    pub fn add(&mut self, sound: &[i16]) {
        for &s in sound {
            self.power += (s as f64 / 32768.0).powi(2);
            self.samples += 1;
            if self.samples % SLICE == 0 {
                // -60 dB (a quiet room) to -15 dB (music close by)
                let db = 10.0 * (self.power / SLICE as f64).max(1e-10).log10();
                self.levels.push_back(((db + 60.0) / 45.0).clamp(0.0, 1.0));
                self.power = 0.0;
                if self.levels.len() > BARS {
                    self.levels.pop_front();
                }
            }
        }
    }
    // The last two seconds were near silent.
    pub fn quiet(&self) -> bool {
        self.samples > 2 * RATE && self.levels.iter().rev().take(40).all(|&v| v < 0.15)
    }
}

// ----- ports -----

pub enum Sound {
    Heard(Vec<i16>),
    Waiting,             // nothing new yet
    Over(Option<String>), // no more is coming; why, if it was not meant to end
}

pub trait Microphone {
    // Waits a moment at most, so that listening can be cancelled.
    fn next(&mut self) -> Sound;
}

pub trait Recognizer {
    fn hear(&mut self, sound: &[i16]);
    // Which song everything heard so far is, or None if it cannot tell yet.
    fn recognise(&mut self) -> Result<Option<Song>, Failure>;
}

pub trait Catalog {
    // The versions of a song that can be played, the closest one first.
    fn versions(&self, song: &Song) -> Result<Vec<Item>, Failure>;
    // How many seconds a version lasts, if it can be known.
    fn length(&self, version: &Item) -> Option<u64>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_asks_once_at_each_moment_even_if_sound_comes_in_a_lump() {
        let mut s = Schedule::default();
        assert!(!s.due(2 * RATE));
        assert!(s.due(3 * RATE));
        assert!(!s.due(3 * RATE + 1));
        assert!(s.due(7 * RATE), "4, 5 and 6 together are one question");
        assert!(!s.over());
        assert!(s.due(LONGEST * RATE) && s.over());
    }

    #[test]
    fn the_meter_tells_loud_from_quiet() {
        let mut m = Meter::default();
        m.add(&vec![0; 3 * RATE]);
        assert!(m.quiet());
        m.add(&vec![8000; RATE]);
        assert!(!m.quiet());
        assert!(*m.levels.back().unwrap() > 0.9);
    }

    #[test]
    fn on_its_own_it_stops_without_a_microphone_but_puts_up_with_a_service_hiccup() {
        let down = Failure::Service("down".into());
        assert!(AutoSession::default().failed(&Failure::Silence));
        let mut s = AutoSession::default();
        assert!((1..GIVE_UP).all(|_| !s.failed(&down)));
        assert!(s.failed(&down));
        s.worked();
        assert!(!s.failed(&down), "a round that works starts the count again");
    }

    #[test]
    fn it_rests_until_the_song_ends_within_limits() {
        let secs = |left| rest(left).as_secs();
        assert_eq!(secs(Some(70)), 75, "just into the next song");
        assert_eq!(secs(Some(2)), SOONEST);
        assert_eq!(secs(Some(900)), LATEST);
        assert_eq!(rest(None), REST);
        assert_eq!(left(249, 60, 4), Some(185));
        assert_eq!(left(249, 300, 4), None, "a position past the end says nothing");
    }

    #[test]
    fn the_first_artist_is_what_is_searched_for() {
        let s = Song { title: "Get Lucky".into(), artist: "Daft Punk, Pharrell Williams & Nile Rodgers".into(), ..Default::default() };
        assert_eq!(s.first_artist(), "Daft Punk");
    }
}
