// yt-dlp, which finds the audio of a song: asking it for the address, telling why it could not in plain words, and
// noticing when it is out of date (YouTube changes every few weeks and an old yt-dlp stops finding songs).
use crate::i18n::tr;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;

// Older than this, songs start failing: the note says how to update.
pub const STALE_DAYS: i64 = 30;

// The address of a song's audio, or why there is none (in words for the note).
pub fn resolve(url: &str, format: &str) -> Result<String, String> {
    if cfg!(test) {
        // no network in tests: a song whose id starts with "bad" has no audio
        return match url.rsplit('=').next() {
            Some(id) if id.starts_with("bot") => Err(reason("ERROR: [youtube] bot: Sign in to confirm you’re not a bot.")),
            Some(id) if id.starts_with("bad") => Err(reason("ERROR: [youtube] bad: Video unavailable")),
            Some(id) => Ok(format!("https://stream.test/{id}")),
            None => Err(reason("")),
        };
    }
    let out = Command::new("yt-dlp")
        .args(["--no-colors", "--no-playlist", "-g", "-f", format, url])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| tr!("yt-dlp could not start: {e}", e = e))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    match stdout.lines().map(str::trim).find(|l| l.starts_with("http")) {
        Some(found) if out.status.success() => {
            remember(url, format, found);
            Ok(found.to_string())
        }
        _ => {
            let said = String::from_utf8_lossy(&out.stderr);
            crate::log::error("yt-dlp", &format!("{url} {said}"));
            Err(reason(&said))
        }
    }
}

// Addresses found, by song and format, until they expire: playing a song again does not ask for it again.
static FOUND: Mutex<Option<HashMap<(String, String), (String, i64)>>> = Mutex::new(None);

// When an address stops working (seconds since 1970), which it says itself; half an hour before, so a song has time to
// wait in the queue and play.
fn expires(address: &str) -> Option<i64> {
    let at = address.split(['?', '&', '/']).skip_while(|p| *p != "expire" && !p.starts_with("expire=")).find_map(|p| p.trim_start_matches("expire=").parse::<i64>().ok())?;
    Some(at - 1800)
}
fn remember(url: &str, format: &str, address: &str) {
    if let Some(until) = expires(address) {
        FOUND.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert((url.into(), format.into()), (address.into(), until));
    }
}
pub fn known(url: &str, format: &str) -> Option<String> {
    let now = crate::db::now_ms() / 1000;
    let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    let found = found.as_mut()?;
    found.retain(|_, (_, until)| *until > now);
    found.get(&(url.to_string(), format.to_string())).map(|f| f.0.clone())
}
pub fn forget(url: &str) {
    if let Some(found) = FOUND.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        found.retain(|(u, _), _| u != url);
    }
}

// yt-dlp's last ERROR line, said plainly when it is one of the usual ones.
pub fn reason(stderr: &str) -> String {
    let Some(line) = stderr.lines().rev().find(|l| l.starts_with("ERROR")) else { return tr!("yt-dlp found no audio for it").into() };
    let l = line.to_lowercase();
    let known = [
        (&["your country", "in your region"][..], tr!("not available in your country")),
        (&["confirm your age", "age-restricted", "inappropriate for some users"], tr!("age restricted: YouTube asks to sign in")),
        (&["not a bot", "too many requests"], refusal()),
        (&["private video"], tr!("it is a private video")),
        (&["members-only", "join this channel"], tr!("only for the channel's members")),
        (&["premium"], tr!("only with YouTube Premium")),
        (&["requested format", "signature", "challenge", "unable to extract"], tr!("yt-dlp could not read it: updating yt-dlp usually fixes this")),
        (&["video unavailable", "not available", "has been removed", "terminated"], tr!("it is no longer on YouTube")),
    ];
    match known.iter().find(|(words, _)| words.iter().any(|w| l.contains(w))) {
        Some((_, said)) => said.to_string(),
        // "ERROR: [youtube] abc123: what happened" → what happened
        None => line.splitn(3, ": ").last().unwrap_or(line).trim().chars().take(120).collect(),
    }
}

// YouTube is refusing this connection, not this song: the next ones would fail too, and asking for them keeps it
// refusing for longer.
pub fn refused(why: &str) -> bool {
    why == refusal()
}
pub fn refusal() -> &'static str {
    tr!("YouTube is asking to confirm this is not a bot; try again in a while")
}

// yt-dlp's version ("2026.11.23") and where it is, if it runs at all.
pub fn version() -> Option<(String, PathBuf)> {
    let out = Command::new("yt-dlp").arg("--version").stdin(Stdio::null()).output().ok()?;
    let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let path = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join("yt-dlp")).find(|f| f.is_file()))?;
    (out.status.success() && !v.is_empty()).then_some((v, path))
}

// How old a version is ("2026.10.26", maybe with a ".1" after it), in days before `today` (days since 1970).
pub fn age(version: &str, today: i64) -> Option<i64> {
    let mut parts = version.split('.').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| today - days(y, m, d))
}

// Days since 1970-01-01 of a date (Howard Hinnant's days_from_civil).
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

// The command that updates yt-dlp, for the way it was installed.
pub fn upgrade_command(path: &std::path::Path) -> &'static str {
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let p = real.to_string_lossy();
    if p.contains("/Cellar/") || p.contains("/homebrew/") || p.contains("/linuxbrew/") {
        "brew upgrade yt-dlp"
    } else if p.contains("/pipx/") {
        "pipx upgrade yt-dlp"
    } else if p.contains("site-packages") || p.contains("/.local/bin/") || p.contains("/Python") {
        "pip install -U yt-dlp"
    } else if p.starts_with("/usr/bin") {
        "your package manager" // apt, dnf, pacman…: yt-dlp -U is refused there
    } else {
        "yt-dlp -U"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_used_again_until_it_expires() {
        let soon = crate::db::now_ms() / 1000 + 7200;
        remember("song", "best", &format!("https://h/play?a=1&expire={soon}&b=2"));
        assert!(known("song", "best").is_some_and(|u| u.starts_with("https://h/play")));
        assert_eq!(known("song", "worst"), None);
        forget("song");
        assert_eq!(known("song", "best"), None);
        remember("old", "best", "https://h/play?expire=1000");
        assert_eq!(known("old", "best"), None);
        assert_eq!(expires("https://h/manifest/expire/5000/x"), Some(3200));
        assert_eq!(expires("https://h/play"), None);
    }
    #[test]
    fn errors_said_plainly() {
        assert_eq!(reason("WARNING: x\nERROR: [youtube] abc: Video unavailable. This video is not available"), "it is no longer on YouTube");
        assert_eq!(reason("ERROR: [youtube] abc: The uploader has not made this video available in your country"), "not available in your country");
        assert_eq!(reason("ERROR: [youtube] abc: Sign in to confirm your age. This video may be inappropriate for some users."), "age restricted: YouTube asks to sign in");
        assert_eq!(reason("ERROR: [youtube] abc: Sign in to confirm you’re not a bot."), "YouTube is asking to confirm this is not a bot; try again in a while");
        assert_eq!(reason("ERROR: [youtube] abc: Requested format is not available."), "yt-dlp could not read it: updating yt-dlp usually fixes this");
        assert_eq!(reason("ERROR: [youtube] abc: Something new happened"), "Something new happened");
        assert_eq!(reason("nothing useful"), "yt-dlp found no audio for it");
    }

    #[test]
    fn how_old_a_version_is() {
        let today = days(2026, 11, 27);
        assert_eq!(age("2026.11.23", today), Some(4));
        assert_eq!(age("2026.10.26", today), Some(32));
        assert_eq!(age("2026.10.26.1", today), Some(32)); // a nightly or a fix
        assert_eq!(age("nightly", today), None);
        assert_eq!(days(1970, 1, 1), 0);
        assert_eq!(days(2000, 3, 1), 11_017);
    }

    #[test]
    fn the_update_command_follows_the_install() {
        use std::path::Path;
        assert_eq!(upgrade_command(Path::new("/opt/homebrew/Cellar/yt-dlp/2026.11.23/bin/yt-dlp")), "brew upgrade yt-dlp");
        assert_eq!(upgrade_command(Path::new("/home/a/.local/pipx/venvs/yt-dlp/bin/yt-dlp")), "pipx upgrade yt-dlp");
        assert_eq!(upgrade_command(Path::new("/home/a/.local/bin/yt-dlp")), "pip install -U yt-dlp");
        assert_eq!(upgrade_command(Path::new("/opt/bin/yt-dlp")), "yt-dlp -U");
    }
}
