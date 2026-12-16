// What went wrong, kept next to the database (~/.rymus/errors.log): one line each, with when and where it comes from.
// The screen shows an error for a moment; this is where to look afterwards (`rymus log`). Past a size the file becomes
// errors.log.1, replacing the one before, so it never grows without end. Writing it never fails out loud.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const FULL: u64 = 1_000_000; // bytes
const LONGEST: usize = 1_000; // characters of one line

static FILE: OnceLock<Mutex<PathBuf>> = OnceLock::new();

pub fn path(database: &Path) -> PathBuf {
    database.with_file_name("errors.log")
}

// From here on errors are written, panics too. Before it (and in tests) nothing is.
pub fn start(file: PathBuf) {
    let _ = FILE.set(Mutex::new(file));
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        error("panic", &info.to_string());
        before(info);
    }));
}

pub fn error(from: &str, what: &str) {
    write(from, what);
}
pub fn info(from: &str, what: &str) {
    write(from, what);
}

fn write(from: &str, what: &str) {
    let Some(file) = FILE.get() else { return };
    let file = file.lock().unwrap_or_else(|e| e.into_inner());
    let t = crate::platform::local_time(crate::db::now_ms() / 1000);
    let when = format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec);
    append(&file, &format!("{when} [{from}] {}\n", tidy(what)), FULL);
}

fn append(file: &Path, line: &str, full: u64) {
    if std::fs::metadata(file).is_ok_and(|m| m.len() + line.len() as u64 > full) {
        let _ = std::fs::rename(file, file.with_extension("log.1"));
    }
    use std::os::unix::fs::OpenOptionsExt;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(file) {
        let _ = f.write_all(line.as_bytes());
    }
}

// One line, nothing that steers a terminal, and no signed addresses: what follows the "?" of a link carries your IP.
fn tidy(what: &str) -> String {
    let line = what.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" | ");
    let words: Vec<&str> = line
        .split(' ')
        .map(|w| match w.split_once('?') {
            Some((address, _)) if w.contains("://") && !w.contains("watch?v=") => address,
            _ => w,
        })
        .collect();
    words.join(" ").chars().filter(|c| !c.is_control()).take(LONGEST).collect()
}

// The last lines, for `rymus log`.
pub fn last(file: &Path, lines: usize) -> String {
    let text = String::from_utf8_lossy(&std::fs::read(file).unwrap_or_default()).into_owned();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].iter().map(|l| format!("{l}\n")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_one_line_without_signed_addresses() {
        assert_eq!(tidy("ERROR: one\n\n  two\x1b[2J"), "ERROR: one | two[2J");
        assert_eq!(tidy("at https://x.googlevideo.com/play?ip=1.2.3.4&sig=abc failed"), "at https://x.googlevideo.com/play failed");
        assert_eq!(tidy("https://music.youtube.com/watch?v=abc"), "https://music.youtube.com/watch?v=abc");
        assert_eq!(tidy(&"a".repeat(5000)).len(), LONGEST);
    }

    #[test]
    fn a_full_log_starts_again_and_keeps_the_one_before() {
        let dir = std::env::temp_dir().join(format!("rymus-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = path(&dir.join("rymus.db"));
        for line in ["one\n", "two\n", "three\n"] {
            append(&file, line, 9);
        }
        assert_eq!(last(&file, 10), "three\n");
        assert_eq!(std::fs::read_to_string(dir.join("errors.log.1")).unwrap(), "one\ntwo\n");
        append(&file, "4\n", 9);
        assert_eq!(last(&file, 1), "4\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
