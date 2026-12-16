/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use crate::storage::Paths;
use anyhow::{anyhow, bail, Result};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};

#[cfg(myactivity_bundled)]
static BRIDGE: &[u8] = include_bytes!(env!("MYACTIVITY_BRIDGE_FILE"));
#[cfg(not(myactivity_bundled))]
static BRIDGE: &[u8] = &[];
#[cfg(myactivity_bundled)]
static SDK: &[u8] = include_bytes!(env!("MYACTIVITY_SDK_FILE"));
#[cfg(not(myactivity_bundled))]
static SDK: &[u8] = &[];
const SDK_VERSION: &str = "1.11.25595";
const SDK_HASH: &str = "9bce2e3cbe2cf31672eb1c0f94fcc18cd05522e82b8c34ae65a6b538e0561720";
const INVALID: &str = "A MyActivity runtime file is damaged. Close MyActivity, move its Rust runtime folder aside and retry.";
static TEMP_SERIAL: AtomicU64 = AtomicU64::new(0);

pub struct NativePaths {
    pub sdk: PathBuf,
    pub bridge: PathBuf,
}

fn ordinary(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(_) => bail!("Windows could not create the MyActivity Rust runtime folder."),
    }
    let m = path.symlink_metadata().map_err(|_| anyhow!(INVALID))?;
    if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !m.is_dir() {
        bail!("The MyActivity Rust runtime folder is not an ordinary directory.");
    }
    Ok(())
}
fn matches(path: &Path, bytes: &[u8], digest: &[u8]) -> Result<bool> {
    let meta = match path.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => bail!(INVALID),
    };
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || meta.len() != bytes.len() as u64
    {
        bail!(INVALID);
    }
    let mut f: File = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| anyhow!(INVALID))?;
    let m = f.metadata().map_err(|_| anyhow!(INVALID))?;
    if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || !m.is_file()
        || m.len() != bytes.len() as u64
    {
        bail!(INVALID)
    }
    let mut h = Sha256::new();
    let mut buffer = [0; 16_384];
    let mut total = 0;
    loop {
        let n = f.read(&mut buffer).map_err(|_| anyhow!(INVALID))?;
        if n == 0 {
            break;
        }
        total += n;
        if total > bytes.len() {
            bail!(INVALID)
        }
        h.update(&buffer[..n]);
    }
    if total != bytes.len() || &h.finalize()[..] != digest {
        bail!(INVALID)
    }
    Ok(true)
}
fn install(dir: &Path, name: &str, data: &[u8], digest: &[u8]) -> Result<PathBuf> {
    let dest = dir.join(name);
    if matches(&dest, data, digest)? {
        return Ok(dest);
    }
    let mut acquired = None;
    for _ in 0..16 {
        let serial = TEMP_SERIAL.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".myactivity-{}-{serial}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(f) => {
                acquired = Some((tmp, f));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => bail!("Windows could not extract the included MyActivity runtime."),
        }
    }
    let (tmp, mut f) =
        acquired.ok_or_else(|| anyhow!("Windows could not create a temporary runtime file."))?;
    let written = f.write_all(data).and_then(|_| f.sync_all());
    drop(f);
    let result = if written.is_ok() {
        fs::hard_link(&tmp, &dest)
    } else {
        written
    };
    let _ = fs::remove_file(&tmp);
    if result.is_err() && !matches(&dest, data, digest)? {
        bail!("Windows could not extract the included MyActivity runtime.")
    }
    if !matches(&dest, data, digest)? {
        bail!(INVALID)
    }
    Ok(dest)
}
pub fn materialize(paths: &Paths) -> Result<NativePaths> {
    if SDK.is_empty() || BRIDGE.is_empty() {
        bail!("This build has no bundled Discord SDK. Use the complete MyActivity.exe.");
    }
    let sdk_hash = Sha256::digest(SDK);
    if format!("{sdk_hash:x}") != SDK_HASH || SDK.len() != 10_020_792 || BRIDGE.len() > 1_048_576 {
        bail!("The bundled MyActivity runtime is not valid. Download MyActivity.exe again.");
    }
    let bridge_hash = Sha256::digest(BRIDGE);
    let base = paths
        .runtime
        .parent()
        .ok_or_else(|| anyhow!("Windows local app data is unavailable."))?;
    let inbox = paths.runtime.join(format!(
        "sdk-{SDK_VERSION}-{}",
        &format!("{bridge_hash:x}")[..20]
    ));
    for d in [base, paths.runtime.as_path(), inbox.as_path()] {
        ordinary(d)?
    }
    let sdk = install(&inbox, "discord_partner_sdk.dll", SDK, &sdk_hash)?;
    let bridge = install(&inbox, "MyActivityBridge.dll", BRIDGE, &bridge_hash)?;
    Ok(NativePaths { sdk, bridge })
}
