// Requests to YouTube nobody is waiting for one by one (downloads, an imported playlist, the artists you follow) take
// turns, so a long list is not a burst: that is what makes YouTube take a connection for a bot.
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const DOWNLOAD: Duration = Duration::from_secs(15);
pub const LOOKUP: Duration = Duration::from_millis(500);

static NEXT: Mutex<Option<Instant>> = Mutex::new(None);

// When this one may go, leaving `gap` before the next.
fn book(next: &mut Option<Instant>, now: Instant, gap: Duration) -> Instant {
    let at = next.map_or(now, |n| n.max(now));
    *next = Some(at + gap);
    at
}

// Waits for its turn. Never on the main thread.
pub fn turn(gap: Duration) {
    if cfg!(test) {
        return;
    }
    let at = book(&mut NEXT.lock().unwrap_or_else(|e| e.into_inner()), Instant::now(), gap);
    std::thread::sleep(at.saturating_duration_since(Instant::now()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_is_spread_out_and_a_quiet_spell_is_not_made_up_for() {
        let (start, gap) = (Instant::now(), Duration::from_secs(1));
        let mut next = None;
        let at: Vec<Duration> = (0..3).map(|_| book(&mut next, start, gap) - start).collect();
        assert_eq!(at, [0, 1, 2].map(Duration::from_secs));
        let later = start + Duration::from_secs(60);
        assert_eq!(book(&mut next, later, gap), later);
        assert_eq!(book(&mut next, later, gap), later + gap);
    }
}
