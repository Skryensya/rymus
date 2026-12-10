// The volume you see, in percent, is how loud it is HEARD: 50% sounds half as loud as 100%, 25% a quarter. mpv's own
// number is not that. Measured, its signal is the cube of the number (50 gives 12.5% of the amplitude, -18 dB; 25
// gives -36 dB), so the first half of its scale is nearly silent and the last few steps change everything.
//
// Hearing follows Stevens' power law: loudness grows as amplitude^0.6, so every 10 dB is twice as loud. For a
// percent p of the loudness the amplitude must be (p/100)^(1/0.6), and mpv's number v gives (v/100)^3, so
//     v = 100 * (p/100)^(1/(3 * 0.6))
// Equal steps of percent then are equal steps of heard loudness: 50% is -10 dB, 25% -20 dB, 10% about -33 dB.

// 1 / (3 * 0.6)
const EXPONENT: f64 = 5.0 / 9.0;

// How far + and - move it, in percent of loudness.
pub const STEP: i64 = 5;
pub const MAX: i64 = 100;

// The number to give mpv for a percent of heard loudness.
pub fn to_engine(percent: f64) -> f64 {
    100.0 * (percent.max(0.0) / 100.0).powf(EXPONENT)
}

// The percent of heard loudness that mpv's number sounds like.
pub fn from_engine(volume: f64) -> f64 {
    100.0 * (volume.max(0.0) / 100.0).powf(1.0 / EXPONENT)
}

// The percent after a press of + (up) or - from where it is, kept between silence and 100.
pub fn step(percent: i64, up: bool) -> i64 {
    (percent + if up { STEP } else { -STEP }).clamp(0, MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    // mpv's own law, as measured: amplitude = (volume / 100)^3
    fn amplitude(volume: f64) -> f64 {
        (volume / 100.0).powi(3)
    }
    fn db(ratio: f64) -> f64 {
        20.0 * ratio.log10()
    }

    #[test]
    fn the_ends_are_the_ends() {
        assert_eq!(to_engine(0.0), 0.0);
        assert!((to_engine(100.0) - 100.0).abs() < 1e-9);
        assert!((from_engine(100.0) - 100.0).abs() < 1e-9);
    }

    #[test]
    fn halving_the_percent_halves_the_loudness_which_is_ten_decibels() {
        for (percent, want) in [(50.0, -10.0), (25.0, -20.0), (12.5, -30.0)] {
            let got = db(amplitude(to_engine(percent)));
            assert!((got - want).abs() < 0.2, "{percent}% is {got:.1} dB, want {want}");
        }
    }

    #[test]
    fn a_step_sounds_the_same_everywhere_on_the_scale() {
        // loudness is amplitude^0.6: the ratio between neighbouring steps is about the same low and high
        let loudness = |p: f64| amplitude(to_engine(p)).powf(0.6);
        let (low, high) = (loudness(15.0) / loudness(10.0), loudness(95.0) / loudness(90.0));
        assert!((low / high - (15.0 / 10.0) / (95.0 / 90.0)).abs() < 1e-6, "{low} {high}");
        // and in mpv's own scale the same two steps are nothing alike
        let engine = |p: f64| amplitude(p).powf(0.6);
        assert!(engine(15.0) / engine(10.0) > 1.5 * (engine(95.0) / engine(90.0)));
    }

    #[test]
    fn it_goes_there_and_back() {
        for p in 0..=100i32 {
            let back = from_engine(to_engine(f64::from(p))).round() as i32;
            assert_eq!(back, p, "{p}");
        }
    }

    #[test]
    fn it_only_goes_up_as_the_percent_does() {
        let engine: Vec<f64> = (0..=100).map(|p| to_engine(f64::from(p))).collect();
        assert!(engine.windows(2).all(|w| w[0] < w[1] || w[0] == 0.0));
    }

    #[test]
    fn the_keys_move_five_and_stop_at_the_ends() {
        assert_eq!((step(100, false), step(95, true), step(100, true)), (95, 100, 100));
        assert_eq!((step(3, false), step(0, false), step(0, true)), (0, 0, 5));
    }
}
