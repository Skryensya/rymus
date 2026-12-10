// The fingerprint Shazam understands: the loudest points of the spectrum, in its binary format. Made as the sound
// arrives, so each piece is looked at once however many times it is asked about. The algorithm and the format are the
// ones worked out by SongRec (github.com/marin-m/SongRec).
use crate::listen::domain::RATE;

const SIZE: usize = 2048; // samples in each look at the spectrum
const STEP: usize = 128; // and how far apart the looks are
const BINS: usize = SIZE / 2 + 1;
const KEPT: usize = 256; // spectra remembered, to compare a point with what is around it

// A peak: when (in steps), how loud, and at which frequency (in 64ths of a bin).
#[derive(Clone, Copy)]
struct Peak {
    pass: u32,
    magnitude: u16,
    bin: u16,
}

pub struct Fingerprint {
    window: Vec<f32>,
    turns: Vec<(f32, f32)>,
    ring: [f32; SIZE],
    spectra: Vec<[f32; BINS]>,
    spread: Vec<[f32; BINS]>, // the same, with each peak widened in frequency and time
    re: Vec<f32>,
    im: Vec<f32>,
    pending: Vec<i16>, // less than a step, waiting for the rest
    done: usize,       // steps looked at
    samples: usize,
    bands: [Vec<Peak>; 4], // the peaks found, in four bands of frequency
}

impl Fingerprint {
    pub fn new() -> Fingerprint {
        let tau = std::f64::consts::TAU;
        Fingerprint {
            window: (1..=SIZE).map(|i| (0.5 - 0.5 * (tau * i as f64 / (SIZE + 1) as f64).cos()) as f32).collect(),
            turns: (0..SIZE / 2).map(|k| (-tau * k as f64 / SIZE as f64).sin_cos()).map(|(sin, cos)| (cos as f32, sin as f32)).collect(),
            ring: [0.0; SIZE],
            spectra: vec![[0.0; BINS]; KEPT],
            spread: vec![[0.0; BINS]; KEPT],
            re: vec![0.0; SIZE],
            im: vec![0.0; SIZE],
            pending: vec![],
            done: 0,
            samples: 0,
            bands: Default::default(),
        }
    }

    pub fn samples(&self) -> usize {
        self.samples
    }

    pub fn add(&mut self, sound: &[i16]) {
        self.samples += sound.len();
        let mut pending = std::mem::take(&mut self.pending);
        pending.extend_from_slice(sound);
        let mut steps = pending.chunks_exact(STEP);
        for chunk in &mut steps {
            self.step(chunk);
        }
        self.pending = steps.remainder().to_vec();
    }

    fn step(&mut self, chunk: &[i16]) {
        let done = self.done;
        self.done += 1;
        let at = done * STEP % SIZE;
        for (slot, s) in self.ring[at..at + STEP].iter_mut().zip(chunk) {
            *slot = *s as f32;
        }
        let oldest = (at + STEP) % SIZE;
        for i in 0..SIZE {
            self.re[i] = self.ring[(oldest + i) % SIZE] * self.window[i];
            self.im[i] = 0.0;
        }
        fft(&mut self.re, &mut self.im, &self.turns);
        let now = done % KEPT;
        for i in 0..BINS {
            self.spectra[now][i] = ((self.re[i] * self.re[i] + self.im[i] * self.im[i]) / (1 << 17) as f32).max(1e-10);
        }

        let mut wide = self.spectra[now];
        for i in 0..BINS - 2 {
            wide[i] = wide[i].max(wide[i + 1]).max(wide[i + 2]);
        }
        for i in 0..BINS {
            let mut max = wide[i];
            for back in [1, 3, 6] {
                let former = &mut self.spread[(now + KEPT - back) % KEPT][i];
                max = max.max(*former);
                *former = max;
            }
        }
        self.spread[now] = wide;

        // a point is judged 46 steps later, once what comes after it is known
        let seen = done + 1;
        if seen < 46 {
            return;
        }
        let next = seen % KEPT;
        let here = &self.spectra[(next + KEPT - 46) % KEPT];
        let around = &self.spread[(next + KEPT - 49) % KEPT];
        for bin in 10..1015 {
            let v = here[bin];
            if v < 1.0 / 64.0 || v < around[bin - 1] {
                continue;
            }
            let near = [-10i32, -7, -4, -3, 1, 2, 5, 8].iter().map(|&o| around[(bin as i32 + o) as usize]).fold(0.0, f32::max);
            if v <= near {
                continue;
            }
            let other = [-53i32, -45, 165, 172, 179, 186, 193, 200, 214, 221, 228, 235, 242, 249]
                .iter()
                .map(|&o| self.spread[(next as i32 + o).rem_euclid(KEPT as i32) as usize][bin - 1])
                .fold(near, f32::max);
            if v <= other {
                continue;
            }
            let level = |x: f32| x.ln().max(1.0 / 64.0) * 1477.3 + 6144.0;
            let (before, peak, after) = (level(here[bin - 1]), level(v), level(here[bin + 1]));
            let curve = peak * 2.0 - before - after;
            if curve <= 0.0 {
                continue;
            }
            let exact = (bin as i32 * 64 + ((after - before) * 32.0 / curve) as i32) as u16;
            let hz = exact as f32 * (RATE as f32 / 2.0 / 1024.0 / 64.0);
            let band = match hz as i32 {
                250..=519 => 0,
                520..=1449 => 1,
                1450..=3499 => 2,
                3500..=5500 => 3,
                _ => continue,
            };
            self.bands[band].push(Peak { pass: (seen - 46) as u32, magnitude: peak as u16, bin: exact });
        }
    }

    // None while nothing in the sound stands out.
    pub fn encode(&self) -> Option<Vec<u8>> {
        self.bands.iter().any(|b| !b.is_empty()).then(|| encode(self.samples, &self.bands))
    }
}

// Fast Fourier transform of SIZE values, in place. `turns` are the rotations it needs, worked out once.
fn fft(re: &mut [f32], im: &mut [f32], turns: &[(f32, f32)]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        for k in 0..len / 2 {
            let (wr, wi) = turns[k * (n / len)];
            for start in (0..n).step_by(len) {
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * wr - im[b] * wi, re[b] * wi + im[b] * wr);
                (re[b], im[b]) = (re[a] - tr, im[a] - ti);
                (re[a], im[a]) = (re[a] + tr, im[a] + ti);
            }
        }
        len <<= 1;
    }
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |crc, &byte| (0..8).fold(crc ^ byte as u32, |c, _| (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg())))
}

// The fingerprint in Shazam's binary form: a header, then each band's peaks.
fn encode(samples: usize, bands: &[Vec<Peak>; 4]) -> Vec<u8> {
    let mut out = vec![];
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let header = [0xcafe2580, 0, 0, 0x94119c00, 0, 0, 0, 3 << 27, 0, 0, (samples + RATE * 24 / 100) as u32, (15 << 19) + 0x40000];
    for v in header.into_iter().chain([0x40000000, 0]) {
        word(&mut out, v);
    }
    for (band, peaks) in bands.iter().enumerate().filter(|(_, p)| !p.is_empty()) {
        let mut bytes = vec![];
        let mut pass = 0;
        for p in peaks {
            // times are written as steps since the peak before; a long gap writes the time in full first
            if p.pass - pass >= 255 {
                bytes.push(0xff);
                bytes.extend(p.pass.to_le_bytes());
                pass = p.pass;
            }
            bytes.push((p.pass - pass) as u8);
            bytes.extend(p.magnitude.to_le_bytes());
            bytes.extend(p.bin.to_le_bytes());
            pass = p.pass;
        }
        word(&mut out, 0x60030040 + band as u32);
        word(&mut out, bytes.len() as u32);
        out.extend(&bytes);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    let size = (out.len() - 48) as u32;
    out[8..12].copy_from_slice(&size.to_le_bytes());
    out[52..56].copy_from_slice(&size.to_le_bytes());
    let crc = crc32(&out[8..]);
    out[4..8].copy_from_slice(&crc.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_transform_finds_a_tone_in_its_bin() {
        let mut re: Vec<f32> = (0..SIZE).map(|i| (std::f32::consts::TAU * 100.0 * i as f32 / SIZE as f32).cos()).collect();
        let mut im = vec![0.0; SIZE];
        fft(&mut re, &mut im, &Fingerprint::new().turns);
        let loudest = (0..BINS).max_by(|&a, &b| re[a].hypot(im[a]).total_cmp(&re[b].hypot(im[b]))).unwrap();
        assert_eq!(loudest, 100);
    }

    #[test]
    fn the_fingerprint_says_its_size_and_checksum_and_silence_has_none() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let bands = [vec![Peak { pass: 1, magnitude: 7000, bin: 2000 }, Peak { pass: 600, magnitude: 7000, bin: 2100 }], vec![], vec![], vec![]];
        let out = encode(RATE, &bands);
        let word = |at: usize| u32::from_le_bytes(out[at..at + 4].try_into().unwrap());
        assert_eq!(word(0), 0xcafe2580);
        assert_eq!(word(4), crc32(&out[8..]));
        assert_eq!(word(8) as usize, out.len() - 48);
        assert_eq!((word(56), word(60)), (0x60030040, 15), "two peaks, and the long gap between them written in full");
        assert_eq!(out.len() % 4, 0);
        let mut silence = Fingerprint::new();
        silence.add(&vec![0; RATE * 3]);
        assert!(silence.encode().is_none());
    }

    // a 1000 Hz tone that comes and goes, so there are moments that stand out
    fn beeps() -> Vec<i16> {
        (0..RATE * 3).map(|i| if i % 8000 < 1000 { ((std::f32::consts::TAU * 1000.0 * i as f32 / RATE as f32).sin() * 10_000.0) as i16 } else { 0 }).collect()
    }

    #[test]
    fn a_sound_has_peaks_at_its_frequency() {
        let mut f = Fingerprint::new();
        f.add(&beeps());
        assert!(f.bands[1].iter().any(|p| (p.bin as i32 - 128 * 64).abs() < 64), "1000 Hz is bin 128, in the second band");
    }

    #[test]
    fn it_does_not_matter_in_how_many_pieces_the_sound_arrives() {
        let sound = beeps();
        let (mut whole, mut pieces) = (Fingerprint::new(), Fingerprint::new());
        whole.add(&sound);
        sound.chunks(333).for_each(|c| pieces.add(c));
        assert_eq!(whole.encode(), pieces.encode());
    }
}
