//! Measuring and normalising audio files: peak, true peak and loudness.
//!
//! - **Sample peak**: the largest sample, in dBFS.
//! - **True peak** (dBTP): the peak between the samples too, found on the
//!   signal upsampled 4× (ITU-R BS.1770-4, annex 2), so that a file
//!   normalised to −1 dBTP doesn't clip once converted or encoded.
//! - **Integrated loudness** (LUFS): ITU-R BS.1770-4 / EBU R128, K-weighted
//!   and gated (400 ms blocks overlapping by 75 %, the absolute gate at
//!   −70 LUFS, the relative one 10 LU under the ungated loudness).
//!
//! Plus a band-limited sample-rate converter ([`resample`]) for the stem
//! separation, which works at 44.1 kHz.

use std::f64::consts::PI;
use std::io::{BufWriter, Write};
use std::path::Path;

/// A level measured: sample and true peak in dB, loudness in LUFS (None:
/// silent, under the absolute gate).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    pub peak_db: f32,
    pub true_peak_db: f32,
    pub lufs: Option<f32>,
}

pub fn db(gain: f32) -> f32 {
    20.0 * gain.max(1e-12).log10()
}

pub fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Measures a signal: one channel (`right` empty) or two.
pub fn measure(rate: f32, left: &[f32], right: &[f32]) -> Level {
    let chans: Vec<&[f32]> = if right.is_empty() {
        vec![left]
    } else {
        vec![left, right]
    };
    let peak = chans
        .iter()
        .flat_map(|c| c.iter())
        .fold(0.0f32, |m, x| m.max(x.abs()));
    let tp = chans
        .iter()
        .map(|c| true_peak(c))
        .fold(0.0f32, f32::max)
        .max(peak);
    Level {
        peak_db: db(peak),
        true_peak_db: db(tp),
        lufs: integrated_lufs(rate, &chans),
    }
}

/// How to normalise.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// The (true) peak at this many dBTP.
    Peak(f32),
    /// The integrated loudness at this many LUFS, the true peak kept at
    /// or under `ceiling` dBTP (the gain is lowered if needed).
    Loudness { lufs: f32, ceiling: f32 },
}

impl Target {
    pub fn label(&self) -> String {
        match *self {
            Target::Peak(p) => format!("peak {p:+.1} dBTP"),
            Target::Loudness { lufs, .. } => format!("{lufs:.0} LUFS"),
        }
    }
}

/// The gain, in dB, that brings a signal measured as `level` to `target`
/// (0 for silence).
pub fn gain_for(level: &Level, target: Target) -> f32 {
    if level.true_peak_db < -120.0 {
        return 0.0;
    }
    match target {
        Target::Peak(p) => p - level.true_peak_db,
        Target::Loudness { lufs, ceiling } => match level.lufs {
            Some(l) => (lufs - l).min(ceiling - level.true_peak_db),
            None => 0.0,
        },
    }
}

// ---------------------------------------------------------------------------
// True peak
// ---------------------------------------------------------------------------

/// Taps per phase of the 4× interpolator.
const TP_TAPS: usize = 12;

/// The 4× interpolator's phases 1…3 (phase 0 is the samples themselves):
/// a Kaiser-windowed sinc.
fn tp_phases() -> [[f32; TP_TAPS]; 3] {
    let mut h = [[0.0f32; TP_TAPS]; 3];
    let half = TP_TAPS as f64 / 2.0;
    for (p, row) in h.iter_mut().enumerate() {
        let frac = (p + 1) as f64 / 4.0;
        for (k, v) in row.iter_mut().enumerate() {
            // Tap k weighs sample (i - half + 1 + k), at distance t.
            let t = k as f64 - (half - 1.0) - frac;
            *v = (sinc(t) * kaiser(t / half, 8.0)) as f32;
        }
    }
    h
}

fn true_peak(x: &[f32]) -> f32 {
    let h = tp_phases();
    let n = x.len();
    let half = TP_TAPS / 2;
    let mut peak = 0.0f32;
    let at = |j: isize| -> f32 {
        if j < 0 || j as usize >= n {
            0.0
        } else {
            x[j as usize]
        }
    };
    for i in 0..n {
        peak = peak.max(x[i].abs());
        // Only bother between samples that are near the peak so far.
        if x[i].abs() < peak * 0.5 && at(i as isize + 1).abs() < peak * 0.5 {
            continue;
        }
        for row in &h {
            let mut s = 0.0f32;
            for (k, &c) in row.iter().enumerate() {
                s += c * at(i as isize + 1 - half as isize + k as isize);
            }
            peak = peak.max(s.abs());
        }
    }
    peak
}

// ---------------------------------------------------------------------------
// Loudness (BS.1770)
// ---------------------------------------------------------------------------

/// A biquad's coefficients (b0 b1 b2 a1 a2).
#[derive(Clone, Copy)]
struct Biquad([f64; 5]);

impl Biquad {
    fn run(&self, x: &[f32]) -> Vec<f64> {
        let [b0, b1, b2, a1, a2] = self.0;
        let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
        x.iter()
            .map(|&v| {
                let v = v as f64;
                let y = b0 * v + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
                x2 = x1;
                x1 = v;
                y2 = y1;
                y1 = y;
                y
            })
            .collect()
    }

    fn run64(&self, x: &[f64]) -> Vec<f64> {
        let [b0, b1, b2, a1, a2] = self.0;
        let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
        x.iter()
            .map(|&v| {
                let y = b0 * v + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
                x2 = x1;
                x1 = v;
                y2 = y1;
                y1 = y;
                y
            })
            .collect()
    }
}

/// The K-weighting filters at `rate`: the high shelf (head) then the high
/// pass (RLB), designed as in libebur128 so that they match the standard's
/// 48 kHz coefficients there and hold at other rates.
fn k_weighting(rate: f64) -> (Biquad, Biquad) {
    let f0 = 1681.974450955533;
    let g = 3.999843853973347;
    let q = 0.7071752369554196;
    let k = (PI * f0 / rate).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad([
        (vh + vb * k / q + k * k) / a0,
        2.0 * (k * k - vh) / a0,
        (vh - vb * k / q + k * k) / a0,
        2.0 * (k * k - 1.0) / a0,
        (1.0 - k / q + k * k) / a0,
    ]);
    let f0 = 38.13547087602444;
    let q = 0.5003270373238773;
    let k = (PI * f0 / rate).tan();
    let a0 = 1.0 + k / q + k * k;
    let hp = Biquad([
        1.0,
        -2.0,
        1.0,
        2.0 * (k * k - 1.0) / a0,
        (1.0 - k / q + k * k) / a0,
    ]);
    (shelf, hp)
}

/// The integrated loudness of one or two channels, or None when silent.
pub fn integrated_lufs(rate: f32, chans: &[&[f32]]) -> Option<f32> {
    let rate = rate.max(1.0) as f64;
    let (shelf, hp) = k_weighting(rate);
    let n = chans.iter().map(|c| c.len()).min().unwrap_or(0);
    let block = (0.4 * rate) as usize;
    let hop = (0.1 * rate) as usize;
    if n < block || hop == 0 {
        return None;
    }
    // Per channel, the K-weighted signal's squares, summed per hop.
    let hops = n / hop;
    let mut energy = vec![0.0f64; hops];
    for c in chans {
        let y = hp.run64(&shelf.run(&c[..n]));
        for (h, e) in energy.iter_mut().enumerate() {
            *e += y[h * hop..(h + 1) * hop].iter().map(|v| v * v).sum::<f64>();
        }
    }
    // 400 ms blocks = 4 hops.
    let blocks: Vec<f64> = energy
        .windows(4)
        .map(|w| w.iter().sum::<f64>() / (4 * hop) as f64)
        .collect();
    let lufs = |z: f64| -0.691 + 10.0 * z.max(1e-30).log10();
    let gated: Vec<f64> = blocks.iter().copied().filter(|&z| lufs(z) > -70.0).collect();
    if gated.is_empty() {
        return None;
    }
    let mean = gated.iter().sum::<f64>() / gated.len() as f64;
    let rel = lufs(mean) - 10.0;
    let kept: Vec<f64> = gated.into_iter().filter(|&z| lufs(z) > rel).collect();
    if kept.is_empty() {
        return None;
    }
    Some(lufs(kept.iter().sum::<f64>() / kept.len() as f64) as f32)
}

// ---------------------------------------------------------------------------
// Sample-rate conversion
// ---------------------------------------------------------------------------

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-9 {
        1.0
    } else {
        (PI * x).sin() / (PI * x)
    }
}

/// Bessel I0, by its series.
fn i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > 1e-12 * sum {
        term *= (x / (2.0 * k)) * (x / (2.0 * k));
        sum += term;
        k += 1.0;
    }
    sum
}

/// Kaiser window at `t` in −1…1.
fn kaiser(t: f64, beta: f64) -> f64 {
    if t.abs() > 1.0 {
        0.0
    } else {
        i0(beta * (1.0 - t * t).sqrt()) / i0(beta)
    }
}

/// `x` (at `from` Hz) at `to` Hz: a windowed-sinc converter (64 zero
/// crossings, Kaiser β 9, the cut-off just under the lower Nyquist), good
/// to better than −90 dB in the pass band.
pub fn resample(x: &[f32], from: f64, to: f64) -> Vec<f32> {
    if (from - to).abs() < 1e-6 || x.is_empty() {
        return x.to_vec();
    }
    const ZEROS: usize = 32;
    const PHASES: usize = 512;
    let ratio = to / from;
    // Cut-off as a fraction of the input's Nyquist.
    let cut = ratio.min(1.0) * 0.97;
    let half = (ZEROS as f64 / cut).ceil() as isize;
    // The kernel, tabulated at PHASES steps per input sample.
    let len = (half as usize) * PHASES;
    let table: Vec<f32> = (0..=len + 1)
        .map(|i| {
            let t = i as f64 / PHASES as f64;
            (cut * sinc(cut * t) * kaiser(t / half as f64, 9.0)) as f32
        })
        .collect();
    let kern = |t: f64| -> f32 {
        let p = t.abs() * PHASES as f64;
        let i = p as usize;
        if i >= len {
            return 0.0;
        }
        let f = (p - i as f64) as f32;
        table[i] + (table[i + 1] - table[i]) * f
    };
    let n_out = ((x.len() as f64) * ratio).round() as usize;
    let n = x.len() as isize;
    (0..n_out)
        .map(|m| {
            let pos = m as f64 / ratio;
            let c = pos.floor() as isize;
            let mut s = 0.0f32;
            for j in (c - half + 1)..=(c + half) {
                if j >= 0 && j < n {
                    s += x[j as usize] * kern(pos - j as f64);
                }
            }
            s
        })
        .collect()
}

// ---------------------------------------------------------------------------
// WAV files
// ---------------------------------------------------------------------------

/// How a file's samples are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bits {
    /// 32-bit float: no clipping, whatever the level.
    Float32,
    /// 24-bit integer.
    Int24,
}

/// Writes one channel (`right` empty) or two as a WAV file.
pub fn write_wav(path: &Path, rate: u32, left: &[f32], right: &[f32], bits: Bits) -> Result<(), String> {
    let chans: u16 = if right.is_empty() { 1 } else { 2 };
    let frames = if right.is_empty() {
        left.len()
    } else {
        left.len().min(right.len())
    };
    let bytes: u16 = match bits {
        Bits::Float32 => 4,
        Bits::Int24 => 3,
    };
    let data = frames as u64 * chans as u64 * bytes as u64;
    if data > u32::MAX as u64 - 64 {
        return Err("too long for a WAV file (4 GB)".into());
    }
    let data = data as u32;
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut out = BufWriter::with_capacity(1 << 20, file);
    let mut head = Vec::with_capacity(64);
    let float = bits == Bits::Float32;
    // Float WAVs carry a fact chunk and an 18-byte fmt (cbSize 0).
    let fmt_len: u32 = if float { 18 } else { 16 };
    let fact: u32 = if float { 12 } else { 0 };
    head.extend_from_slice(b"RIFF");
    head.extend_from_slice(&(4 + 8 + fmt_len + fact + 8 + data).to_le_bytes());
    head.extend_from_slice(b"WAVEfmt ");
    head.extend_from_slice(&fmt_len.to_le_bytes());
    head.extend_from_slice(&(if float { 3u16 } else { 1 }).to_le_bytes());
    head.extend_from_slice(&chans.to_le_bytes());
    head.extend_from_slice(&rate.to_le_bytes());
    head.extend_from_slice(&(rate * chans as u32 * bytes as u32).to_le_bytes());
    head.extend_from_slice(&(chans * bytes).to_le_bytes());
    head.extend_from_slice(&(bytes * 8).to_le_bytes());
    if float {
        head.extend_from_slice(&0u16.to_le_bytes());
        head.extend_from_slice(b"fact");
        head.extend_from_slice(&4u32.to_le_bytes());
        head.extend_from_slice(&(frames as u32).to_le_bytes());
    }
    head.extend_from_slice(b"data");
    head.extend_from_slice(&data.to_le_bytes());
    out.write_all(&head).map_err(|e| e.to_string())?;
    let mut buf = Vec::with_capacity(1 << 16);
    let put = |x: f32, buf: &mut Vec<u8>| match bits {
        Bits::Float32 => buf.extend_from_slice(&x.to_le_bytes()),
        Bits::Int24 => {
            let v = (x as f64 * 8_388_607.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
            buf.extend_from_slice(&v.to_le_bytes()[..3]);
        }
    };
    for i in 0..frames {
        put(left[i], &mut buf);
        if chans == 2 {
            put(right[i], &mut buf);
        }
        if buf.len() >= 1 << 16 {
            out.write_all(&buf).map_err(|e| e.to_string())?;
            buf.clear();
        }
    }
    out.write_all(&buf).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: f32, hz: f32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(rate * secs) as usize)
            .map(|i| (i as f32 / rate * hz * std::f32::consts::TAU).sin() * amp)
            .collect()
    }

    #[test]
    fn a_sine_reads_as_ebu_3341_says() {
        // EBU Tech 3341: a 1 kHz sine at −23 dBFS in both channels reads
        // −23 LUFS (at any rate).
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            let s = sine(rate, 997.0, 5.0, gain(-23.0));
            let l = integrated_lufs(rate, &[&s, &s]).unwrap();
            assert!((l + 23.0).abs() < 0.05, "{rate}: {l}");
        }
        // −20 dBFS in one channel: −23.0 − 3.0.
        let s = sine(48_000.0, 997.0, 5.0, 0.1);
        let l = integrated_lufs(48_000.0, &[&s]).unwrap();
        assert!((l + 23.01).abs() < 0.05, "{l}");
        assert_eq!(integrated_lufs(48_000.0, &[&vec![0.0; 48_000]]), None);
    }

    #[test]
    fn the_true_peak_finds_what_is_between_the_samples() {
        // A sine at a quarter of the rate, phased so the samples miss its
        // crests: they read 0.707, the true peak is 1.
        let rate = 48_000.0;
        let s: Vec<f32> = (0..4800)
            .map(|i| (i as f32 * std::f32::consts::FRAC_PI_2 + std::f32::consts::FRAC_PI_4).sin())
            .collect();
        let m = measure(rate, &s, &[]);
        assert!((m.peak_db + 3.01).abs() < 0.05, "{}", m.peak_db);
        assert!(m.true_peak_db.abs() < 0.3, "{}", m.true_peak_db);
    }

    #[test]
    fn normalising_reaches_the_target() {
        let rate = 44_100.0;
        let s = sine(rate, 440.0, 3.0, 0.25);
        let m = measure(rate, &s, &s);
        let g = gain_for(&m, Target::Peak(-1.0));
        assert!((m.true_peak_db + g + 1.0).abs() < 0.01);
        let g = gain_for(&m, Target::Loudness { lufs: -14.0, ceiling: -1.0 });
        let louder: Vec<f32> = s.iter().map(|x| x * gain(g)).collect();
        let m2 = measure(rate, &louder, &louder);
        // −14 LUFS would need the sine above −1 dBTP: the ceiling holds.
        assert!(m2.true_peak_db <= -0.99, "{}", m2.true_peak_db);
        let g = gain_for(&m, Target::Loudness { lufs: -20.0, ceiling: -1.0 });
        let quieter: Vec<f32> = s.iter().map(|x| x * gain(g)).collect();
        let m3 = measure(rate, &quieter, &quieter);
        assert!((m3.lufs.unwrap() + 20.0).abs() < 0.05, "{:?}", m3.lufs);
    }

    #[test]
    fn resampling_keeps_a_tone_and_its_length() {
        let s = sine(48_000.0, 1000.0, 1.0, 0.5);
        let r = resample(&s, 48_000.0, 44_100.0);
        assert_eq!(r.len(), 44_100);
        let want = sine(44_100.0, 1000.0, 1.0, 0.5);
        // Away from the edges, the error is tiny.
        let err = r[1000..43_000]
            .iter()
            .zip(&want[1000..43_000])
            .fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(err < 1e-3, "{err}");
        let back = resample(&r, 44_100.0, 48_000.0);
        assert_eq!(back.len(), 48_000);
        let err = back[2000..46_000]
            .iter()
            .zip(&s[2000..46_000])
            .fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(err < 2e-3, "{err}");
    }

    #[test]
    fn wav_files_read_back() {
        let dir = std::env::temp_dir().join(format!("loudness-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = sine(44_100.0, 440.0, 0.5, 0.5);
        for (bits, name) in [(Bits::Float32, "f.wav"), (Bits::Int24, "i.wav")] {
            let p = dir.join(name);
            write_wav(&p, 44_100, &s, &s, bits).unwrap();
            let pcm = crate::audio::sample::decode_pcm(&std::fs::read(&p).unwrap()).unwrap();
            assert_eq!(pcm.rate, 44_100.0);
            assert_eq!(pcm.left.len(), s.len());
            let err = pcm.left.iter().zip(&s).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(err < 1e-6, "{name}: {err}");
            assert_eq!(pcm.right.len(), s.len());
        }
        let p = dir.join("mono.wav");
        write_wav(&p, 48_000, &s, &[], Bits::Float32).unwrap();
        let pcm = crate::audio::sample::decode_pcm(&std::fs::read(&p).unwrap()).unwrap();
        assert!(pcm.right.is_empty() && pcm.rate == 48_000.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
