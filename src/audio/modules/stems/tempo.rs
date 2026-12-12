//! Beat and tempo detection for Stems' tracks, run once when a file loads.
//!
//! 1. **Onsets.** The sound, summed to mono, is cut into hops of 10 ms. In
//!    each hop the energy (over the last 40 ms) of three bands (lows under ~150 Hz, the whole
//!    sound, and highs, the sound's first difference) is measured in
//!    decibels; the onset strength is how much those rise from the hop
//!    before (rises only). Minus its local average over half a second, and
//!    kept above 0, it peaks where notes and drums start.
//! 2. **Period.** The onset curve's autocorrelation, at every lag from 50 to
//!    220 BPM. A tempo scores its lag plus, a little less, two to four times
//!    it (a beat repeats), weighted towards 120 BPM, as listeners hear
//!    (half or double the true tempo scores almost as well, and the weight
//!    picks the likelier one). The best lag, refined between hops by a
//!    parabola, is the tempo.
//! 3. **Phase.** For that period, the offset whose comb of beats lands on
//!    the most onset strength: the first beat.
//!
//! Only the first [`ANALYSE_SECONDS`] are looked at: enough to know a
//! song's tempo, and quick.

/// How much of a file is analysed.
pub const ANALYSE_SECONDS: f64 = 120.0;
/// Hops a second.
const FPS: f64 = 100.0;
/// Hops each energy is measured over (40 ms).
const WINDOW: usize = 4;
/// Tempo searched, in BPM.
const SLOWEST: f64 = 50.0;
const FASTEST: f64 = 220.0;

/// Below this confidence a tempo is only a guess (a sound that swells
/// rather than beats).
pub const UNSURE: f32 = 0.3;

/// A track's beat: its tempo, where its first beat is, and how sure the
/// guess is (0…1; under [`UNSURE`], there may be no steady beat).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beat {
    pub bpm: f32,
    /// Seconds from the file's start to its first beat.
    pub first: f32,
    pub confidence: f32,
}

/// The beat of a sound (mono, or left and right), if it has one.
pub fn detect(rate: f32, left: &[f32], right: &[f32]) -> Option<Beat> {
    let rate = rate as f64;
    let hop = (rate / FPS).round().max(1.0) as usize;
    let fps = rate / hop as f64;
    let frames = left.len().min((ANALYSE_SECONDS * rate) as usize);
    let hops = frames / hop;
    if hops < (fps * 4.0) as usize {
        return None;
    }

    // 1. Onset strength.
    let lp_k = 1.0 - (-2.0 * std::f64::consts::PI * 150.0 / rate).exp();
    let (mut lp, mut prev) = (0.0f64, 0.0f64);
    let mut last = [0.0f64; 3];
    let mut onset = vec![0.0f64; hops];
    let mut ring = [[0.0f64; 3]; WINDOW];
    for (h, o) in onset.iter_mut().enumerate() {
        let mut e = [0.0f64; 3];
        for i in h * hop..(h + 1) * hop {
            let x = if right.is_empty() {
                left[i] as f64
            } else {
                0.5 * (left[i] as f64 + right[i] as f64)
            };
            lp += (x - lp) * lp_k;
            let hi = x - prev;
            prev = x;
            e[0] += lp * lp;
            e[1] += x * x;
            e[2] += hi * hi;
        }
        // Over the last WINDOW hops: shorter, two notes beating against
        // each other would ripple like a rhythm.
        ring[h % WINDOW] = e;
        let mut w = [0.0f64; 3];
        for r in &ring {
            for b in 0..3 {
                w[b] += r[b];
            }
        }
        let mut s = 0.0;
        for b in 0..3 {
            let db = 10.0 * (w[b] / (hop * WINDOW) as f64 + 1e-10).log10();
            if h > 0 {
                s += (db - last[b] - 1.0).max(0.0);
            }
            last[b] = db;
        }
        *o = s;
    }
    // Minus the local average, rises only.
    let half = (fps * 0.25) as usize;
    let mut sum: Vec<f64> = Vec::with_capacity(hops + 1);
    sum.push(0.0);
    for &o in &onset {
        sum.push(sum.last().unwrap() + o);
    }
    let flux: Vec<f64> = (0..hops)
        .map(|h| {
            let (a, b) = (h.saturating_sub(half), (h + half + 1).min(hops));
            let mean = (sum[b] - sum[a]) / (b - a) as f64;
            (onset[h] - mean).max(0.0)
        })
        .collect();
    let energy: f64 = flux.iter().map(|x| x * x).sum();
    if energy <= 1e-9 {
        return None;
    }

    // 2. Period.
    let lag_of = |bpm: f64| 60.0 * fps / bpm;
    let (lo, hi) = (
        lag_of(FASTEST).floor() as usize,
        lag_of(SLOWEST).ceil() as usize,
    );
    let max_lag = hi * 4 + 2;
    if max_lag >= hops {
        return None;
    }
    let ac: Vec<f64> = (0..=max_lag)
        .map(|lag| {
            flux[..hops - lag]
                .iter()
                .zip(&flux[lag..])
                .map(|(a, b)| a * b)
                .sum::<f64>()
                / (hops - lag) as f64
        })
        .collect();
    let ac0 = ac[0].max(1e-12);
    let at = |x: f64| -> f64 {
        let i = x.floor() as usize;
        if i + 1 >= ac.len() {
            return 0.0;
        }
        let t = x - i as f64;
        ac[i] * (1.0 - t) + ac[i + 1] * t
    };
    let comb = |lag: f64| -> f64 {
        at(lag) + 0.5 * at(2.0 * lag) + 0.25 * at(3.0 * lag) + 0.25 * at(4.0 * lag)
    };
    let prior = |lag: f64| -> f64 {
        let bpm = 60.0 * fps / lag;
        let octaves = (bpm / 120.0).log2();
        (-0.5 * (octaves / 0.9).powi(2)).exp()
    };
    let score = |lag: f64| comb(lag) * prior(lag);
    let mut best = lo.max(1);
    for lag in lo.max(1)..=hi {
        if score(lag as f64) > score(best as f64) {
            best = lag;
        }
    }
    // Between hops: a parabola through the best and its neighbours (step
    // 3 refines it further).
    let mut lag = best as f64;
    if best > lo && best < hi {
        let (a, b, c) = (
            score(best as f64 - 1.0),
            score(best as f64),
            score(best as f64 + 1.0),
        );
        let d = a - 2.0 * b + c;
        if d < 0.0 {
            lag += (0.5 * (a - c) / d).clamp(-0.5, 0.5);
        }
    }
    // 3. Period and phase together: around that lag, to a fiftieth of a
    // hop, the comb of beats (at its best offset) that lands on the most
    // onset strength. Over a minute of beats, a lag a little off drifts
    // off the onsets, so this pins the tempo far finer than step 2.
    let comb_at = |lag: f64| -> (usize, f64) {
        let mut best = (0usize, f64::MIN);
        for phase in 0..lag.ceil() as usize {
            let mut s = 0.0;
            let mut x = phase as f64;
            while x < hops as f64 - 1.0 {
                let i = x.round() as usize;
                // A hop either side, so a beat between hops still counts.
                s += flux[i] + 0.5 * (flux[i.saturating_sub(1)] + flux[(i + 1).min(hops - 1)]);
                x += lag;
            }
            if s > best.1 {
                best = (phase, s);
            }
        }
        best
    };
    let mut fit = (lag, comb_at(lag));
    let mut d = -1.0;
    while d <= 1.0 {
        let l = lag + d;
        if l > 1.0 {
            let c = comb_at(l);
            if c.1 > fit.1.1 * (1.0 + 1e-9) {
                fit = (l, c);
            }
        }
        d += 0.02;
    }
    // Twice as fast, when the beats between land on as much (a 174 BPM
    // break heard at 87): the weighting towards 120 would otherwise halve
    // it.
    let per_beat = |lag: f64, total: f64| total * lag / hops as f64;
    let half = fit.0 * 0.5;
    if 60.0 * fps / half <= FASTEST {
        let c = comb_at(half);
        if per_beat(half, c.1) >= 0.8 * per_beat(fit.0, fit.1.1) {
            fit = (half, c);
        }
    }
    let bpm = 60.0 * fps / fit.0;
    // A whole number when very close to one, else to a tenth.
    let bpm = if (bpm - bpm.round()).abs() < 0.15 {
        bpm.round()
    } else {
        (bpm * 10.0).round() / 10.0
    };
    let lag = 60.0 * fps / bpm;
    // How far the beat's lag stands out from the lags around: a sound
    // that only swells correlates about as well at every lag.
    let mean = ac[lo.max(1)..=hi].iter().sum::<f64>() / (hi + 1 - lo.max(1)) as f64;
    let confidence = ((at(lag) - mean) / (ac0 - mean).max(1e-12)).clamp(0.0, 1.0) as f32;
    let best_phase = comb_at(lag);
    Some(Beat {
        bpm: bpm as f32,
        first: (best_phase.0 as f64 / fps) as f32,
        confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clicks (short decaying noise bursts) every beat at `bpm`, from
    /// `first` seconds, over a quiet hum.
    fn clicks(bpm: f64, first: f64, seconds: f64, rate: f32) -> Vec<f32> {
        let n = (seconds * rate as f64) as usize;
        let period = 60.0 / bpm;
        let mut seed = 1u32;
        (0..n)
            .map(|i| {
                let t = i as f64 / rate as f64;
                let hum = 0.05 * (t * 110.0 * std::f64::consts::TAU).sin();
                let since = if t < first {
                    f64::MAX
                } else {
                    (t - first) % period
                };
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 9) as f64 / (1u32 << 23) as f64 * 2.0 - 1.0;
                (hum + noise * 0.8 * (-since * 60.0).exp()) as f32
            })
            .collect()
    }

    #[test]
    fn finds_the_tempo_of_a_click_track() {
        for bpm in [72.0, 96.0, 120.0, 128.0, 140.0, 174.0] {
            let rate = 44_100.0;
            let x = clicks(bpm, 0.25, 30.0, rate);
            let b = detect(rate, &x, &[]).expect("a beat");
            assert!(
                (b.bpm as f64 - bpm).abs() < 1.0,
                "{bpm} BPM heard as {}",
                b.bpm
            );
            let period = 60.0 / bpm;
            let off = (b.first as f64 - 0.25).rem_euclid(period);
            let off = off.min(period - off);
            assert!(off < 0.03, "{bpm} BPM: first beat at {}", b.first);
            assert!(b.confidence > UNSURE, "{bpm} BPM: {}", b.confidence);
        }
    }

    #[test]
    fn a_swelling_chord_has_no_sure_beat() {
        // Two notes beating against each other, swelling every eight beats.
        let rate = 44_100.0f32;
        let tau = std::f32::consts::TAU;
        let swell = 8.0 * 60.0 / 110.0f32;
        let x: Vec<f32> = (0..(rate as usize * 17))
            .map(|i| {
                let t = i as f32 / rate;
                let env = ((t % swell) / swell * std::f32::consts::PI).sin() * 0.3;
                env * ((tau * 110.0 * t).sin() + (tau * 164.8 * t).sin())
            })
            .collect();
        assert!(detect(rate, &x, &[]).is_none_or(|b| b.confidence < UNSURE));
    }

    #[test]
    fn a_steady_tone_has_no_beat_or_little_confidence() {
        let rate = 22_050.0;
        let x: Vec<f32> = (0..(rate as usize * 10))
            .map(|i| (i as f32 * 0.05).sin() * 0.5)
            .collect();
        assert!(detect(rate, &x, &[]).is_none_or(|b| b.confidence < UNSURE));
        assert!(detect(rate, &x[..1000], &[]).is_none());
    }
}
