/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use anyhow::{anyhow, bail, Result};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::Storage::FileSystem::{
    MoveFileExW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
use zeroize::Zeroizing;
const MAX_PROFILE: usize = 2048;
pub const MAX_GRANT: usize = 65536;
const BAD_PROFILE: &str = "MyActivity settings are invalid. Move profile.json aside and retry.";
const FILE_ERROR: &str = "A local MyActivity file could not be opened safely.";
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn check_ancestors(path: &Path) -> Result<()> {
    for parent in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        match fs::symlink_metadata(parent) {
            Ok(m) if m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => bail!("A MyActivity folder is not an ordinary directory."),
        }
    }
    Ok(())
}
fn path_meta(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 => {
            Ok(Some(m))
        }
        Ok(_) => Err(anyhow!(FILE_ERROR)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(anyhow!(FILE_ERROR)),
    }
}
fn read_bounded(path: &Path, max: usize) -> Result<Option<Zeroizing<Vec<u8>>>> {
    check_ancestors(path.parent().ok_or_else(|| anyhow!(FILE_ERROR))?)?;
    let Some(m) = path_meta(path)? else {
        return Ok(None);
    };
    if m.len() == 0 || m.len() > max as u64 {
        bail!(FILE_ERROR)
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| anyhow!(FILE_ERROR))?;
    let meta = file.metadata().map_err(|_| anyhow!(FILE_ERROR))?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        bail!(FILE_ERROR)
    }
    let mut buffer = Zeroizing::new(Vec::with_capacity(max + 1));
    file.take((max + 1) as u64)
        .read_to_end(&mut buffer)
        .map_err(|_| anyhow!(FILE_ERROR))?;
    if buffer.is_empty() || buffer.len() > max {
        bail!(FILE_ERROR)
    }
    Ok(Some(buffer))
}
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn prepare_dir(dir: &Path) -> Result<()> {
    check_ancestors(dir)?;
    fs::create_dir_all(dir)
        .map_err(|_| anyhow!("Could not create the MyActivity settings folder."))?;
    check_ancestors(dir)
}
fn atomic_replace(path: &Path, content: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or_else(|| anyhow!(FILE_ERROR))?;
    prepare_dir(dir)?;
    path_meta(path)?;
    for _ in 0..16 {
        let temp = dir.join(format!(
            ".myactivity-{}-{}.tmp",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let opened = OpenOptions::new().create_new(true).write(true).open(&temp);
        let mut file = match opened {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => bail!("Could not prepare the MyActivity settings file."),
        };
        let cleanup = Scratch(temp);
        file.write_all(content)
            .and_then(|_| file.sync_all())
            .map_err(|_| anyhow!("Could not save MyActivity settings."))?;
        drop(file);
        path_meta(path)?;
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let source = wide(&cleanup.0);
        let target = wide(path);
        if unsafe {
            MoveFileExW(
                source.as_ptr(),
                target.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            bail!("Could not replace the MyActivity settings file. Retry.")
        }
        return Ok(());
    }
    bail!("Could not reserve a temporary MyActivity settings file.")
}
fn lock(dir: &Path) -> Result<File> {
    prepare_dir(dir)?;
    let path = dir.join("settings.lock");
    path_meta(&path)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)
        .map_err(|_| {
            anyhow!("MyActivity settings are busy. Close other settings windows and retry.")
        })?;
    let meta = file.metadata().map_err(|_| anyhow!(FILE_ERROR))?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        bail!(FILE_ERROR)
    }
    Ok(file)
}

use crate::control::Scope;
use crate::i18n::Lang;
use crate::issue::Issue;
use crate::model::{parse_id, Profile, Status};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug)]
pub struct Paths {
    pub dir: PathBuf,
    pub profile: PathBuf,
    pub marker: PathBuf,
    pub sunbird: PathBuf,
    pub startup: PathBuf,
    pub backups: PathBuf,
    pub runtime: PathBuf,
}
impl Paths {
    pub fn from_env() -> Result<Self> {
        let root = |key| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or_else(|| anyhow!("The current Windows user's app data is unavailable."))
        };
        Ok(Self::for_roots(&root("LOCALAPPDATA")?, &root("APPDATA")?))
    }
    pub fn for_roots(local: &Path, roaming: &Path) -> Self {
        let base = local.join("MyActivityRust");
        let dir = base.join("presence-v1");
        let sunbird = local.join(r"DiscordPhoenix\sunbird");
        Self {
            profile: dir.join("profile.json"),
            dir,
            marker: sunbird.join(r"storage\MyActivityGameSignal.json"),
            sunbird,
            startup: roaming.join(r"Microsoft\Windows\Start Menu\Programs\Startup"),
            backups: base.join("startup-backups"),
            runtime: base.join("runtime"),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire {
    version: u8,
    app_id: Option<String>,
    user_id: Option<String>,
    minutes: u16,
    game: String,
    display_off: String,
    inactivity: String,
    active: String,
}
fn name(value: Option<Status>, none: &str) -> &str {
    match value {
        Some(Status::Online) => "online",
        Some(Status::Idle) => "idle",
        Some(Status::Dnd) => "dnd",
        Some(Status::Invisible) => "invisible",
        None => none,
    }
}
fn status(value: &str, none: &str) -> Result<Option<Status>> {
    Ok(match value {
        "online" => Some(Status::Online),
        "idle" => Some(Status::Idle),
        "dnd" => Some(Status::Dnd),
        "invisible" => Some(Status::Invisible),
        n if n == none => None,
        _ => bail!(BAD_PROFILE),
    })
}
fn validate(p: &Profile) -> Result<()> {
    if (p.app_id == 0 && p.user_id.is_some())
        || (p.app_id != 0 && !has_app_id(p))
        || p.user_id
            .is_some_and(|id| parse_id(&id.to_string()) != Some(id))
        || !(1..=1440).contains(&p.minutes)
    {
        bail!(BAD_PROFILE)
    }
    Ok(())
}
fn encode(p: &Profile) -> Result<Vec<u8>> {
    validate(p)?;
    let wire = Wire {
        version: 1,
        app_id: (p.app_id != 0).then(|| p.app_id.to_string()),
        user_id: p.user_id.map(|x| x.to_string()),
        minutes: p.minutes,
        game: name(p.game, "none").into(),
        display_off: name(p.display_off, "none").into(),
        inactivity: name(p.inactivity, "none").into(),
        active: name(p.active, "restore").into(),
    };
    serde_json::to_vec_pretty(&wire).map_err(|_| anyhow!(BAD_PROFILE))
}
pub fn load(paths: &Paths) -> Result<Profile> {
    let Some(bytes) =
        read_bounded(&paths.profile, MAX_PROFILE).map_err(|_| anyhow!(BAD_PROFILE))?
    else {
        return Ok(Profile {
            app_id: 0,
            user_id: None,
            minutes: 15,
            game: Some(Status::Dnd),
            display_off: Some(Status::Idle),
            inactivity: Some(Status::Idle),
            active: None,
        });
    };
    let wire: Wire = serde_json::from_slice(&bytes).map_err(|_| anyhow!(BAD_PROFILE))?;
    if wire.version != 1 {
        bail!(BAD_PROFILE)
    }
    let supplied = wire.app_id.as_deref().filter(|v| !v.trim().is_empty());
    let app_id = match supplied {
        Some(value) => parse_id(value).ok_or_else(|| anyhow!(BAD_PROFILE))?,
        None if wire.user_id.is_none() => 0,
        None => bail!(BAD_PROFILE),
    };
    let user_id = wire
        .user_id
        .as_deref()
        .map(|value| parse_id(value).ok_or_else(|| anyhow!(BAD_PROFILE)))
        .transpose()?;
    let p = Profile {
        app_id,
        user_id,
        minutes: wire.minutes,
        game: status(&wire.game, "none")?,
        display_off: status(&wire.display_off, "none")?,
        inactivity: status(&wire.inactivity, "none")?,
        active: status(&wire.active, "restore")?,
    };
    validate(&p)?;
    Ok(p)
}
fn same_binding(a: &Profile, b: &Profile) -> bool {
    a.app_id == b.app_id && a.user_id == b.user_id
}
pub fn save_settings(paths: &Paths, expected: &Profile, input: &Profile) -> Result<()> {
    let _guard = lock(&paths.dir)?;
    let current = load(paths)?;
    if encode(&current)? != encode(expected)? {
        bail!("MyActivity settings changed. Reopen this menu and retry.")
    }
    let mut next = input.clone();
    next.user_id = if current.app_id == next.app_id {
        current.user_id
    } else {
        None
    };
    atomic_replace(&paths.profile, &encode(&next)?)
}
fn has_app_id(p: &Profile) -> bool {
    parse_id(&p.app_id.to_string()) == Some(p.app_id) && p.app_id != 0
}

fn vault(paths: &Paths, profile: &Profile) -> Option<PathBuf> {
    if !has_app_id(profile) {
        return None;
    }
    profile.user_id.map(|u| {
        paths
            .dir
            .join(format!("authorization-{}-{u}.dpapi", profile.app_id))
    })
}
pub fn has_grant(paths: &Paths, profile: &Profile) -> Result<bool> {
    let Some(path) = vault(paths, profile) else {
        return Ok(false);
    };
    check_ancestors(&paths.dir)?;
    match path_meta(&path)? {
        None => Ok(false),
        Some(m) if m.len() > 0 && m.len() <= MAX_GRANT as u64 => Ok(true),
        Some(_) => bail!("Saved authorization is invalid. Choose Relink Discord."),
    }
}
pub fn read_grant(paths: &Paths, profile: &Profile) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let Some(path) = vault(paths, profile) else {
        return Ok(None);
    };
    read_bounded(&path, MAX_GRANT)
        .map_err(|_| anyhow!("Saved authorization is invalid. Choose Relink Discord."))
}
/// Replace a previously user-approved grant, never create or change an account binding.
pub fn persist_rotation(paths: &Paths, prior: &Profile, cipher: &[u8]) -> Result<()> {
    if cipher.is_empty() || cipher.len() > MAX_GRANT {
        bail!("Windows could not encrypt Discord authorization.");
    }
    let _guard = lock(&paths.dir)?;
    let current = load(paths)?;
    if !same_binding(&current, prior) || !has_grant(paths, &current)? {
        bail!("Discord account settings changed during sign-in. Reopen MyActivity and retry.");
    }
    let path = vault(paths, &current).ok_or_else(|| anyhow!(BAD_PROFILE))?;
    atomic_replace(&path, cipher)
}

pub fn worker_issue(paths: &Paths, scope: &Scope) -> Option<Issue> {
    let path = paths.dir.join(scope.issue_file());
    let bytes = read_bounded(&path, 24).ok().flatten()?;
    Issue::parse(std::str::from_utf8(&bytes).ok()?.trim_end_matches('\n'))
}

/// One bounded, private result per executable, no IDs, credentials or provider text.
pub fn set_worker_issue(paths: &Paths, scope: &Scope, issue: Option<Issue>) {
    if !paths.dir.is_dir() {
        return; // Don't create an application profile just to record a no-op boot.
    }
    let path = paths.dir.join(scope.issue_file());
    let _ = atomic_replace(&path, issue.map_or(b"ok", |value| value.code().as_bytes()));
}

pub fn persist_grant(
    paths: &Paths,
    prior: &Profile,
    verified_id: u64,
    cipher: &[u8],
    cancel: &dyn Fn() -> bool,
) -> Result<bool> {
    if !has_app_id(prior) {
        bail!("Enter your Discord Application ID before linking.");
    }
    if cipher.is_empty() || cipher.len() > MAX_GRANT {
        bail!("Windows could not encrypt Discord authorization.")
    }
    if parse_id(&verified_id.to_string()) != Some(verified_id) {
        bail!("Discord did not provide a verified account.")
    }
    if cancel() {
        return Ok(false);
    }
    let _guard = lock(&paths.dir)?;
    let mut current = load(paths)?;
    if !same_binding(&current, prior) {
        bail!("Discord account settings changed during sign-in. Reopen MyActivity and retry.")
    }
    let changed = current.user_id != Some(verified_id);
    current.user_id = Some(verified_id);
    let next = encode(&current)?;
    let path = vault(paths, &current)
        .ok_or_else(|| anyhow!("Discord did not provide a verified account."))?;
    // Check cancellation immediately before the commit. Once started, finish or roll back
    // under the same write lock rather than leaving a half-committed binding.
    let old = if changed {
        read_bounded(&path, MAX_GRANT)?
    } else {
        None
    };
    if cancel() {
        return Ok(false);
    }
    atomic_replace(&path, cipher)?;
    if changed {
        if let Err(e) = atomic_replace(&paths.profile, &next) {
            let restored = match old {
                Some(bytes) => atomic_replace(&path, &bytes).is_ok(),
                None => fs::remove_file(&path).is_ok(),
            };
            if !restored {
                bail!("Could not finish saving authorization. Reopen MyActivity and choose Relink Discord.")
            }
            return Err(e);
        }
    }
    Ok(true)
}

const BAD_LOCALE: &str = "The saved language preference is invalid.";

pub fn load_locale(paths: &Paths) -> Result<Lang> {
    let path = paths.dir.join("locale.txt");
    match read_bounded(&path, 8)
        .map_err(|_| anyhow!(BAD_LOCALE))?
        .as_deref()
        .map(Vec::as_slice)
    {
        None | Some(b"en\n") => Ok(Lang::En),
        Some(b"ru\n") => Ok(Lang::Ru),
        _ => bail!(BAD_LOCALE),
    }
}

pub fn save_locale(paths: &Paths, value: Lang) -> Result<()> {
    let _guard = lock(&paths.dir)?;
    let wire = match value {
        Lang::En => b"en\n",
        Lang::Ru => b"ru\n",
    };
    atomic_replace(&paths.dir.join("locale.txt"), wire)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    const TEST_APP: u64 = 1_000_000_000_000_000_001;
    const SECOND_APP: u64 = 1_000_000_000_000_000_002;
    const TEST_ACCOUNT: u64 = 1_000_000_000_000_000_003;
    const TEST_ACCOUNT_2: u64 = u64::MAX;
    struct Fixture(PathBuf, Paths);
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "myactivity-storage-test-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).expect("unique test directory");
            let paths = Paths::for_roots(&root.join("Local"), &root.join("Roaming"));
            Self(root, paths)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn configured(p: &Paths) -> Profile {
        let before = load(p).unwrap();
        let mut next = before.clone();
        next.app_id = TEST_APP;
        save_settings(p, &before, &next).unwrap();
        load(p).unwrap()
    }
    pub(crate) fn with_bound_test_profile(test: impl FnOnce(&Paths, &Profile)) {
        let f = Fixture::new();
        let initial = configured(&f.1);
        assert!(
            persist_grant(&f.1, &initial, TEST_ACCOUNT, b"old fixture blob", &|| false).unwrap()
        );
        test(&f.1, &load(&f.1).unwrap());
    }
    #[test]
    fn locale_independent_of_profile_and_first_run() {
        let f = Fixture::new();
        let p = &f.1;
        assert!(matches!(load_locale(p).unwrap(), Lang::En));
        assert!(!p.dir.exists());
        save_locale(p, Lang::Ru).unwrap();
        assert!(matches!(load_locale(p).unwrap(), Lang::Ru));
        assert!(!p.profile.exists());
        save_locale(p, Lang::En).unwrap();
        assert!(matches!(load_locale(p).unwrap(), Lang::En));
        assert!(!p.profile.exists());
    }
    #[test]
    fn unconfigured_account_cannot_store_grants() {
        let f = Fixture::new();
        let p = &f.1;
        let mut initial = load(p).unwrap();
        assert!(persist_grant(p, &initial, TEST_ACCOUNT, b"fixture", &|| false).is_err());
        assert!(!p.dir.exists());
        initial.user_id = Some(TEST_ACCOUNT);
        assert!(read_grant(p, &initial).unwrap().is_none());
        assert!(!has_grant(p, &initial).unwrap());
    }
    #[test]
    fn read_only_default_blank_and_invalid_ids() {
        let f = Fixture::new();
        let p = &f.1;
        let initial = load(p).unwrap();
        assert_eq!(initial.app_id, 0);
        assert!(initial.user_id.is_none());
        assert!(!p.dir.exists());
        let mut wire: Wire = serde_json::from_slice(&encode(&initial).unwrap()).unwrap();
        wire.app_id = Some(" ".into());
        atomic_replace(&p.profile, &serde_json::to_vec(&wire).unwrap()).unwrap();
        assert_eq!(load(p).unwrap().app_id, 0);
        wire.app_id = Some("18446744073709551616".into());
        atomic_replace(&p.profile, &serde_json::to_vec(&wire).unwrap()).unwrap();
        assert!(load(p).is_err());
    }
    #[test]
    fn saved_rotation_is_atomic_and_never_switches_binding() {
        let f = Fixture::new();
        let p = &f.1;
        let initial = configured(p);
        assert!(persist_rotation(p, &initial, b"cannot create binding").is_err());
        assert!(persist_grant(p, &initial, TEST_ACCOUNT, b"original fixture", &|| false).unwrap());
        let bound = load(p).unwrap();
        let original_profile = fs::read(&p.profile).unwrap();
        persist_rotation(p, &bound, b"rotated fixture").unwrap();
        assert_eq!(fs::read(&p.profile).unwrap(), original_profile);
        assert_eq!(
            read_grant(p, &bound).unwrap().unwrap().as_slice(),
            b"rotated fixture"
        );
        assert!(persist_grant(p, &bound, TEST_ACCOUNT_2, b"new binding", &|| false).unwrap());
        assert!(persist_rotation(p, &bound, b"stale writer").is_err());
        assert_eq!(
            read_grant(p, &bound).unwrap().unwrap().as_slice(),
            b"rotated fixture"
        );
        let current = load(p).unwrap();
        assert_eq!(
            read_grant(p, &current).unwrap().unwrap().as_slice(),
            b"new binding"
        );
    }
    #[test]
    fn last_worker_issue_is_scoped_and_contains_only_fixed_code() {
        let fixture = Fixture::new();
        let p = &fixture.1;
        let first = Scope::new(Path::new("C:/A/MyActivity.exe"), &p.profile);
        let second = Scope::new(Path::new("C:/B/MyActivity.exe"), &p.profile);
        set_worker_issue(p, &first, Some(Issue::Rejected));
        assert!(!p.dir.exists());
        configured(p);
        set_worker_issue(p, &first, Some(Issue::Rejected));
        assert_eq!(worker_issue(p, &first), Some(Issue::Rejected));
        assert_eq!(worker_issue(p, &second), None);
        assert_eq!(
            fs::read(p.dir.join(first.issue_file())).unwrap(),
            b"rejected"
        );
        set_worker_issue(p, &first, None);
        assert_eq!(worker_issue(p, &first), None);
    }
    #[test]
    fn cancellation_and_relink_preserve_settings_and_bind_exact_id() {
        let f = Fixture::new();
        let p = &f.1;
        let before = configured(p);
        assert!(
            !persist_grant(p, &before, TEST_ACCOUNT, b"fixture encrypted blob", &|| {
                true
            })
            .unwrap()
        );
        assert!(!has_grant(p, &before).unwrap());
        let mut edited = before.clone();
        edited.minutes = 30;
        save_settings(p, &before, &edited).unwrap();
        assert!(
            persist_grant(p, &before, TEST_ACCOUNT, b"fixture encrypted blob", &|| {
                false
            })
            .unwrap()
        );
        let live = load(p).unwrap();
        assert_eq!(live.minutes, 30);
        assert_eq!(live.user_id, Some(TEST_ACCOUNT));
        assert!(has_grant(p, &live).unwrap());
        assert_eq!(
            read_grant(p, &live).unwrap().unwrap().as_slice(),
            b"fixture encrypted blob"
        );
        assert!(persist_grant(p, &live, TEST_ACCOUNT_2, b"new fixture blob", &|| false).unwrap());
        let rebound = load(p).unwrap();
        assert_eq!(rebound.user_id, Some(u64::MAX));
        assert!(persist_grant(p, &live, TEST_ACCOUNT, b"stale writer", &|| false).is_err());
        assert_eq!(
            read_grant(p, &rebound).unwrap().unwrap().as_slice(),
            b"new fixture blob"
        );
    }
    #[test]
    fn app_change_clears_id_and_rejects_stale_editor() {
        let f = Fixture::new();
        let p = &f.1;
        let initial = configured(p);
        persist_grant(p, &initial, TEST_ACCOUNT, b"fixture blob", &|| false).unwrap();
        assert!(save_settings(p, &initial, &initial).is_err());
        let current = load(p).unwrap();
        let mut proposal = current.clone();
        proposal.app_id = SECOND_APP;
        save_settings(p, &current, &proposal).unwrap();
        let updated = load(p).unwrap();
        assert_eq!(updated.app_id, SECOND_APP);
        assert!(updated.user_id.is_none());
        assert!(!has_grant(p, &updated).unwrap());
    }
}
