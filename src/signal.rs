/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use serde_json::Value;
use std::io::Read;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};

pub const MARKER: &str = "MyActivityGameSignal.json";
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Signal {
    pub live: bool,
    pub playing: Option<bool>,
}

fn safe_ms(v: &Value) -> Option<u64> {
    v.as_u64().filter(|x| *x < (1_u64 << 53))
}
fn parse(bytes: &[u8], since: u64, now: u64) -> Option<Signal> {
    if bytes.is_empty() || bytes.len() > 512 {
        return None;
    }
    let value: Value = serde_json::from_slice(bytes).ok()?;
    if value.as_object()?.len() != 1 {
        return None;
    }
    let d = value.get("game-signal")?;
    if d.get("version")?.as_u64() != Some(1) {
        return None;
    }
    let (a, b) = d.get("epoch")?.as_str()?.split_once('-')?;
    let token = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    };
    if !token(a) || !token(b) || b.len() > 14 {
        return None;
    }
    let heartbeat = safe_ms(d.get("heartbeatAt")?)?;
    if heartbeat < since || heartbeat > now || now - heartbeat > 20_000 {
        return None;
    }
    let observed = d.get("observedAt").and_then(safe_ms);
    let started = u64::from_str_radix(a, 36).ok();
    let playing = started
        .zip(observed)
        .filter(|(s, o)| *s > 0 && *s <= *o && *o <= heartbeat)
        .and_then(|_| d.get("playing")?.as_bool());
    Some(Signal {
        live: true,
        playing,
    })
}
fn read_checked(path: &Path, since: u64, now: u64) -> Option<Signal> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || meta.len() == 0
        || meta.len() > 512
    {
        return None;
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return None;
    }
    let mut buffer = [0; 513];
    let len = file.read(&mut buffer).ok()?;
    parse(&buffer[..len], since, now)
}
pub fn read(path: &Path, since: u64, now: u64) -> Signal {
    read_checked(path, since, now).unwrap_or_default()
}
#[cfg(test)]
mod tests {
    use super::*;
    const RAW: &[u8] = br#"{"game-signal":{"version":1,"epoch":"rs-a","heartbeatAt":21000,"observedAt":18000,"playing":true}}"#;
    #[test]
    fn freshness_exact_bounds() {
        assert_eq!(
            parse(RAW, 20_000, 41_000),
            Some(Signal {
                live: true,
                playing: Some(true)
            })
        );
        assert!(parse(RAW, 20_000, 41_001).is_none());
        assert!(parse(RAW, 21_001, 21_002).is_none());
        assert!(parse(RAW, 0, 20_999).is_none());
    }
    #[test]
    fn unknown_and_bad_payloads() {
        let unknown = br#"{"game-signal":{"version":1,"epoch":"rs-a","heartbeatAt":21000,"observedAt":21001,"playing":true}}"#;
        assert_eq!(
            parse(unknown, 20_000, 21_000),
            Some(Signal {
                live: true,
                playing: None
            })
        );
        assert!(parse(b"{", 0, 0).is_none());
        assert!(parse(&[b' '; 513], 0, 0).is_none());
    }
}
