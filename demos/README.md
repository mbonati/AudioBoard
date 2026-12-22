# Demos

Projects shipped with AudioBoard. Each one is a folder holding a `.audioboard` project and the audio files it
plays (by a path relative to the project). Open them from the File menu → **Open Demo**; they open unsaved,
so **Save as…** keeps a copy of your own.

The packages copy this folder whole: into `AudioBoard.app/Contents/Resources/demos` on macOS, beside the
executable on Linux and Windows (see `scripts/package.sh`).

## Showcase

*Showcase* is a piece of just over three minutes written for AudioBoard and played only by AudioBoard. It
is 72 bars at 90 BPM in D minor, in seven sections, each a scene of the song:

| Section    | Bars  | Harmony                                     | What happens |
|------------|-------|---------------------------------------------|--------------|
| Dawn       | 1–8   | Dm9 · B♭maj7 · Gm9 · A7sus4 → A7            | Drone, a choir of fifths, Vesper and bells open the door; Quartz keys, the first riser |
| Tide       | 9–24  | Dm7 · B♭maj7 · Fmaj7 · Cadd9, twice         | The theme, then its answer; hats, then the kick; the Starlings and the growing tree join |
| Ascent     | 25–32 | Gm9 · B♭maj7 · C6 · A7♭9                    | The Foundation's filter opens over eight bars; strings swell, a snare roll |
| Bloom      | 33–48 | Em9 · Cmaj7 · G · Dadd9, twice              | A step up in E minor: the song's key moves every live node with it; everything at once |
| Drift      | 49–56 | Cmaj7 · Bm7 · B♭maj7 · A7 (C–B–B♭–A in the bass) | The floor drops away, Frakture shatters the harmony, the bells play only A, D and E |
| Homecoming | 57–64 | Dm9 · B♭maj7 · Gm9 · A7                     | The theme again, at home, into the cadence |
| Afterglow  | 65–74 | Dm(add9) · B♭maj7♯11 · Dm(add9)             | Fifths and bells into the hall; the song stops |

**The stems** (`Showcase/stems`, MP3 at 128 kbps) are the score played by AudioBoard's own instruments in the
offline engine: Fjord and Pops 66 (drums), Sibyl (Sub Bass, the Night Drive arpeggio, Warm Analog Pad,
Prophet Strings, Sweep Riser) and Quartz (Glass Piano, Bell Tower). The lead is Sibyl's Unison Lead
with Quartz's Breath Flute over it, both without glide or vibrato: the notes stand still. They belong to the
project and ship with it under AudioBoard's license.

**The board** plays them on three Stems nodes (Foundation, Harmony, Melody & Air), each cut into a slice per
scene. Live nodes play over them: Drone → Resonator, Vesper, Aether, a Step Sequencer seeding Stormo, MIDIcer →
Quartz, Automa → Quartz, Colloid → Sibyl → Delay, Orrery → Pops 66. All of them go into a Mixer with four groups
(Rhythm, Harmony, Atmos, Generative) and four FX returns (Hall: Reverb with shimmer; Echo: PingPong; Shatter:
Frakture; Clouds: Granular an octave up). Its output goes through Tape and the Equalizer into the Master
mixer. Every scene sets the levels, the hall send, the filter, Frakture, Stormo's scale and the MIDIcer's
chord; the song morphs into most of them.

## Pulse Code

*Pulse Code* is minimal, rhythmic and almost techno: clicks, sine blips, sub pulses and 1-bit noise in the manner
of Alva Noto. It is 72 bars at 124 BPM on F minor pentatonic, about two and a half minutes. No audio files: the
board plays all of it live, on its own sequencers.

| Section      | Bars  | What happens |
|--------------|-------|--------------|
| Init         | 1–8   | Nullpunkt's raster of clicks and static, Aether's shards, the hum on F |
| Carrier      | 9–24  | Fjord's kick on F1 four to the floor, the sub on the off-beats, metal hats, Orrery's ticks |
| Signal       | 25–40 | The Code sequencer's pure sines, the swarm, the data bleeps; more stutter |
| Dropout      | 41–48 | No kick: Nullpunkt broken (skips, reverses, warps), Frakture shatters everything, the filter opens |
| Transmission | 49–64 | Everything, busier |
| Decay        | 65–74 | A few clicks and sines into the space; the song stops |

**The board** has these nodes:

- **Rhythm.** Nullpunkt's four voices on Euclidean patterns of their own lengths. Fjord ("Sub Boom") on its own
  sequencer: the kick, a tom tuned to C3 as a blip, metal hats. Orrery's rings of 16, 13 and 7 steps play Pops
  66 tuned short and high.
- **Tones.** A Step Sequencer plays a pure-sine Quartz (four carriers on one ratio) and seeds Stormo. MIDIcer
  dices bleeps on another sine Quartz. Aether plays its shards on F and C, and a Drone hums on F through a
  Filter.
- **Mixer.** Three groups (Rhythm, Tones, Texture) and four returns: Space (Reverb), Echo (PingPong, dotted
  sixteenths), Shatter (Frakture, only in the Dropout) and Ring (a Resonator, a bell on F5 that the clicks
  strike). Then Tape and the Equalizer into the Master mixer.

Every scene sets the patterns as well as the mix: Nullpunkt's voices and glitches, Fjord's steps, the Code
sequencer's steps and chance, Aether's glitch, the filter.

## Making them again

`tools/showcase.rs` and `tools/pulse_code.rs` make the demos. `tools/showcase.rs` writes the score, renders the stems and builds the board, the scenes and the song. It is
included in the app's tests, and its steps are ignored tests:

```bash
cargo test --release --bin audioboard make_showcase_stems -- --ignored --nocapture
cargo test --release --bin audioboard make_showcase -- --ignored --nocapture --exact tests::showcase::make_showcase
```

`STEM=bass` (or drums, pulse, pads, strings, keys, lead, air) renders a single stem. `make_showcase`
measures every live chain alone and trims it to a common level. It then plays the whole song offline, sets
the master so the loudest moment peaks at −1 dBFS, and saves the project. It leaves the render in the
temporary folder (`showcase-render.wav`). The checks:

```bash
cargo test --release --bin audioboard showcase_ -- --ignored --nocapture
```

Pulse Code is made, then checked, by:

```bash
cargo test --release --bin audioboard make_pulse_code -- --ignored --nocapture
cargo test --release --bin audioboard pulse_code_ -- --ignored --nocapture
```

`make_pulse_code` measures each chain alone, as `make_showcase` does, and leaves its render in
`target/showcase-previews/pulse-code.wav`. Its checks cover the pure sine and the key, section by section.

The Showcase checks cover:

- the MP3s land on the beat (the encoder's delay is taken off);
- the bass and the lead play the score's notes;
- each stem's level by section;
- the whole mix, chord by chord, against the harmony.
