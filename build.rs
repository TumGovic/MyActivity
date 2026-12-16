/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn windows_x64_image(path: &Path) {
    let b = fs::read(path).expect("native package image could not be read");
    let offset = b
        .get(60..64)
        .and_then(|v| v.try_into().ok())
        .map(u32::from_le_bytes)
        .expect("native package does not contain a PE header") as usize;
    let valid = b.starts_with(b"MZ") && b.get(offset..offset + 6) == Some(&b"PE\0\0\x64\x86"[..]);
    assert!(valid, "native package must contain Windows x64 binaries");
}
fn main() {
    println!("cargo:rustc-check-cfg=cfg(myactivity_bundled)");
    println!("cargo:rerun-if-env-changed=MYACTIVITY_PACKAGE_DIR");
    let Some(package) = env::var_os("MYACTIVITY_PACKAGE_DIR") else {
        return; // Develop and run no-account tests without proprietary assets.
    };
    let p = PathBuf::from(package)
        .canonicalize()
        .expect("native package folder does not exist");
    let dir = p
        .to_str()
        .expect("native package path is not representable in UTF-8");
    // Preserve canonical input for file validation. On Windows include_bytes! accepts it.
    for (name, value) in [
        ("MYACTIVITY_BRIDGE_FILE", "MyActivityBridge.dll"),
        ("MYACTIVITY_SDK_FILE", "discord_partner_sdk.dll"),
    ] {
        let path = Path::new(dir).join(value);
        windows_x64_image(&path);
        println!("cargo:rerun-if-changed={}", path.display());
        println!("cargo:rustc-env={name}={}", path.display());
    }
    println!("cargo:rustc-cfg=myactivity_bundled");
}
