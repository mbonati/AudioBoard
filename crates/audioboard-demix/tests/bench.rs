//! How the separation scales with threads: one 7.8 s segment on one
//! thread, then on N at once. Needs a model: DEMIX_MODEL=path/to/ggml-….bin
//! cargo test --release -p audioboard-demix --test bench -- --ignored --nocapture
use std::time::Instant;

#[test]
#[ignore]
fn segments_scale_with_threads() {
    let Ok(path) = std::env::var("DEMIX_MODEL") else {
        eprintln!("DEMIX_MODEL not set");
        return;
    };
    let model = audioboard_demix::Model::load(std::path::Path::new(&path)).unwrap();
    let n = (7.5 * 44_100.0) as usize;
    let mut seed = 1u32;
    let noise: Vec<f32> = (0..n)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 9) as f32 / (1u32 << 23) as f32 * 2.0 - 1.0) * 0.1
        })
        .collect();
    let keep = model.sources().to_vec();
    let threads: Vec<usize> = std::env::var("DEMIX_THREADS")
        .unwrap_or_else(|_| "1,3".into())
        .split(',')
        .filter_map(|s| s.parse().ok())
        .collect();
    for k in threads {
        let t0 = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..k {
                s.spawn(|| {
                    model
                        .separate_chunk(&noise, &noise, Some(0), &keep, &mut |_| true)
                        .unwrap();
                });
            }
        });
        println!("{k} thread(s): {:.1} s for {k} segment(s)", t0.elapsed().as_secs_f64());
    }
}
