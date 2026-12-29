use std::{env, path::PathBuf};
fn main() {
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    println!("cargo:rerun-if-changed=src/codec.c");
    let mut build = cc::Build::new();
    let windows = env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows";
    let local = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/ffmpeg-n8.1-latest-win64-lgpl-shared-8.1");
    let root = env::var_os("FFMPEG_DIR")
        .map(PathBuf::from)
        .or_else(|| (windows && local.is_dir()).then_some(local));
    if let Some(root) = root {
        let root = std::path::absolute(root).expect("invalid FFmpeg SDK path");
        assert!(
            root.join("include/libavcodec/avcodec.h").is_file(),
            "FFMPEG_DIR must point to the FFmpeg SDK"
        );
        build.include(root.join("include"));
        println!(
            "cargo:rustc-link-search=native={}",
            root.join("lib").display()
        );
        if windows {
            let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
            for dll in ["avcodec-62.dll", "avutil-60.dll", "swresample-6.dll"] {
                let file = root.join("bin").join(dll);
                println!("cargo:rerun-if-changed={}", file.display());
                // A parent integration test may have the same DLL mapped while Flutter rebuilds.
                let target = out.join(dll);
                if let Err(error) = std::fs::copy(&file, &target) {
                    let source = std::fs::read(&file).expect("missing FFmpeg 8 runtime DLL");
                    if !std::fs::read(&target).is_ok_and(|bytes| bytes == source) {
                        panic!("cannot install {dll}: {error}");
                    }
                }
            }
        }
    } else if windows {
        panic!("Set FFMPEG_DIR to a shared FFmpeg 8 SDK (include/lib/bin)");
    }
    if windows {
        println!("cargo:rerun-if-changed=src/desktop.cpp");
        println!("cargo:rerun-if-changed=src/audio.cpp");
        let mut cpp = build.clone();
        cpp.cpp(true).file("src/desktop.cpp").file("src/audio.cpp");
        if cpp.get_compiler().is_like_msvc() {
            cpp.flag("/std:c++17").flag("/EHsc");
        }
        cpp.compile("yukiDesktop");
        for lib in ["d3d11", "dxgi", "user32", "ole32", "mmdevapi"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
    if build.get_compiler().is_like_msvc() {
        build.flag("/std:c11");
    }
    build.file("src/codec.c").compile("yukiCodec");
    println!("cargo:rustc-link-lib=dylib=avcodec");
    println!("cargo:rustc-link-lib=dylib=avutil");
}
