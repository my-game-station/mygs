fn main() {
    println!("cargo:rerun-if-changed=src/h264_range.c");
    let gst = pkg_config::Config::new()
        .atleast_version("1.20")
        .probe("gstreamer-codecparsers-1.0")
        .expect("GStreamer codecparsers development headers >=1.20 are required");
    // gst_dmabuf_memory_get_fd for the zero-copy path (src/zero_copy.rs).
    pkg_config::Config::new()
        .atleast_version("1.20")
        .probe("gstreamer-allocators-1.0")
        .expect("GStreamer allocators development files >=1.20 are required");
    let mut build = cc::Build::new();
    build
        .file("src/h264_range.c")
        .warnings(true)
        .extra_warnings(true);
    for include in gst.include_paths {
        build.include(include);
    }
    build.compile("mygs_h264_range");
}
