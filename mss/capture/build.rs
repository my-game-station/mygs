fn main() {
    println!("cargo:rerun-if-changed=src/pipewire_clock.c");
    println!("cargo:rerun-if-changed=src/feed_cuda.c");
    println!("cargo:rerun-if-changed=src/gpu_import.c");
    println!("cargo:rerun-if-env-changed=CUDA_PATH");
    let gst = pkg_config::Config::new()
        .atleast_version("1.20")
        .probe("gstreamer-base-1.0")
        .expect("GStreamer base development headers >= 1.20 are required");
    println!("cargo:rerun-if-changed=src/va_hdr10.c");
    let parsers = pkg_config::Config::new()
        .atleast_version("1.22")
        .probe("gstreamer-codecparsers-1.0")
        .expect("GStreamer HEVC parser/writer >= 1.22 required");
    cc::Build::new()
        .file("src/va_hdr10.c")
        .includes(&parsers.include_paths)
        .compile("mygs_va_hdr10");
    println!("cargo:rerun-if-changed=src/va_p010.c");
    let mut va_bridge = cc::Build::new();
    va_bridge.file("src/va_p010.c").includes(&gst.include_paths);
    if let Ok(va) = pkg_config::Config::new()
        .cargo_metadata(false)
        .atleast_version("1.24")
        .probe("gstreamer-va-1.0")
    {
        va_bridge
            .includes(&va.include_paths)
            .define("MYGS_HAVE_GST_VA", None);
    } else {
        // Without it AMD and Intel lose Streamscope GPU import, so say so.
        println!(
            "cargo:warning=gstreamer-va-1.0 >= 1.24 not found; VA-API dma-buf import (AMD and Intel Streamscope GPU, HDR) disabled"
        );
    }
    va_bridge.compile("mygs_va_p010");
    let mut build = cc::Build::new();
    build
        .file("src/pipewire_clock.c")
        .warnings(true)
        .extra_warnings(true);
    for include in &gst.include_paths {
        build.include(include);
    }
    build.compile("mygs_producer_clock_source");

    // Streamscope CUDA staging on NVIDIA: CUDA headers are only needed at build time (libcuda
    // is loaded at runtime); GstCuda supplies the encoder-shared CUDA context/memory.
    pkg_config::Config::new()
        .atleast_version("1.24")
        .probe("gstreamer-cuda-1.0")
        .expect("GStreamer CUDA library (gstreamer-cuda-1.0 >= 1.24) is required");
    let mut cuda = cc::Build::new();
    cuda.file("src/feed_cuda.c").warnings(true);
    let root = std::env::var("CUDA_PATH").unwrap_or_else(|_| "/opt/cuda".into());
    let include = std::path::Path::new(&root).join("include");
    if include.join("cuda.h").is_file() {
        cuda.include(include).define("MYGS_HAVE_CUDA_H", None);
    } else {
        println!(
            "cargo:warning=cuda.h not found under {root}/include; Streamscope CUDA staging disabled"
        );
    }
    cuda.compile("mygs_feed_cuda");

    // Gamescope GPU capture: Vulkan imports the compositor's dma-buf on the encoder
    // GPU (libvulkan is loaded at runtime; headers are vendored in mss-vulkan-layer).
    pkg_config::Config::new()
        .probe("gstreamer-allocators-1.0")
        .expect("GStreamer allocators library (dma-buf memory) is required");
    cc::Build::new()
        .file("src/gpu_import.c")
        .include("../vulkan-layer/vendor")
        .warnings(true)
        .compile("mygs_gpu_import");
}
