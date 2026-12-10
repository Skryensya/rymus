// The panel while rymus listens for a song (e), after Shazam's: a button in the middle that beats with the sound the
// microphone picks up, waves going out from it, and a word on how it is going. No countdown: it usually takes a few
// seconds, and the most it would take only makes the wait look long.
use crate::app::{AutoLike, Listening};
use crate::i18n::tr;
use crate::listen::domain::RATE;
use crate::ui::{on_accent, strong};
use super::*;

const TALLEST: usize = 17; // rows of the drawing
const WAVES: usize = 3;
const DOTS: [[u32; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]]; // braille, by row and column

// The accent faded towards the background: 1 is the accent, 0 is gone.
fn faded(a: Rgb, amount: f64) -> Rgb {
    let background = strong().map(|v| 255 - v);
    std::array::from_fn(|i| (background[i] as f64 + (a[i] as f64 - background[i] as f64) * amount).round() as u8)
}

// The button and its waves, `t` seconds in, with the sound at `level` (0 to 1): `h` rows, each exactly `w` wide.
// Without `waves` it is the button alone, resting.
fn button(w: usize, h: usize, a: Rgb, t: f64, level: f64, waves: bool) -> Vec<String> {
    let cols = w.min(h * 2 + 1);
    let (cx, cy) = (cols as f64 - 0.5, h as f64 * 2.0 - 0.5); // the middle, in dots
    let reach = (cols as f64).min(h as f64 * 2.0) - 0.5;
    let core = reach * (0.34 + 0.16 * level);
    // how strongly a dot at this distance from the middle shows, if at all
    let light = |d: f64| -> Option<f64> {
        if d <= core {
            return Some(1.0);
        }
        if !waves {
            return None;
        }
        (0..WAVES)
            .map(|i| (t * 0.75 + i as f64 / WAVES as f64).fract())
            .filter(|out| (d - (core + out * (reach - core))).abs() < 0.55 + 0.7 * level * (1.0 - out))
            .map(|out| 1.0 - 0.8 * out)
            .reduce(f64::max)
    };
    let left = (w - cols) / 2;
    (0..h)
        .map(|row| {
            let mut line = spaces(left);
            let mut col = 0;
            while col < cols {
                // the note on the button
                if row == h / 2 && col + 1 == cols / 2 && cols >= 9 {
                    let c = on_accent();
                    line.push_str(&format!("\x1b[48;2;{};{};{}m{}\x1b[49m", a[0], a[1], a[2], fg(c, &bold(" ♫ "))));
                    col += 3;
                    continue;
                }
                let (mut bits, mut best) = (0, 0.0f64);
                for (y, pair) in DOTS.iter().enumerate() {
                    for (x, bit) in pair.iter().enumerate() {
                        let d = ((col * 2 + x) as f64 - cx).hypot((row * 4 + y) as f64 - cy);
                        if let Some(l) = light(d) {
                            bits |= bit;
                            best = best.max(l);
                        }
                    }
                }
                match char::from_u32(0x2800 + bits).filter(|_| bits != 0) {
                    Some(c) => line.push_str(&fg(faded(a, best), &c.to_string())),
                    None => line.push(' '),
                }
                col += 1;
            }
            line + &spaces(w - left - cols)
        })
        .collect()
}

// The rows of the drawing that fit with `others` rows of text under it: an odd number, so there is a middle one.
fn art_rows(h: usize, others: usize) -> usize {
    let art = h.saturating_sub(others).min(TALLEST);
    if art >= 5 { art - (1 - art % 2) } else { 0 }
}

// In the middle of `h` rows; in a short window the top is what stays.
fn middle(out: Vec<String>, w: usize, h: usize) -> Vec<String> {
    let mut all = vec![spaces(w); h.saturating_sub(out.len()) / 2];
    all.extend(out);
    all.resize(h, spaces(w));
    all
}

// The same button for auto-like, with the last song heard and the playlist it is filling.
pub(super) fn auto_rows(auto: &AutoLike, playing: bool, w: usize, h: usize, a: Rgb) -> Vec<String> {
    let line = |text: &str| center(&cell(text, width(text).min(w)), w);
    let t = auto.started.elapsed().as_secs_f64();
    let art = art_rows(h, 7);
    let (drawing, headline) = if auto.listening {
        let meter = auto.meter.lock().unwrap_or_else(|e| e.into_inner());
        let level = meter.levels.iter().rev().take(3).sum::<f64>() / 3.0;
        let headline = if meter.samples == 0 { tr!("Opening the microphone…") } else { tr!("Listening…") };
        (button(w, art, a, t, level, meter.samples > 0), headline.to_string())
    } else {
        let headline = if playing { tr!("Waiting while rymus plays").to_string() } else { tr!("Listening again in {s} s", s = auto.wait()) };
        (button(w, art, faded(a, 0.45), 0.0, 0.0, false), headline)
    };
    let mut out = drawing;
    if art > 0 {
        out.push(spaces(w));
    }
    out.extend([fg(a, &bold(&line(&headline))), spaces(w)]);
    match &auto.last {
        Some(song) => out.extend([dim(&line(tr!("Last song heard"))), bold(&line(song))]),
        None => out.extend([dim(&line(tr!("No song recognised yet"))), spaces(w)]),
    }
    if let Some(name) = auto.playlist_name() {
        out.extend([spaces(w), dim(&line(&tr!("{n} liked · playlist {name}", n = auto.liked(), name = name)))]);
    }
    middle(out, w, h)
}

// `h` rows, each exactly `w` wide.
pub(super) fn rows(l: &Listening, w: usize, h: usize, a: Rgb) -> Vec<String> {
    let line = |text: &str| center(&cell(text, width(text).min(w)), w);
    let t = l.started.elapsed().as_secs_f64();
    let art = art_rows(h, 4);
    let (drawing, headline, below) = if let Some(why) = &l.failed {
        (button(w, art, faded(a, 0.35), 0.0, 0.0, false), fg(RED, &bold(&line(why))), tr!("Turn the music up or get closer, then press e").to_string())
    } else {
        let meter = l.meter.lock().unwrap_or_else(|e| e.into_inner());
        // the loudness of the last instant, so the button follows the beat
        let level = meter.levels.iter().rev().take(3).sum::<f64>() / 3.0;
        match &meter.found {
            Some(song) => (button(w, art, a, t * 2.5, 1.0, true), bold(&line(&song.name())), tr!("Got it! Looking for it on YouTube Music…").to_string()),
            None => {
                let seconds = meter.samples / RATE;
                let headline = match seconds {
                    _ if meter.samples == 0 => tr!("Opening the microphone…"),
                    0..=2 => tr!("Listening…"),
                    3..=5 => tr!("Searching for a match…"),
                    6..=8 => tr!("Hmm, still listening…"),
                    _ => tr!("One last try…"),
                };
                let advice = if meter.quiet() { tr!("Hardly any sound: turn it up or get closer") } else { tr!("Let the music play near the computer") };
                (button(w, art, a, t, level, meter.samples > 0), fg(a, &bold(&line(headline))), advice.to_string())
            }
        }
    };
    let mut out = drawing;
    if art > 0 {
        out.push(spaces(w));
    }
    out.extend([headline, spaces(w), dim(&line(&below))]);
    middle(out, w, h)
}
