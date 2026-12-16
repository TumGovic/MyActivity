/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Write},
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    },
};

const PLUGIN: &[u8] = include_bytes!("../MyActivityGameSignal.js");
const PLUGIN_NAME: &str = "MyActivityGameSignal.js";
const SHORTCUT: &str = "MyActivity Rust Presence.lnk";
const TITLE: &str = "MyActivity Rust Presence";
const ARGUMENT: &str = "--background";
static UNIQUE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Ready,
    Missing,
    Conflict,
}

pub struct Platform {
    exe: PathBuf,
    sunbird: PathBuf,
    startup: PathBuf,
    backups: PathBuf,
}

impl Platform {
    pub fn new(exe: PathBuf, sunbird: PathBuf, startup: PathBuf, backups: PathBuf) -> Self {
        let exe = fs::canonicalize(&exe)
            .ok()
            .filter(|p| !p.to_string_lossy().starts_with(r"\\?\UNC\"))
            .map(|p| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\")))
            .unwrap_or(exe);
        Self {
            exe,
            sunbird,
            startup,
            backups,
        }
    }

    pub fn plugin_state(&self) -> Result<State> {
        let folder = self.sunbird.join("plugins");
        if !dir_or_missing(&self.sunbird)? || !dir_or_missing(&folder)? {
            return Ok(State::Conflict);
        }
        let path = folder.join(PLUGIN_NAME);
        Ok(match meta(&path)? {
            None => State::Missing,
            Some(m)
                if ordinary(&m, false)
                    && m.len() == PLUGIN.len() as u64
                    && bounded(&path, PLUGIN.len())? == PLUGIN =>
            {
                State::Ready
            }
            Some(_) => State::Conflict,
        })
    }

    pub fn install_plugin(&self) -> Result<bool> {
        self.install_plugin_with(phoenix_open)
    }

    fn install_plugin_with(&self, running: impl FnOnce() -> Result<bool>) -> Result<bool> {
        match self.plugin_state()? {
            State::Ready => return Ok(false),
            State::Conflict => bail!("A different MyActivityGameSignal.js or plugin folder already exists. Nothing was overwritten."),
            State::Missing => {}
        }
        require_directory(&self.sunbird)
            .context("Open Discord through Sunbird once, then fully exit Phoenix and retry.")?;
        if running()? {
            bail!("Exit Discord Phoenix completely, including its tray icon, then retry.");
        }
        let folder = self.sunbird.join("plugins");
        create_directory(&folder)?;
        let target = folder.join(PLUGIN_NAME);
        atomic_add(&target, "tmp", |temp| {
            let mut file = OpenOptions::new().create_new(true).write(true).open(temp)?;
            file.write_all(PLUGIN)?;
            file.sync_all()?;
            Ok(())
        })?;
        anyhow::ensure!(
            self.plugin_state()? == State::Ready,
            "Could not verify the installed Sunbird plugin."
        );
        Ok(true)
    }

    pub fn startup_state(&self) -> Result<State> {
        if !dir_or_missing(&self.startup)? {
            return Ok(State::Conflict);
        }
        let path = self.startup.join(SHORTCUT);
        Ok(match meta(&path)? {
            None => State::Missing,
            Some(m)
                if ordinary(&m, false)
                    && m.len() > 0
                    && m.len() <= 1_048_576
                    && self.owns(&path).unwrap_or(false) =>
            {
                State::Ready
            }
            Some(_) => State::Conflict,
        })
    }

    pub fn enable_startup(&self) -> Result<bool> {
        match self.startup_state()? {
            State::Ready => return Ok(false),
            State::Conflict => bail!("Another shortcut or folder uses the MyActivity Rust Startup name. It was not changed."),
            State::Missing => {}
        }
        require_directory(&self.startup)
            .context("Windows Startup is unavailable for this account.")?;
        anyhow::ensure!(
            meta(&self.exe)?.is_some_and(|m| ordinary(&m, false)),
            "The MyActivity executable must be an ordinary file."
        );
        let target = self.startup.join(SHORTCUT);
        atomic_add(&target, "lnk", |temp| {
            self.ps(
                "$s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:MA_LINK); $s.TargetPath=$env:MA_EXE; $s.Arguments=$env:MA_ARGS; $s.WorkingDirectory=$env:MA_CWD; $s.WindowStyle=7; $s.Description=$env:MA_TITLE; $s.Save()",
                temp, None,
            )?;
            anyhow::ensure!(
                self.owns(temp)?,
                "Windows could not verify the new Startup shortcut."
            );
            Ok(())
        })?;
        Ok(true)
    }

    pub fn disable_startup(&self) -> Result<bool> {
        match self.startup_state()? {
            State::Missing => return Ok(false),
            State::Conflict => bail!("The Startup shortcut could not be verified as MyActivity Rust. It was not changed."),
            State::Ready => {}
        }
        require_directory(&self.startup)?;
        let source = self.startup.join(SHORTCUT);
        let before = bounded(&source, 1_048_576)?;
        self.prepare_backups()?;
        let backup = self.backups.join(unique_name("lnk"));
        self.ps(
            "$p=$env:MA_LINK; $attr=[IO.File]::GetAttributes($p); if($attr -band ([IO.FileAttributes]::Directory -bor [IO.FileAttributes]::ReparsePoint)){throw 'Invalid link'}; \
             $s=(New-Object -ComObject WScript.Shell).CreateShortcut($p); \
             if($s.TargetPath -ine $env:MA_EXE -or $s.Arguments -cne $env:MA_ARGS -or $s.WorkingDirectory.TrimEnd('\\') -ine $env:MA_CWD.TrimEnd('\\') -or $s.Description -cne $env:MA_TITLE){throw 'Link changed'}; \
             [IO.File]::Move($p,$env:MA_DEST)",
             &source, Some(&backup),
        )?;
        anyhow::ensure!(
            meta(&source)?.is_none() && bounded(&backup, 1_048_576)? == before,
            "The Startup shortcut move could not be verified."
        );
        Ok(true)
    }

    fn prepare_backups(&self) -> Result<()> {
        let parent = self
            .backups
            .parent()
            .context("Backup directory is unavailable.")?;
        create_directory(parent)?;
        create_directory(&self.backups)?;
        let startup = fs::canonicalize(&self.startup)?
            .to_string_lossy()
            .to_lowercase();
        let backup = fs::canonicalize(&self.backups)?
            .to_string_lossy()
            .to_lowercase();
        anyhow::ensure!(
            backup != startup && !backup.starts_with(&(startup + "\\")),
            "The disabled shortcut backup must be outside Windows Startup."
        );
        Ok(())
    }

    fn owns(&self, path: &Path) -> Result<bool> {
        #[derive(Deserialize)]
        struct Link {
            target: String,
            args: String,
            cwd: String,
            description: String,
        }
        let output = self.ps(
            "$s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:MA_LINK); @{target=$s.TargetPath;args=$s.Arguments;cwd=$s.WorkingDirectory;description=$s.Description}|ConvertTo-Json -Compress",
            path, None,
        )?;
        let link: Link = serde_json::from_slice(&output)?;
        Ok(eq_path(Path::new(&link.target), &self.exe)
            && eq_path(
                Path::new(&link.cwd),
                self.exe.parent().context("Missing executable parent.")?,
            )
            && link.args == ARGUMENT
            && link.description == TITLE)
    }

    fn ps(&self, script: &str, path: &Path, destination: Option<&Path>) -> Result<Vec<u8>> {
        let mut win = [0u16; 32768];
        let count = unsafe {
            windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(
                win.as_mut_ptr(),
                win.len() as u32,
            )
        } as usize;
        anyhow::ensure!(
            count > 0 && count < win.len(),
            "Windows System32 is unavailable."
        );
        let system = PathBuf::from(String::from_utf16(&win[..count])?);
        let shell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
        let cwd = self.exe.parent().context("Missing executable parent.")?;
        let output = Command::new(shell)
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!(r#"$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); {script}"#))
            .env("MA_LINK", path).env("MA_EXE", &self.exe).env("MA_ARGS", ARGUMENT)
            .env("MA_CWD", cwd).env("MA_TITLE", TITLE).env("MA_DEST", destination.unwrap_or(Path::new("")))
            .current_dir(system).creation_flags(0x0800_0000)
            .stdin(Stdio::null()).stderr(Stdio::null()).output()?;
        anyhow::ensure!(
            output.status.success(),
            "Windows could not verify or manage the Startup shortcut."
        );
        Ok(output.stdout)
    }
}

fn eq_path(a: &Path, b: &Path) -> bool {
    let normalize = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_start_matches(r"\\?\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    a.is_absolute() && b.is_absolute() && normalize(a) == normalize(b)
}

fn meta(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn ordinary(m: &Metadata, directory: bool) -> bool {
    (if directory { m.is_dir() } else { m.is_file() }) && m.file_attributes() & 0x400 == 0
}
fn dir_or_missing(path: &Path) -> Result<bool> {
    Ok(meta(path)?.is_none_or(|m| ordinary(&m, true)))
}
fn require_directory(path: &Path) -> Result<()> {
    anyhow::ensure!(
        meta(path)?.is_some_and(|m| ordinary(&m, true)),
        "Expected an ordinary directory."
    );
    Ok(())
}
fn create_directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    require_directory(path)
}
fn bounded(path: &Path, cap: usize) -> Result<Vec<u8>> {
    anyhow::ensure!(
        meta(path)?.is_some_and(|m| ordinary(&m, false) && m.len() > 0 && m.len() <= cap as u64),
        "Not an ordinary local file."
    );
    let mut bytes = Vec::new();
    File::open(path)?
        .take(cap as u64 + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        !bytes.is_empty() && bytes.len() <= cap,
        "Unexpected local file size."
    );
    Ok(bytes)
}
fn unique_name(extension: &str) -> String {
    let n = UNIQUE.fetch_add(1, Ordering::Relaxed);
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        ".MyActivity-Rust-{}-{time}-{n}.{extension}",
        std::process::id()
    )
}
fn atomic_add(target: &Path, ext: &str, create: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let dir = target.parent().context("Missing install directory.")?;
    require_directory(dir)?;
    let temp = dir.join(unique_name(ext));
    anyhow::ensure!(
        meta(&temp)?.is_none(),
        "Temporary installation name already exists."
    );
    let result = create(&temp).and_then(|_| {
        fs::hard_link(&temp, target).context(
            "The destination changed, or Windows could not install the file without replacing it.",
        )
    });
    let _ = fs::remove_file(temp);
    result
}
fn phoenix_open() -> Result<bool> {
    unsafe {
        let handle = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        anyhow::ensure!(
            handle != INVALID_HANDLE_VALUE,
            "Windows could not check whether Discord Phoenix is open."
        );
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        let mut state = Process32FirstW(handle, &mut entry);
        while state != 0 {
            let end = entry
                .szExeFile
                .iter()
                .position(|v| *v == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase();
            if matches!(
                name.as_str(),
                "discord.exe"
                    | "discorddevelopment.exe"
                    | "discordphoenix.exe"
                    | "discordcanary.exe"
                    | "discordptb.exe"
                    | "sunbird.exe"
            ) {
                found = true;
                break;
            }
            state = Process32NextW(handle, &mut entry);
        }
        CloseHandle(handle);
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isolated_plugin_and_windows_shortcut() -> Result<()> {
        let path = std::env::temp_dir().join(unique_name("fixture"));
        fs::create_dir(&path)?;
        let result = (|| {
            let exe = path.join("MyActivity.exe");
            File::create(&exe)?;
            let sunbird = path.join("sunbird");
            fs::create_dir(&sunbird)?;
            let startup = path.join("Startup");
            fs::create_dir(&startup)?;
            let p = Platform::new(
                exe,
                sunbird.clone(),
                startup.clone(),
                path.join("data").join("backups"),
            );
            assert_eq!(p.plugin_state()?, State::Missing);
            assert!(p.install_plugin_with(|| Ok(true)).is_err());
            assert!(p.install_plugin_with(|| Ok(false))?);
            assert!(!p.install_plugin_with(|| panic!("must not check a ready plugin"))?);
            let js = sunbird.join("plugins").join(PLUGIN_NAME);
            fs::write(&js, b"foreign")?;
            assert_eq!(p.plugin_state()?, State::Conflict);
            assert!(p
                .install_plugin_with(|| panic!("must not check a conflicting plugin"))
                .is_err());
            assert_eq!(fs::read(&js)?, b"foreign");

            assert_eq!(p.startup_state()?, State::Missing);
            assert!(p.enable_startup()?);
            assert_eq!(p.startup_state()?, State::Ready);
            assert!(!p.enable_startup()?);
            assert!(p.disable_startup()?);
            assert_eq!(p.startup_state()?, State::Missing);
            assert!(!p.disable_startup()?);
            assert!(p.enable_startup()?);
            let ln = startup.join(SHORTCUT);
            fs::write(&ln, b"foreign")?;
            assert_eq!(p.startup_state()?, State::Conflict);
            assert!(p.disable_startup().is_err());
            assert!(p.enable_startup().is_err());
            assert_eq!(fs::read(&ln)?, b"foreign");
            Ok(())
        })();
        let _ = fs::remove_dir_all(path);
        result
    }
}
