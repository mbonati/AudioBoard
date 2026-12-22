//! Offline music source separation: Hybrid Transformer Demucs (v4), run on
//! the CPU through the vendored [demucs.cpp](https://github.com/sevagh/demucs.cpp)
//! (see the crate's README).
//!
//! A [`Model`] is one ggml-format weights file: the 4-source `htdemucs`
//! models (drums, bass, other, vocals; the fine-tuned `htdemucs_ft_*` each
//! specialised in one of those) or the 6-source `htdemucs_6s` (adds guitar
//! and piano). [`Model::separate`] runs one pass over a stereo signal at
//! [`SAMPLE_RATE`], cut into a chunk per thread with overlapping, cross-faded
//! edges; nothing leaves the machine.

use std::ffi::{CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// The rate the models work at.
pub const SAMPLE_RATE: u32 = 44_100;

/// What a model's outputs are, in their order.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Source {
    Drums,
    Bass,
    Other,
    Vocals,
    Guitar,
    Piano,
}

const FOUR: [Source; 4] = [Source::Drums, Source::Bass, Source::Other, Source::Vocals];
const SIX: [Source; 6] = [
    Source::Drums,
    Source::Bass,
    Source::Other,
    Source::Vocals,
    Source::Guitar,
    Source::Piano,
];

/// Why a separation stopped.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Cancelled => f.write_str("cancelled"),
            Error::Failed(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for Error {}

mod ffi {
    use super::*;
    pub type Progress = extern "C" fn(*mut c_void, f32) -> c_int;
    unsafe extern "C" {
        pub fn ab_demix_load(
            path: *const c_char,
            sources: *mut c_int,
            err: *mut c_char,
            err_len: usize,
        ) -> *mut c_void;
        pub fn ab_demix_free(model: *mut c_void);
        #[allow(clippy::too_many_arguments)]
        pub fn ab_demix_run(
            model: *const c_void,
            left: *const f32,
            right: *const f32,
            n: usize,
            shift: c_int,
            keep: u32,
            out: *mut f32,
            progress: Option<Progress>,
            user: *mut c_void,
            err: *mut c_char,
            err_len: usize,
        ) -> c_int;
        pub fn ab_demix_sample_rate() -> c_int;
    }
}

fn message(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Whether this CPU runs the compiled code (on x86-64 it needs AVX2 and
/// FMA, as on every Intel Mac since 2013 and PCs since about then).
pub fn cpu_supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("f16c")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        true
    }
}

/// A loaded model, used read-only: passes may run on it from several
/// threads at once.
pub struct Model {
    ptr: *mut c_void,
    sources: &'static [Source],
}

// demucs.cpp only reads the model during inference (its own
// multi-threaded programs share one the same way).
unsafe impl Send for Model {}
unsafe impl Sync for Model {}

impl Drop for Model {
    fn drop(&mut self) {
        unsafe { ffi::ab_demix_free(self.ptr) }
    }
}

/// Seconds of context each thread's chunk shares with its neighbours,
/// cross-faded over (as demucs.cpp's multi-threaded programs, which use 0.75).
const CHUNK_OVERLAP_SECS: f64 = 1.5;
/// Below this, a chunk is not worth a thread.
const MIN_CHUNK_SECS: f64 = 8.0;

impl Model {
    /// Loads a ggml-format HT-Demucs weights file (a few seconds).
    pub fn load(path: &Path) -> Result<Model, String> {
        if !cpu_supported() {
            return Err("this processor lacks AVX2/FMA, which the separation needs".into());
        }
        debug_assert_eq!(unsafe { ffi::ab_demix_sample_rate() } as u32, SAMPLE_RATE);
        let c = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|_| "the model's path holds a NUL".to_owned())?;
        let mut sources: c_int = 0;
        let mut err = [0u8; 512];
        let ptr = unsafe {
            ffi::ab_demix_load(
                c.as_ptr(),
                &mut sources,
                err.as_mut_ptr() as *mut c_char,
                err.len(),
            )
        };
        if ptr.is_null() {
            return Err(message(&err));
        }
        Ok(Model {
            ptr,
            sources: if sources == 6 { &SIX } else { &FOUR },
        })
    }

    /// The sources it separates, in the order [`Self::separate`] returns
    /// them.
    pub fn sources(&self) -> &'static [Source] {
        self.sources
    }

    /// The mask of `keep`'s sources, and how many of them the model has.
    fn mask(&self, keep: &[Source]) -> (u32, usize) {
        let mut mask = 0u32;
        for (i, s) in self.sources.iter().enumerate() {
            if keep.contains(s) {
                mask |= 1 << i;
            }
        }
        (mask, mask.count_ones() as usize)
    }

    /// One pass of the model over the whole of `left`/`right` (at
    /// [`SAMPLE_RATE`]) on a single thread, with the time shift `shift` in
    /// samples (`None`: random). Returns the left and right of each source
    /// in `keep` the model has, in the model's order.
    pub fn separate_chunk(
        &self,
        left: &[f32],
        right: &[f32],
        shift: Option<u32>,
        keep: &[Source],
        progress: &mut dyn FnMut(f32) -> bool,
    ) -> Result<Vec<[Vec<f32>; 2]>, Error> {
        let n = left.len().min(right.len());
        let (mask, k) = self.mask(keep);
        let mut out = vec![0.0f32; k * 2 * n];
        extern "C" fn tramp(user: *mut c_void, f: f32) -> c_int {
            let cb = unsafe { &mut *(user as *mut &mut dyn FnMut(f32) -> bool) };
            cb(f.clamp(0.0, 1.0)) as c_int
        }
        let mut cb: &mut dyn FnMut(f32) -> bool = progress;
        let mut err = [0u8; 512];
        let rc = unsafe {
            ffi::ab_demix_run(
                self.ptr,
                left.as_ptr(),
                right.as_ptr(),
                n,
                shift.map_or(-1, |s| s.min(i32::MAX as u32) as c_int),
                mask,
                out.as_mut_ptr(),
                Some(tramp),
                &mut cb as *mut _ as *mut c_void,
                err.as_mut_ptr() as *mut c_char,
                err.len(),
            )
        };
        match rc {
            0 => {}
            1 => return Err(Error::Cancelled),
            _ => return Err(Error::Failed(message(&err))),
        }
        let mut res = Vec::with_capacity(k);
        let mut it = out.chunks_exact(n.max(1));
        for _ in 0..k {
            let l = it.next().map(|c| c.to_vec()).unwrap_or_default();
            let r = it.next().map(|c| c.to_vec()).unwrap_or_default();
            res.push([l, r]);
        }
        Ok(res)
    }

    /// The sources of `keep` this model has, in the order it returns them.
    pub fn kept(&self, keep: &[Source]) -> Vec<Source> {
        self.sources.iter().copied().filter(|s| keep.contains(s)).collect()
    }

    /// One pass over the whole signal, on up to `threads` threads: the
    /// signal is cut into a chunk per thread, each with
    /// `CHUNK_OVERLAP_SECS` of its neighbours' audio on either side, and the
    /// chunks' results are cross-faded over their overlaps. `progress` gets
    /// each chunk's fraction done (0…1; the chunks cut the signal in equal
    /// parts, in order) and returns false to cancel; it is called from the
    /// worker threads. Returns the sources of `keep` the
    /// model has, in [`Self::kept`]'s order.
    pub fn separate(
        &self,
        left: &[f32],
        right: &[f32],
        threads: usize,
        shift: Option<u32>,
        keep: &[Source],
        progress: &(dyn Fn(&[f32]) -> bool + Sync),
    ) -> Result<Vec<[Vec<f32>; 2]>, Error> {
        let n = left.len().min(right.len());
        let k = self.mask(keep).1;
        let rate = SAMPLE_RATE as f64;
        let most = ((n as f64 / rate) / MIN_CHUNK_SECS).floor().max(1.0) as usize;
        let chunks = threads.clamp(1, most);
        let overlap = (CHUNK_OVERLAP_SECS * rate) as usize;
        let len = n.div_ceil(chunks);
        // Each chunk: [a, b) it is responsible for, [lo, hi) it reads.
        let spans: Vec<(usize, usize, usize, usize)> = (0..chunks)
            .map(|i| {
                let a = (i * len).min(n);
                let b = ((i + 1) * len).min(n);
                (a, b, a.saturating_sub(overlap), (b + overlap).min(n))
            })
            .collect();

        let done: Vec<AtomicU32> = (0..chunks).map(|_| AtomicU32::new(0)).collect();
        let stop = AtomicBool::new(false);
        let results: Vec<Result<Vec<[Vec<f32>; 2]>, Error>> = std::thread::scope(|s| {
            let handles: Vec<_> = spans
                .iter()
                .enumerate()
                .map(|(i, &(_, _, lo, hi))| {
                    let (done, stop) = (&done, &stop);
                    std::thread::Builder::new()
                        .name(format!("demix-{i}"))
                        .stack_size(16 << 20)
                        .spawn_scoped(s, move || {
                            let mut cb = |f: f32| {
                                done[i].store(f.to_bits(), Ordering::Relaxed);
                                let all: Vec<f32> = done
                                    .iter()
                                    .map(|d| f32::from_bits(d.load(Ordering::Relaxed)))
                                    .collect();
                                if stop.load(Ordering::Relaxed) || !progress(&all) {
                                    stop.store(true, Ordering::Relaxed);
                                    return false;
                                }
                                true
                            };
                            let r = self.separate_chunk(
                                &left[lo..hi],
                                &right[lo..hi],
                                shift,
                                keep,
                                &mut cb,
                            );
                            if r.is_err() {
                                stop.store(true, Ordering::Relaxed);
                            }
                            r
                        })
                        .expect("a separation thread")
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|_| Err(Error::Failed("a separation thread failed".into()))))
                .collect()
        });

        let mut parts = Vec::with_capacity(chunks);
        for r in results {
            match r {
                Ok(p) => parts.push(p),
                Err(Error::Failed(e)) => return Err(Error::Failed(e)),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
            }
        }

        // Overlap-add with linear ramps over the shared context.
        let mut out: Vec<[Vec<f32>; 2]> = (0..k).map(|_| [vec![0.0; n], vec![0.0; n]]).collect();
        let mut weight = vec![0.0f32; n];
        for (part, &(a, b, lo, hi)) in parts.iter().zip(&spans) {
            for j in lo..hi {
                // 1 over its own part, falling towards 0 across the
                // context it read from its neighbours; the sum of weights
                // is divided out below, so each overlap is a cross-fade.
                let w = if j < a {
                    (j - lo + 1) as f32 / (a - lo + 1) as f32
                } else if j >= b {
                    (hi - j) as f32 / (hi - b + 1) as f32
                } else {
                    1.0
                };
                weight[j] += w;
                for (s, src) in part.iter().enumerate() {
                    out[s][0][j] += src[0][j - lo] * w;
                    out[s][1][j] += src[1][j - lo] * w;
                }
            }
        }
        for (j, &w) in weight.iter().enumerate() {
            if w > 0.0 && w != 1.0 {
                let g = 1.0 / w;
                for src in out.iter_mut() {
                    src[0][j] *= g;
                    src[1][j] *= g;
                }
            }
        }
        Ok(out)
    }
}
