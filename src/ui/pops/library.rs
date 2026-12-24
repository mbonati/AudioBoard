//! Pops 66's library: patterns and sound sets saved by name in the app's
//! preset folder (`presets/Pops 66 patterns.json`, `presets/Pops 66
//! sets.json`), so they are there in every project, next to the built-in
//! ones (the twenty rhythms, and the sets below).
//!
//! A pattern is one user pattern: its length, its feel and its steps. A set
//! is the sound of the fifteen instruments: every knob of each (TUNE,
//! ATTACK, DECAY, the extras, WAVE, BEND, DRIVE, LEVEL, PAN), by name.
//! Neither touches the rest of the node (tempo, volume, mutes, the other
//! patterns).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::audio::modules::ModuleParams;
use crate::audio::modules::pops::rhythms::{MAX_LEN, Rhythm};
use crate::audio::modules::pops::voices::{self, COUNT};
use crate::audio::modules::pops::{self as pp, ip, knob};
use crate::presets::{self, ModulePreset};

pub const PATTERNS_FILE: &str = "Pops 66 patterns.json";
pub const SETS_FILE: &str = "Pops 66 sets.json";

/// A saved pattern's values: length, feel (1: triplets), then per
/// instrument its low and high 16 steps.
const PATTERN_LEN: usize = 2 + COUNT * 2;

/// The built-in sound sets.
pub const FACTORY_SETS: [&str; 5] = ["1966", "Tight", "Deep", "Metal", "Crunch"];

/// Where the library keeps its patterns or its sets (`file`).
pub fn path(file: &str) -> Option<PathBuf> {
    presets::dir().map(|d| d.join(file))
}

/// The saved patterns or sets in `path` (none if missing or unreadable);
/// entries without a name are left out.
pub fn load(path: &Path) -> Vec<ModulePreset> {
    presets::load_file(path)
        .into_iter()
        .filter(|p| !p.name.trim().is_empty())
        .collect()
}

pub fn save(path: &Path, list: &[ModulePreset]) -> Result<(), String> {
    presets::save_file(path, list)
}

/// `r` as a saved pattern.
pub fn pattern_preset(r: &Rhythm, name: &str) -> ModulePreset {
    let mut data = Vec::with_capacity(PATTERN_LEN);
    data.push(r.len as f32);
    data.push(if r.per_beat == 3 { 1.0 } else { 0.0 });
    for bits in r.rows {
        data.push((bits & 0xFFFF) as f32);
        data.push((bits >> 16) as f32);
    }
    ModulePreset {
        name: name.trim().to_owned(),
        params: BTreeMap::new(),
        data,
        mode: None,
        toggle: None,
    }
}

/// A saved pattern (none if the entry holds something else).
pub fn pattern_of(preset: &ModulePreset) -> Option<Rhythm> {
    let d = &preset.data;
    if d.len() != PATTERN_LEN || d.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let half = |v: f32| v.max(0.0) as u32 & 0xFFFF;
    Some(Rhythm {
        name: "USER",
        per_beat: if d[1] > 0.5 { 3 } else { 4 },
        len: (d[0].round().max(1.0) as usize).min(MAX_LEN),
        rows: std::array::from_fn(|i| half(d[2 + i * 2]) | half(d[3 + i * 2]) << 16),
    })
}

/// Saves user pattern `k` under `name`.
pub fn capture_pattern(p: &ModuleParams, k: usize, name: &str) -> ModulePreset {
    pattern_preset(&pp::user(p, k), name)
}

/// Puts a saved pattern into user pattern `k`; false if it isn't one.
pub fn load_pattern(p: &ModuleParams, k: usize, preset: &ModulePreset) -> bool {
    pattern_of(preset).is_some_and(|r| {
        pp::set_user(p, k, &r);
        true
    })
}

/// Every instrument knob, by index into the node's knobs.
fn sound_knobs() -> impl Iterator<Item = usize> {
    (0..COUNT).flat_map(|i| (0..knob::COUNT).map(move |k| ip(i, k)))
}

/// The fifteen instruments' sound as a set.
pub fn capture_set(p: &ModuleParams, name: &str) -> ModulePreset {
    ModulePreset {
        name: name.trim().to_owned(),
        params: sound_knobs()
            .map(|i| (pp::spec(i).name.to_owned(), p.get(i)))
            .collect(),
        data: Vec::new(),
        mode: None,
        toggle: None,
    }
}

/// Sets the instruments to a set; knobs it doesn't name keep their value.
/// False if it names none of them.
pub fn apply_set(p: &ModuleParams, set: &ModulePreset) -> bool {
    let mut any = false;
    for i in sound_knobs() {
        let spec = pp::spec(i);
        if let Some(&v) = set.params.get(spec.name).filter(|v| v.is_finite()) {
            p.set(i, v.clamp(spec.min, spec.max));
            any = true;
        }
    }
    any
}

/// Built-in set `k` (see [`FACTORY_SETS`]).
pub fn factory_set(k: usize) -> ModulePreset {
    let k = k.min(FACTORY_SETS.len() - 1);
    let params = sound_knobs()
        .map(|i| {
            let spec = pp::spec(i);
            let v = factory_value(k, i / knob::COUNT, i % knob::COUNT, spec.default);
            (spec.name.to_owned(), v.clamp(spec.min, spec.max))
        })
        .collect();
    ModulePreset {
        name: FACTORY_SETS[k].to_owned(),
        params,
        data: Vec::new(),
        mode: None,
        toggle: None,
    }
}

/// Knob `k` of instrument `inst` in built-in set `set` (`d`: its default).
fn factory_value(set: usize, inst: usize, k: usize, d: f32) -> f32 {
    let second = matches!(inst, voices::CONGA | voices::COWBELL);
    match (set, k) {
        // Tight: every hit shorter and sharper.
        (1, knob::ATTACK) => d * 0.5,
        (1, knob::DECAY) => d * 0.5,
        (1, k) if second && k == knob::X1 + 2 => d * 0.5,
        // Deep: lower and longer, the base drum swept down from above.
        (2, knob::TUNE) => d * 0.75,
        (2, k) if second && k == knob::X1 + 1 => d * 0.75,
        (2, knob::DECAY) => d * 1.6,
        (2, knob::BEND) if inst == voices::BASE => 0.25,
        // Metal: the noise turned into metal, the drums into triangles.
        (3, knob::WAVE) if !voices::tonal(inst) => 1.0,
        (3, knob::WAVE) if inst != voices::COWBELL => 0.5,
        // Crunch: saturated, the drums squarer.
        (4, knob::DRIVE) => 0.55,
        (4, knob::WAVE) if voices::tonal(inst) => d.max(0.7),
        _ => d,
    }
}
