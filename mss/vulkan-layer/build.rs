//! Builds the Vulkan layer shared object and its manifest into
//! `<target>/<profile>/vulkan-layer/`, next to the host binaries.
use std::{path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=layer");
    println!("cargo:rerun-if-changed=vendor");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    // <target>/<profile>/build/...; cargo 1.100 added a directory level under build/.
    let profile = out
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
        .and_then(|build| build.parent())
        .expect("profile directory")
        .to_path_buf();
    let dir = profile.join("vulkan-layer");
    std::fs::create_dir_all(&dir).expect("create vulkan-layer directory");
    let compiler = cc::Build::new().get_compiler();
    // One shared library; its soname is its file name.
    let library = |flags: &[&str], source: &str, libs: &[&str], out: PathBuf| {
        let soname = out.file_name().expect("library name").to_string_lossy();
        Command::new(compiler.path())
            .args([
                "-shared",
                "-fPIC",
                "-O2",
                "-Wall",
                "-fvisibility=hidden",
                "-Ivendor",
            ])
            .args(flags)
            .arg(format!("-Wl,-soname,{soname}"))
            .arg("-o")
            .arg(&out)
            .arg(source)
            .args(libs)
            .status()
            .expect("run C compiler")
            .success()
    };
    let layer = |flags: &[&str], out: PathBuf| {
        library(flags, "layer/mygs_capture_layer.c", &["-lpthread"], out)
    };
    assert!(
        layer(&["-Wextra"], dir.join(LAYER_LIBRARY)),
        "building the MyGS Vulkan layer failed"
    );
    std::fs::copy(
        "layer/VkLayer_MYGS_capture.json",
        dir.join("VkLayer_MYGS_capture.json"),
    )
    .expect("copy layer manifest");
    // The OpenGL twin, preloaded into the game: 64-bit beside the layer, 32-bit in i386/.
    let gl = |flags: &[&str], out: PathBuf| {
        library(
            flags,
            "layer/mygs_gl_capture.c",
            &["-lpthread", "-ldl"],
            out,
        )
    };
    assert!(
        gl(&[], dir.join(GL_LIBRARY)),
        "building the MyGS OpenGL size reporter failed"
    );
    let i386 = dir.join("i386");
    std::fs::create_dir_all(&i386).expect("create i386 directory");
    // shortcut: a build machine without 32-bit glibc development files skips the 32-bit
    // library with a warning (32-bit OpenGL games then run without size reports); release builds have it.
    // The 32-bit layer for 32-bit Vulkan games (DXVK D3D9 in Rayman Origins), under its own
    // name so a 64-bit loader that finds both skips the one it cannot load.
    let layer32 = layer(&["-m32", "-Wextra"], i386.join(LAYER_LIBRARY));
    if layer32 {
        let manifest = std::fs::read_to_string("layer/VkLayer_MYGS_capture.json")
            .expect("read layer manifest")
            .replace("\"VK_LAYER_MYGS_capture\"", "\"VK_LAYER_MYGS_capture_32\"");
        std::fs::write(i386.join("VkLayer_MYGS_capture_32.json"), manifest)
            .expect("write 32-bit layer manifest");
    } else {
        let _ = std::fs::remove_file(i386.join(LAYER_LIBRARY));
        println!(
            "cargo:warning=32-bit Vulkan size layer not built: install 32-bit glibc development files (gcc -m32)"
        );
    }
    if !gl(&["-m32"], i386.join(GL_LIBRARY)) {
        let _ = std::fs::remove_file(i386.join(GL_LIBRARY));
        println!(
            "cargo:warning=32-bit OpenGL size reporter not built: install 32-bit glibc development files (gcc -m32)"
        );
    }
}

const LAYER_LIBRARY: &str = "libVkLayer_MYGS_capture.so";
const GL_LIBRARY: &str = "libmygs_gl_capture.so";
