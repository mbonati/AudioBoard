# audioboard-demix

Offline music source separation for AudioBoard: the Stems node's **SPLIT** turns a track into stems (vocals,
drums, bass, guitar, keys and the rest) with Meta's **Hybrid Transformer Demucs** (v4), run on the CPU through
[demucs.cpp](https://github.com/sevagh/demucs.cpp), compiled into the app. Nothing is sent anywhere: once the
model files are installed, separation works without a network.

## What is in it

| Path | What |
| --- | --- |
| `src/lib.rs` | the Rust API: `Model::load`, `Model::separate` (one pass, multi-threaded), `cpu_supported` |
| `cpp/shim.cpp` | a C interface over demucs.cpp: load, free, run one pass with progress and cancel |
| `cpp/audioboard_hooks.hpp` | the two hooks the vendored sources call (below) |
| `cpp/audioboard_math.hpp` | GELU and GLU over whole runs of floats, with Eigen's SIMD `erf` and `exp` |
| `vendor/demucs.cpp/` | demucs.cpp's library sources (`src/`), MIT, from commit `4edae497` |
| `vendor/eigen/` | Eigen's headers (`Eigen/`, `unsupported/Eigen/`), MPL 2.0, at commit `dd8c71e6` (demucs.cpp's submodule) |
| `build.rs` | compiles them with `cc`, always at `-O3` (even in debug builds) |
| `tests/bench.rs` | an ignored benchmark: one segment on 1, 3, 6 threads |
| `tests/kernels/` | the rewritten kernels checked against demucs.cpp's own (`run.sh`) |

The rest of the feature lives in the app: `src/audio/modules/stems/split.rs` (which models, passes, the
remainder stem, normalisation, files, progress), `src/audio/loudness.rs` (LUFS, true peak, resampling, WAV
writing) and `src/ui/stems_split.rs` (the window).

## How a separation runs

1. The track's sound (already decoded by Stems) is converted to 44.1 kHz stereo, the models' rate, with a
   windowed-sinc converter.
2. Each model needed runs over the whole track. `Model::separate` cuts it into one chunk per physical core,
   each with 1.5 s of its neighbours on either side, runs the chunks on their own threads (each splitting its
   chunk into Demucs' 7.8 s segments, overlapped by 25 %), and cross-fades the chunks' results over the
   shared context. Several passes (the *Best* quality) use different time shifts and are averaged.
3. **Other** is the track minus the other stems chosen, computed at the track's own rate, so the stems
   always add up to the original exactly (they null against it).
4. The stems go back to the track's rate and channels, are normalised if asked, and written as WAV files in
   "‹name› Stems" beside the track's file.

| Quality | Models | Passes |
| --- | --- | --- |
| Fast | `htdemucs_6s` for everything | 1 |
| High | `htdemucs_ft_vocals`, `_drums`, `_bass` for those stems; `htdemucs_6s` for guitar and keys | 1 |
| Best | as High | 3, at shifts spread over 0.5 s |

Only the models the chosen stems need are run (Vocals + Other at High runs the vocals model alone).
The fine-tuned models are Demucs' best for vocals, drums and bass (MUSDB18 SDR about 0.2–0.5 dB over
`htdemucs`); the 6-source model is the only one with guitar and piano.

**Speed.** demucs.cpp's kernels are rewritten for speed (below): one 7.8 s segment of the 6-source model
takes 22 s on one core of an Intel i7-9750H, against 87 s with upstream's code in the same conditions, about
**four times faster**. With every core busy each segment is slower (memory bandwidth, turbo): six segments at
once take 65 s on the six cores. In all, about 6.5 s of a core per second of music per model pass: a
4-minute song takes about 4–5 minutes at Fast on that laptop and four times that at High (four models), three
times that again at Best; Apple Silicon is quicker. A laptop that throttles under a long load (`pmset -g therm`
shows `CPU_Speed_Limit`) takes longer, up to twice. More threads than physical cores gain nothing. Memory: a
few hundred MB per thread. The separation threads flush denormal floats to zero (FTZ/DAZ, set and restored by
the shim): quiet passages otherwise slow x86 down many times over.

`AB_DEMIX_ACCELERATE=1` at build time (macOS) sends the matrix products to Accelerate's BLAS instead of
Eigen's: the same speed on the i7; untried on Apple Silicon, where it would use the AMX units.

**CPU.** On x86-64 the code is built for AVX2, FMA and F16C (Intel Haswell, 2013, and later; AMD since
2015). `cpu_supported()` checks before anything runs, and the app says so instead of crashing elsewhere.

## The models

The weights are the original Demucs v4 checkpoints (Meta, MIT licence) converted to demucs.cpp's ggml format
by its author, published on [Hugging Face](https://huggingface.co/datasets/Retrobear/demucs.cpp):

| File | Size | Used for |
| --- | --- | --- |
| `ggml-model-htdemucs-6s-f16.bin` | 55 MB | Fast; guitar and keys |
| `ggml-model-htdemucs_ft_vocals-4s-f16.bin` | 84 MB | vocals (High, Best) |
| `ggml-model-htdemucs_ft_drums-4s-f16.bin` | 84 MB | drums (High, Best) |
| `ggml-model-htdemucs_ft_bass-4s-f16.bin` | 84 MB | bass (High, Best) |

Install them once with

```bash
scripts/fetch-stem-models.sh
```

(`--fast` fetches the 6-source model alone; a folder as argument puts them there). The script downloads a
pinned revision and checks each file's SHA-256; it is the only step that goes online. The app looks for the
files, in order, in `$AUDIOBOARD_MODELS`, in the app (`AudioBoard.app/Contents/Resources/models`, or `models`
beside the program), in the user's data folder (`~/Library/Application Support/AudioBoard/models`,
`%APPDATA%\AudioBoard\models`, `~/.local/share/audioboard/models`) and in the source tree's `models/`.
`scripts/package.sh` bundles `models/` into the packages when it is there, so a build can ship ready to split.

## Changes to demucs.cpp

The hooks, both marked, so that the vendored sources can be refreshed by copying upstream's `src/` and redoing
them:

- every `std::cout` became `audioboard_log()`, a stream that drops what is written (the library logs each
  segment);
- the pass's random shift (`rand() % max_shift` in `model_apply.cpp`) became
  `audioboard_shift_offset(max_shift)`, which takes the shift the shim chose for the thread, so passes are
  reproducible and the *Best* passes each use a different one.

`model.hpp` includes `audioboard_hooks.hpp` for them.

And the kernels, for speed. Profiled, upstream spent about four fifths of its time outside the matrix products,
copying memory; now about half. Same shapes, same arithmetic:

- **Convolutions** (`conv.hpp`, rewritten): tensors are column-major, so a (C, H, W) input keeps its channels
  contiguous; im2col copies whole channel runs into a tile of a few MB that stays in cache, and the GEMM
  writes the output in place. A (Cout, Cin, KH, KW) weight already is the matrix that order needs: it is
  mapped, not shuffled and copied on every call. Transposed convolutions multiply the input once and
  scatter-add the kernel's taps, where upstream ran a GEMM over a mostly-zero matrix four times the size. A
  1D convolution over a batch of one needs no shuffles.
- **Group norm, layer norm, layer scale, GLU** (`layers.cpp`, `layers.hpp`): one pass after another down the
  memory, statistics in double, where upstream copied a strided slice per row and group.
- **Attention** (`common_encoder_layer`): each head reads its columns of Q, K and V in place, and the softmax
  runs over blocks of 128 queries, transposed so each query's scores are one contiguous column; upstream
  copied every head out and built the whole score matrix plus two broadcast copies of it. The final group norm
  runs in place.
- **GELU and GLU**: Eigen's SIMD `erf` and `exp` (`cpp/audioboard_math.hpp`).

`tests/kernels/run.sh` checks every one against upstream's (kept in `tests/kernels/upstream/`) on random data,
for every shape the models use: the largest difference is about 1e-6 of the values, float rounding.

## Tests

`cargo test` runs the app's unit tests for the planning, the loudness meter (against EBU Tech 3341), the true
peak, the resampler and the WAV writer. With the models installed,

```bash
cargo test --release separates_a_real_mix -- --ignored --nocapture
```

mixes 30 s of the Showcase demo's drums, bass and keys stems, separates the mix (`SPLIT_QUALITY=fast|high|best`)
and checks each stem against the part it came from (its SDR), and that the stems add up to the mix (the mix is
3 dB down, so that it stays under full scale: the app's WAV reader clips above it). Measured (December 2026):
Fast, drums 7.5 dB, bass 26.4 dB, the 30 s in 53 s on six cores; High (before the kernels' rewrite), drums
10.7 dB, bass 27.2 dB. The demo's "keys" are
synthesizers, which the models (trained on real pianos) leave in Other, so they are not scored.

How one segment's time scales with threads on this machine:

```bash
DEMIX_MODEL=path/to/ggml-model-htdemucs-6s-f16.bin DEMIX_THREADS=1,3,6 \
  cargo test --release -p audioboard-demix --test bench -- --ignored --nocapture
```

The kernels against upstream's (a C++17 compiler; no models needed):

```bash
crates/audioboard-demix/tests/kernels/run.sh
```

## Licences

demucs.cpp: MIT (`vendor/demucs.cpp/LICENSE`). Eigen: MPL 2.0 (`vendor/eigen/COPYING.MPL2`; only its
headers are used, unmodified). Demucs and its weights: MIT, © Meta Platforms.
