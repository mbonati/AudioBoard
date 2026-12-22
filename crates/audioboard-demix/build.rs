// Compiles the vendored demucs.cpp (C++17 over Eigen, both header-only
// apart from demucs.cpp's sources) with the C shim, always optimised: in a
// debug build an unoptimised Eigen would take hours per song.
fn main() {
    let src = "vendor/demucs.cpp/src";
    println!("cargo:rerun-if-changed={src}");
    println!("cargo:rerun-if-changed=cpp");

    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .opt_level(3)
        .debug(false)
        .warnings(false)
        .include("cpp")
        .include(src)
        .include("vendor/eigen")
        .define("NDEBUG", None)
        .define("EIGEN_NO_DEBUG", None)
        .file("cpp/shim.cpp");
    for f in [
        "conv.hpp",
        "crosstransformer.cpp",
        "dsp.cpp",
        "encdec.cpp",
        "layers.cpp",
        "lstm.cpp",
        "model_apply.cpp",
        "model_inference.cpp",
        "model_load.cpp",
    ] {
        if f.ends_with(".cpp") {
            build.file(format!("{src}/{f}"));
        }
    }

    if msvc {
        build.flag("/EHsc").flag("/bigobj").flag("/utf-8");
        if target_arch == "x86_64" {
            build.flag("/arch:AVX2");
        }
    } else {
        // As upstream's release flags, without -march=native: the build
        // runs on other machines. (Not -ffast-math: Demucs needs its NaN
        // and infinity checks to behave.)
        build
            .flag_if_supported("-fno-math-errno")
            .flag_if_supported("-freciprocal-math")
            .flag_if_supported("-fno-signed-zeros")
            .flag_if_supported("-fno-trapping-math");
        if target_arch == "x86_64" {
            // Haswell (2013) and later; the app checks the CPU before it
            // runs this code (see `cpu_supported`).
            build.flag("-mavx2").flag("-mfma").flag("-mf16c");
        }
    }
    // AB_DEMIX_ACCELERATE=1 (macOS): the matrix products go to
    // Accelerate's BLAS instead of Eigen's. Measured the same on an Intel
    // i7-9750H; untried on Apple silicon (where it would use the AMX
    // units), hence off by default.
    println!("cargo:rerun-if-env-changed=AB_DEMIX_ACCELERATE");
    let macos = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    if macos && std::env::var_os("AB_DEMIX_ACCELERATE").is_some() {
        build.define("EIGEN_USE_BLAS", None);
        println!("cargo:rustc-link-lib=framework=Accelerate");
    }
    build.compile("audioboard_demix");
}
