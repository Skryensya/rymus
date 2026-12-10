// The microphone, through ffmpeg. On a Mac it takes the built-in one even with headphones connected: the music to
// identify is in the room, and opening a Bluetooth headset's microphone makes it sound like a phone call. RYMUS_MIC
// names another one (ffmpeg's device name or number).
use crate::i18n::tr;
use crate::listen::domain::{Failure, Microphone, Sound, LONGEST, RATE};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(15); // without sound before giving up (the permission question)

pub struct Ffmpeg {
    process: Child,
    sound: Receiver<Vec<u8>>,
    odd: Option<u8>, // half a sample, waiting for its other half
    last: Instant,
}

impl Ffmpeg {
    pub fn open() -> Result<Ffmpeg, Failure> {
        let (format, input) = device();
        let mut process = Command::new("ffmpeg")
            .args(["-nostdin", "-loglevel", "error", "-f", format, "-i", &input, "-t", &LONGEST.to_string()])
            .args(["-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| Failure::Microphone(tr!("ffmpeg is needed to use the microphone").into()))?;
        let (tx, sound) = channel();
        // read on a thread of its own, so cancelling works even while ffmpeg is waiting for permission
        if let Some(mut out) = process.stdout.take() {
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n @ 1..) = out.read(&mut buf) {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
        }
        Ok(Ffmpeg { process, sound, odd: None, last: Instant::now() })
    }

    // What ffmpeg complained about, once it is over.
    fn complaint(&mut self) -> Option<String> {
        let _ = self.process.kill();
        let mut said = String::new();
        self.process.stderr.take()?.read_to_string(&mut said).ok()?;
        said.lines().last().map(String::from)
    }
}

impl Microphone for Ffmpeg {
    fn next(&mut self) -> Sound {
        match self.sound.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => {
                self.last = Instant::now();
                let mut bytes = self.odd.take().into_iter().chain(chunk);
                let mut samples = Vec::with_capacity(2049);
                while let Some(low) = bytes.next() {
                    match bytes.next() {
                        Some(high) => samples.push(i16::from_le_bytes([low, high])),
                        None => self.odd = Some(low),
                    }
                }
                Sound::Heard(samples)
            }
            Err(RecvTimeoutError::Timeout) if self.last.elapsed() < PATIENCE => Sound::Waiting,
            Err(_) => Sound::Over(self.complaint()),
        }
    }
}

// Closed as soon as listening is done.
impl Drop for Ffmpeg {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn device() -> (&'static str, String) {
    let chosen = std::env::var("RYMUS_MIC").ok().filter(|m| !m.is_empty());
    if cfg!(target_os = "macos") {
        // looked up once: listing the devices takes up to a second. Kept by name, which stays when others come and go
        static BUILT_IN: OnceLock<Option<String>> = OnceLock::new();
        let name = chosen.or_else(|| BUILT_IN.get_or_init(built_in).clone()).unwrap_or_else(|| "default".into());
        ("avfoundation", format!(":{name}"))
    } else {
        ("pulse", chosen.unwrap_or_else(|| "default".into()))
    }
}

// The name ffmpeg gives the Mac's own microphone.
fn built_in() -> Option<String> {
    let out = Command::new("ffmpeg").args(["-hide_banner", "-f", "avfoundation", "-list_devices", "true", "-i", ""]).stdin(Stdio::null()).output().ok()?;
    built_in_of(&String::from_utf8_lossy(&out.stderr))
}
fn built_in_of(list: &str) -> Option<String> {
    let line = list.lines().find(|l| l.contains("[uid:BuiltInMicrophoneDevice]"))?;
    // "[AVFoundation indev @ 0x…] [1] Name  [uid:…]"
    let name = line.split("] [").nth(1)?.split_once("] ")?.1.split("[uid:").next()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_built_in_microphone_is_picked_from_ffmpegs_list() {
        let list = "[AVFoundation indev @ 0x1] AVFoundation audio devices:\n[AVFoundation indev @ 0x1] [0] Buds  [uid:AA:input]\n[AVFoundation indev @ 0x1] [1] Micrófono de MacBook Air  [uid:BuiltInMicrophoneDevice]\n";
        assert_eq!(super::built_in_of(list), Some("Micrófono de MacBook Air".into()));
        assert_eq!(super::built_in_of("[x] [0] USB mic  [uid:usb]"), None);
    }
}
