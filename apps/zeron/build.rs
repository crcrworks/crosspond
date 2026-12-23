fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let plist = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../dist/macos/Info-unbundled.plist");
        println!("cargo:rerun-if-changed={}", plist.display());
        // `cargo run` has no .app Info.plist. NSBundle also reads privacy
        // declarations from this Mach-O section, so source builds can request
        // microphone access without requiring a separate packaging step.
        println!(
            "cargo:rustc-link-arg-bin=zeron=-Wl,-sectcreate,__TEXT,__info_plist,{}",
            plist.display()
        );
    }
    println!("cargo:rerun-if-changed=../../dist/windows/zeron.rc");
    println!("cargo:rerun-if-changed=../../dist/windows/zeron.ico");
    // The workspace version the VERSIONINFO below is stamped with.
    println!("cargo:rerun-if-changed=../../Cargo.toml");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // dist/windows/zeron.rc's VERSIONINFO, at this package's workspace
        // version: the header it includes, in OUT_DIR, which embed-resource
        // puts on the rc compiler's include path on every toolchain it drives.
        let header = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap())
            .join("crosspond-version.h");
        std::fs::write(&header, windows_version_header(env!("CARGO_PKG_VERSION")))
            .expect("writing the Windows VERSIONINFO header failed");
        embed_resource::compile_for(
            "../../dist/windows/zeron.rc",
            &["zeron"],
            embed_resource::NONE,
        )
        .manifest_required()
        .expect("Windows app icon resource compilation failed");
    }
}

/// `crosspond-version.h` for dist/windows/zeron.rc's VERSIONINFO: the version
/// as four numeric fields and as the string `--version` prints. The zgx app's
/// build script (apps/zgx/build.rs) carries the same helper for the same .rc.
fn windows_version_header(version: &str) -> String {
    let numeric = version.split(['-', '+']).next().unwrap_or_default();
    let mut parts: Vec<u16> = numeric
        .split('.')
        .map(|part| part.parse().unwrap_or_default())
        .collect();
    parts.resize(4, 0);
    parts.truncate(4);
    let escaped = version.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "#define CROSSPOND_FILE_VERSION {},{},{},{}\n\
         #define CROSSPOND_PRODUCT_VERSION {},{},{},{}\n\
         #define CROSSPOND_VERSION_STRING \"{}\"\n",
        parts[0], parts[1], parts[2], parts[3], parts[0], parts[1], parts[2], parts[3], escaped,
    )
}
