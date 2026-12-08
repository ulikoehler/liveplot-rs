// build.rs — drives the vendored VolcanoPlot C++ build when the
// `volcano` feature is enabled, and links the static FFI library.
//
// The submodule is kept at stock upstream: the FFI shim lives in
// vendor/volcano-ffi and is compiled here via `cc`; the patched
// glyb.cmake in vendor/volcano-patches is copied over the submodule's
// copy before configure (adds vendored zlib/libpng/freetype/harfbuzz
// fallbacks when system libs are absent).
//
// Linux: prefers system Vulkan/shaderc, with the SDK files vendored at
// vendor/vulkan-sdk as a local-development fallback (not published).
// Windows: expects the LunarG Vulkan SDK installed with VULKAN_SDK
// set in the environment (headers + vulkan-1.lib + shaderc_combined.lib).
// See docs/volcano-integration.md.

use std::path::{Path, PathBuf};
use std::process::Command;

fn first_existing(dir: &Path, names: &[&str]) -> Option<String> {
    names
        .iter()
        .find(|n| dir.join(format!("{n}.lib")).exists() || dir.join(format!("lib{n}.a")).exists())
        .map(|s| s.to_string())
}

fn vendored_vulkan_sdk_root(manifest: &Path) -> Option<PathBuf> {
    std::fs::read_dir(manifest.join("vendor/vulkan-sdk"))
        .ok()?
        .next()?
        .ok()
        .map(|e| e.path().join("x86_64"))
}

fn find_dir_with_file(candidates: Vec<PathBuf>, relative: &str) -> Option<PathBuf> {
    candidates
        .into_iter()
        .find(|dir| dir.join(relative).exists())
}

fn find_file_in_dirs(dirs: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    dirs.iter()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|path| path.exists())
}

fn shaderc_link_spec(path: &Path) -> Option<(&'static str, String)> {
    let file = path.file_name()?.to_str()?;
    if file == "shaderc_combined.lib" {
        return Some(("static", "shaderc_combined".to_string()));
    }
    if file == "shaderc_shared.lib" {
        return Some(("dylib", "shaderc_shared".to_string()));
    }
    if file == "shaderc.lib" {
        return Some(("dylib", "shaderc".to_string()));
    }
    let stripped = file.strip_prefix("lib")?;
    if let Some(name) = stripped.strip_suffix(".a") {
        return Some(("static", name.to_string()));
    }
    if let Some(name) = stripped.strip_suffix(".so") {
        return Some(("dylib", name.to_string()));
    }
    None
}

fn linux_shaderc(manifest: &Path) -> (PathBuf, PathBuf) {
    let vendored = vendored_vulkan_sdk_root(manifest);
    let mut include_candidates = Vec::new();
    if let Some(dir) = std::env::var_os("SHADERC_INCLUDE_DIR") {
        include_candidates.push(PathBuf::from(dir));
    }
    if let Some(sdk) = std::env::var_os("VULKAN_SDK").map(PathBuf::from) {
        include_candidates.push(sdk.join("Include"));
        include_candidates.push(sdk.join("include"));
        include_candidates.push(sdk.join("x86_64/include"));
    }
    include_candidates.extend([
        PathBuf::from("/usr/local/include"),
        PathBuf::from("/usr/include"),
    ]);
    if let Some(root) = &vendored {
        include_candidates.push(root.join("include"));
    }
    let include = find_dir_with_file(include_candidates, "shaderc/shaderc.hpp");

    let mut library = std::env::var_os("SHADERC_LIBRARY")
        .map(PathBuf::from)
        .filter(|path| path.exists());
    if library.is_none() {
        let mut lib_dirs = Vec::new();
        if let Some(dir) = std::env::var_os("SHADERC_LIB_DIR") {
            lib_dirs.push(PathBuf::from(dir));
        }
        if let Some(sdk) = std::env::var_os("VULKAN_SDK").map(PathBuf::from) {
            lib_dirs.push(sdk.join("Lib"));
            lib_dirs.push(sdk.join("lib"));
            lib_dirs.push(sdk.join("x86_64/lib"));
        }
        lib_dirs.extend([
            PathBuf::from("/usr/local/lib"),
            PathBuf::from("/usr/lib/x86_64-linux-gnu"),
            PathBuf::from("/usr/lib"),
            PathBuf::from("/lib/x86_64-linux-gnu"),
            PathBuf::from("/lib64"),
        ]);
        if let Some(root) = &vendored {
            lib_dirs.push(root.join("lib"));
        }
        library = find_file_in_dirs(
            &lib_dirs,
            &[
                "libshaderc_combined.a",
                "libshaderc.so",
                "libshaderc_shared.so",
            ],
        );
    }

    match (include, library) {
        (Some(include), Some(library)) => (include, library),
        _ => panic!(
            "the `volcano` feature requires shaderc development files. Install them with your system package manager (Debian/Ubuntu: libshaderc-dev glslang-dev spirv-tools; Fedora: shaderc-devel glslang-devel spirv-tools; Arch: shaderc glslang spirv-tools), install a Vulkan SDK, or set SHADERC_INCLUDE_DIR and SHADERC_LIBRARY"
        ),
    }
}

fn linux_vulkan(manifest: &Path, shaderc_include: &Path) -> (PathBuf, PathBuf) {
    let vendored = vendored_vulkan_sdk_root(manifest);
    let mut include_candidates = Vec::new();
    if shaderc_include.join("vulkan/vulkan.hpp").exists() {
        include_candidates.push(shaderc_include.to_path_buf());
    }
    if let Some(sdk) = std::env::var_os("VULKAN_SDK").map(PathBuf::from) {
        include_candidates.push(sdk.join("Include"));
        include_candidates.push(sdk.join("include"));
        include_candidates.push(sdk.join("x86_64/include"));
    }
    include_candidates.extend([
        PathBuf::from("/usr/local/include"),
        PathBuf::from("/usr/include"),
    ]);
    if let Some(root) = &vendored {
        include_candidates.push(root.join("include"));
    }
    include_candidates.push(manifest.join("vendor/Vulkan-Headers/include"));
    let include = find_dir_with_file(include_candidates, "vulkan/vulkan.hpp");

    let mut lib_dirs = Vec::new();
    if let Some(sdk) = std::env::var_os("VULKAN_SDK").map(PathBuf::from) {
        lib_dirs.push(sdk.join("Lib"));
        lib_dirs.push(sdk.join("lib"));
        lib_dirs.push(sdk.join("x86_64/lib"));
    }
    lib_dirs.extend([
        PathBuf::from("/usr/local/lib"),
        PathBuf::from("/usr/lib/x86_64-linux-gnu"),
        PathBuf::from("/usr/lib"),
        PathBuf::from("/lib/x86_64-linux-gnu"),
        PathBuf::from("/lib64"),
    ]);
    let library = find_file_in_dirs(&lib_dirs, &["libvulkan.so", "libvulkan.so.1"]);

    match (include, library) {
        (Some(include), Some(library)) => (include, library),
        _ => panic!(
            "the `volcano` feature requires Vulkan headers and the Vulkan loader. Install them with your system package manager (Debian/Ubuntu: libvulkan-dev; Fedora: vulkan-headers vulkan-loader-devel; Arch: vulkan-headers vulkan-icd-loader) or install a Vulkan SDK"
        ),
    }
}

fn main() {
    // gRPC examples: generate sine.v1.rs into OUT_DIR for
    // `tonic::include_proto!`. Without this the `grpc` feature builds
    // fine but every example that includes the proto fails.
    if std::env::var("CARGO_FEATURE_GRPC").is_ok() {
        tonic_prost_build::compile_protos("proto/sine.proto")
            .expect("failed to compile proto/sine.proto");
        println!("cargo:rerun-if-changed=proto/sine.proto");
    }
    if std::env::var("CARGO_FEATURE_VOLCANO").is_err() {
        return;
    }

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let volcano = manifest.join("vendor/VolcanoPlot");
    let build_dir = volcano.join("build");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");

    // Vulkan/shaderc locations differ per platform.
    let (vk_include, vk_library, shaderc_include, shaderc_lib) = if windows {
        // LunarG SDK on Windows exposes VULKAN_SDK.
        let sdk = std::env::var("VULKAN_SDK").map(PathBuf::from).expect(
            "volcano feature on Windows requires the LunarG Vulkan SDK \
                 (VULKAN_SDK env var). See docs/volcano-integration.md",
        );
        (
            sdk.join("Include"),
            sdk.join("Lib").join("vulkan-1.lib"),
            sdk.join("Include"),
            sdk.join("Lib").join("shaderc_combined.lib"),
        )
    } else {
        // Prefer system Vulkan/shaderc on Linux; the vendored SDK is only a
        // local-development fallback and is not published to crates.io.
        let (shaderc_include, shaderc_lib) = linux_shaderc(&manifest);
        let (vk_include, vk_library) = linux_vulkan(&manifest, &shaderc_include);
        (vk_include, vk_library, shaderc_include, shaderc_lib)
    };

    // The submodule's `liveplot-ffi` branch carries the glyb patch
    // (vendored zlib/libpng/freetype/harfbuzz) and the ffi component.

    // Always configure — cheap after first run, and required whenever
    // the submodule advances (a stale cache yields "no rule to make
    // volcano_ffi_static").
    {
        let mut args = vec![
            "-B".to_string(),
            build_dir.to_str().unwrap().to_string(),
            "-S".to_string(),
            volcano.to_str().unwrap().to_string(),
            format!("-DVulkan_INCLUDE_DIR={}", vk_include.display()),
            format!("-DVulkan_LIBRARY={}", vk_library.display()),
            format!("-DSHADERC_INCLUDE_DIR={}", shaderc_include.display()),
            format!("-DSHADERC_LIBRARY={}", shaderc_lib.display()),
            "-DVOLCANO_BUILD_SCREEN_BACKEND=OFF".to_string(),
            "-DVOLCANO_BUILD_TESTS=OFF".to_string(),
            "-DVOLCANO_BUILD_EXAMPLES=OFF".to_string(),
            "-DVOLCANO_BUILD_CLI=OFF".to_string(),
            "-DVOLCANO_BUILD_PYTHON=OFF".to_string(),
            // CMake 4.x dropped compat with cmake_minimum_required<3.5
            // — the vendored glyb third_party fallbacks (zlib et al.)
            // still declare <3.5 and break the configure on newer
            // toolchains whenever a system lib is missing.
            "-DCMAKE_POLICY_VERSION_MINIMUM=3.5".to_string(),
        ];
        if !windows {
            args.push("-DCMAKE_BUILD_TYPE=Release".to_string());
        }
        let status = Command::new("cmake")
            .args(&args)
            .status()
            .expect("cmake configure failed to start");
        assert!(status.success(), "cmake configure failed");
    }

    // Build the static stack (incremental). MSVC is multi-config →
    // artifacts land in build/Release/.
    let mut build = vec![
        "--build".to_string(),
        build_dir.to_str().unwrap().to_string(),
        "-j4".to_string(),
        "--target".to_string(),
        "volcano_ffi_static".to_string(),
    ];
    if windows {
        build.push("--config".to_string());
        build.push("Release".to_string());
    }
    let status = Command::new("cmake")
        .args(&build)
        .status()
        .expect("cmake build failed to start");
    assert!(status.success(), "cmake build failed");

    // Re-run when the vendored C++ sources change — otherwise cargo
    // reuses the previously linked binary even though cmake rebuilt
    // the static lib underneath it.
    println!("cargo:rerun-if-changed={}", volcano.join("src").display());
    println!(
        "cargo:rerun-if-changed={}",
        volcano.join("include").display()
    );

    // Link search paths — MSVC puts libs under <dir>/Release.
    let mut search = vec![
        build_dir.clone(),
        build_dir.join("third_party/freetype2"),
        build_dir.join("third_party/harfbuzz"),
        build_dir.join("third_party/libpng"),
        build_dir.join("third_party/zlib"),
    ];
    if windows {
        search.extend(
            search
                .clone()
                .iter()
                .map(|p| p.join("Release"))
                .collect::<Vec<_>>(),
        );
        if let Some(sdk) = shaderc_lib.parent() {
            println!("cargo:rustc-link-search=native={}", sdk.display());
        }
    }
    for d in &search {
        println!("cargo:rustc-link-search=native={}", d.display());
    }
    if !windows {
        if let Some(lib) = shaderc_lib.parent() {
            println!("cargo:rustc-link-search=native={}", lib.display());
        }
    }

    // Link: left-to-right resolution order. glyb prefers system
    // freetype/harfbuzz/png/zlib — vendored artifacts only exist when
    // the system lib was absent, so pick static-when-built else dylib.
    let (shaderc_kind, shaderc_name) =
        shaderc_link_spec(&shaderc_lib).expect("unsupported shaderc library filename");
    let mut libs = vec![
        "volcano_ffi_static".to_string(),
        "volcano_render_static".to_string(),
        "volcano_backend_static".to_string(),
        "volcano_encode_static".to_string(),
        "volcano_plot_static".to_string(),
        "volcano_text_static".to_string(),
        "glyb_static".to_string(),
        "volcano_core_static".to_string(),
    ];
    let mut dylibs = Vec::new();
    let pick =
        |names: &[&str]| -> Option<String> { search.iter().find_map(|d| first_existing(d, names)) };
    for (names, sys) in [
        (&["harfbuzz"][..], "harfbuzz"),
        (&["freetype"][..], "freetype"),
        (
            &["png_static", "libpng16_static", "libpng", "png"][..],
            "png",
        ),
        (&["zlibstatic", "zlib", "z"][..], "z"),
    ] {
        match pick(names) {
            Some(l) => libs.push(l),
            None => dylibs.push(sys),
        }
    }
    libs.extend([
        "volcano_text_static".to_string(),
        "glyb_static".to_string(),
        "volcano_core_static".to_string(),
    ]);
    for lib in &libs {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    println!("cargo:rustc-link-lib={shaderc_kind}={shaderc_name}");
    for lib in &dylibs {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }

    if windows {
        println!("cargo:rustc-link-lib=dylib=vulkan-1");
    } else {
        // libvulkan.so.1 exists (runtime loader) but no dev symlink —
        // pass the full path as a link arg.
        println!("cargo:rustc-link-arg={}", vk_library.display());
        for lib in ["stdc++", "m", "dl", "pthread"] {
            println!("cargo:rustc-link-lib=dylib={lib}");
        }
        // bz2/brotli may exist only as runtime .so.1 on machines without
        // dev packages — fall back to full-path link args like vulkan.
        for lib in ["bz2", "brotlidec", "brotlicommon"] {
            let dev = format!("/usr/lib/x86_64-linux-gnu/lib{lib}.so");
            let rt = format!("/usr/lib/x86_64-linux-gnu/lib{lib}.so.1");
            if Path::new(&dev).exists() || !Path::new(&rt).exists() {
                println!("cargo:rustc-link-lib=dylib={lib}");
            } else {
                println!("cargo:rustc-link-arg={rt}");
            }
        }
        // webp/jpeg encoders are compiled into volcano_encode only when
        // the libs were found at configure time — link them iff present.
        for (lib, names) in [
            ("webp", &["libwebp.so", "libwebp.so.7"][..]),
            ("jpeg", &["libjpeg.so", "libjpeg.so.8", "libjpeg.so.62"][..]),
        ] {
            for dir in ["/usr/lib/x86_64-linux-gnu", "/usr/lib", "/usr/local/lib"] {
                if let Some(n) = names.iter().find(|n| Path::new(dir).join(n).exists()) {
                    if n.ends_with(".so") {
                        println!("cargo:rustc-link-lib=dylib={lib}");
                    } else {
                        println!("cargo:rustc-link-arg={dir}/{n}");
                    }
                    break;
                }
            }
        }
    }

    println!("cargo:rerun-if-changed=vendor/VolcanoPlot/src/ffi");
    println!("cargo:rerun-if-changed=vendor/VolcanoPlot/include/volcano/ffi");
    // Renderer/plot changes must relink the test binaries too — without
    // these, cargo keeps a stale .a and silently benchmarks old code.
    // Every compiled component dir must be listed: core (Device/
    // CommandBuffer), text (atlas renderer) and their headers were
    // missing and edits there silently kept the stale .a.
    println!("cargo:rerun-if-changed=vendor/VolcanoPlot/src/core");
    println!("cargo:rerun-if-changed=vendor/VolcanoPlot/src/render");
    println!("cargo:rerun-if-changed=vendor/VolcanoPlot/src/plot");
    println!("cargo:rerun-if-changed=vendor/VolcanoPlot/src/backend");
    println!("cargo:rerun-if-changed=vendor/VolcanoPlot/src/text");
    println!("cargo:rerun-if-changed=vendor/VolcanoPlot/include/volcano/core");
    println!("cargo:rerun-if-changed=vendor/VolcanoPlot/include/volcano/render");
    println!("cargo:rerun-if-changed=vendor/VolcanoPlot/include/volcano/plot");
    println!("cargo:rerun-if-changed=vendor/VolcanoPlot/include/volcano/backend");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_VOLCANO");
    println!("cargo:rerun-if-env-changed=VULKAN_SDK");
    println!("cargo:rerun-if-env-changed=SHADERC_INCLUDE_DIR");
    println!("cargo:rerun-if-env-changed=SHADERC_LIBRARY");
    println!("cargo:rerun-if-env-changed=SHADERC_LIB_DIR");
}
