// The recogniser is Shazam. Only the fingerprint is sent, never the recording. The server is the one Shazam's own app
// uses, without a key or an account: it is not a public API and may change.
use super::fingerprint::Fingerprint;
use crate::listen::domain::{Failure, Recognizer, Song, RATE};
use base64::Engine;
use serde_json::{json, Value};

pub struct Shazam {
    fingerprint: Fingerprint,
    agent: ureq::Agent, // kept between questions, so only the first one opens a connection
}

impl Shazam {
    pub fn new() -> Shazam {
        Shazam { fingerprint: Fingerprint::new(), agent: ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(10)).build() }
    }
}

impl Recognizer for Shazam {
    fn hear(&mut self, sound: &[i16]) {
        self.fingerprint.add(sound);
    }

    fn recognise(&mut self) -> Result<Option<Song>, Failure> {
        let Some(signature) = self.fingerprint.encode() else { return Ok(None) };
        let uri = format!("data:audio/vnd.shazam.sig;base64,{}", base64::engine::general_purpose::STANDARD.encode(signature));
        let at = crate::db::now_ms();
        // the server wants two ids per question; they identify nothing, so they are made up from the clock
        let id = |n: u128| {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
            let h = format!("{:032x}", t.wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835).wrapping_add(n));
            format!("{}-{}-4{}-a{}-{}", &h[..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
        };
        let url = format!("https://amp.shazam.com/discovery/v5/en/US/android/-/tag/{}/{}?sync=true&webv3=true&sampling=true&connected=&shazamapiversion=v3&sharehub=true&video=v3", id(1), id(2));
        let body = json!({
            "signature": {"samplems": self.fingerprint.samples() * 1000 / RATE, "timestamp": at, "uri": uri},
            "timestamp": at,
            "timezone": "Etc/UTC",
            "geolocation": {"altitude": 0, "latitude": 0, "longitude": 0},
        });
        let failed = |e: String| Failure::Service(e);
        let answer: Value = self
            .agent
            .post(&url)
            .set("User-Agent", "Mozilla/5.0")
            .set("Content-Language", "en_US")
            .send_json(body)
            .map_err(|e| failed(e.to_string()))?
            .into_json()
            .map_err(|e| failed(e.to_string()))?;
        Ok(read(&answer))
    }
}

// The song in the server's answer, or None when it does not know it.
fn read(answer: &Value) -> Option<Song> {
    let track = &answer["track"];
    let text = |key: &str| track[key].as_str().unwrap_or("").trim().to_string();
    let title = text("title");
    // where in the song the sound heard begins, by its best match
    let position = answer["matches"][0]["offset"].as_f64().filter(|s| *s >= 0.0).map(|s| s as u64);
    (!title.is_empty()).then(|| Song { title, artist: text("subtitle"), position })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_is_read_and_no_match_is_none() {
        let yes = json!({"matches": [{"offset": 59.96}], "track": {"title": "Song", "subtitle": "Band"}});
        assert_eq!(read(&yes), Some(Song { title: "Song".into(), artist: "Band".into(), position: Some(59) }));
        assert_eq!(read(&json!({"matches": []})), None);
    }

    // The whole way against the real server: SOUND=file.raw (16 kHz mono s16le) cargo test real_server -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_server() {
        let bytes = std::fs::read(std::env::var("SOUND").unwrap()).unwrap();
        let samples: Vec<i16> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        let mut shazam = Shazam::new();
        shazam.hear(&samples);
        println!("{:?}", shazam.recognise());
    }
}
