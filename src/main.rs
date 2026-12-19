/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
#![cfg_attr(not(windows), allow(unused))]
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
compile_error!("MyActivity requires Windows x64.");

mod control;
mod i18n;
mod ipc;
mod issue;
mod model;
mod platform;
mod policy;
mod runtime;
mod sdk;
mod session;
mod signal;
mod storage;
mod terminal;
mod ui;
mod watcher;
mod worker;

use anyhow::{anyhow, bail, Result};
use control::Scope;
use i18n::{backend, Lang};
use issue::Issue;
use model::{Backend, Home, Install, Mode, Profile, Running, SessionReady, Stage, VERSION};
use platform::{Platform, State};
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use storage::Paths;

struct App {
    exe: PathBuf,
    paths: Paths,
    scope: Scope,
    platform: Platform,
    welcome_seen: bool,
    last_seen: Option<Profile>,
}
impl App {
    fn new(exe: PathBuf, paths: Paths) -> Self {
        let scope = Scope::new(&exe, &paths.profile);
        let platform = Platform::new(
            exe.clone(),
            paths.sunbird.clone(),
            paths.startup.clone(),
            paths.backups.clone(),
        );
        Self {
            exe,
            paths,
            scope,
            platform,
            welcome_seen: false,
            last_seen: None,
        }
    }
}
fn state(result: Result<State>) -> Install {
    match result {
        Ok(State::Ready) => Install::Ready,
        Ok(State::Missing) => Install::Missing,
        Ok(State::Conflict) => Install::Conflict,
        Err(_) => Install::Unavailable,
    }
}
impl Backend for App {
    fn locale(&mut self) -> Result<Lang> {
        storage::load_locale(&self.paths)
    }
    fn set_locale(&mut self, lang: Lang) -> Result<()> {
        storage::save_locale(&self.paths, lang)
    }
    fn home(&mut self) -> Result<Home> {
        let profile = storage::load(&self.paths)?;
        self.last_seen = Some(profile.clone());
        let access = storage::has_grant(&self.paths, &profile);
        let startup = state(self.platform.startup_state());
        let worker = self.scope.state()?;
        let issue = if worker == Running::Stopped {
            match &access {
                Err(_) => Some(Issue::Unreadable),
                Ok(false) if startup == Install::Ready => Some(Issue::Missing),
                _ => storage::worker_issue(&self.paths, &self.scope),
            }
        } else {
            None
        };
        Ok(Home {
            first_run: !self.welcome_seen && !self.paths.profile.exists(),
            has_grant: access.unwrap_or(false),
            profile,
            plugin: state(self.platform.plugin_state()),
            startup,
            worker,
            issue,
        })
    }
    fn save_settings(&mut self, profile: &Profile) -> Result<()> {
        let current = storage::load(&self.paths)?;
        if current.app_id != profile.app_id
            && !matches!(self.scope.state()?, Running::Stopped | Running::Other)
        {
            bail!("Stop this MyActivity helper before changing the Application ID.");
        }
        // Do not write a stale account binding back after a relink completed.
        if current.user_id != profile.user_id && current.app_id == profile.app_id {
            bail!(
                "Account settings changed while the menu was open. Reopen this page and try again."
            );
        }
        let expected = self.last_seen.as_ref().unwrap_or(&current);
        storage::save_settings(&self.paths, expected, profile)
    }
    fn dismiss_welcome(&mut self) -> Result<()> {
        self.welcome_seen = true;
        Ok(())
    }
    fn install_plugin(&mut self) -> Result<()> {
        self.platform.install_plugin().map(|_| ())
    }
    fn stop_worker(&mut self) -> Result<()> {
        self.scope.stop_owned()
    }
    fn phoenix_ready(&mut self) -> Result<bool> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let inside = self.paths.marker.parent().is_some_and(watcher::safe_input);
        Ok(inside && signal::read(&self.paths.marker, 0, now).live)
    }
    fn launch(
        &mut self,
        mode: Mode,
        progress: &mut dyn FnMut(Stage) -> bool,
    ) -> Result<SessionReady> {
        if self.scope.state()? != Running::Stopped {
            bail!("A MyActivity helper is already active. Stop it from its own menu and retry.");
        }
        if storage::load(&self.paths)?.app_id == 0 {
            bail!("Enter your own Discord Application ID before connecting.");
        }
        ipc::launch(&self.exe, mode, progress)
    }
    fn startup(&mut self, enable: bool) -> Result<bool> {
        if !enable {
            return self.platform.disable_startup();
        }
        let profile = storage::load(&self.paths)?;
        if !storage::has_grant(&self.paths, &profile)? || !self.scope.verified_saved()? {
            bail!("Startup needs a verified saved session. Stop this helper and choose Start helper or link Discord again.");
        }
        let created = self.platform.enable_startup()?;
        if !self.scope.verified_saved().unwrap_or(false) {
            if created {
                self.platform.disable_startup().map_err(|_|anyhow!(
                    "Discord disconnected and Windows couldn't undo the new shortcut. Review Windows Startup before leaving."))?;
            }
            bail!("Discord disconnected before setup finished. No new Startup shortcut was kept.");
        }
        Ok(created)
    }
}

fn app(args: &[std::ffi::OsString], lang: Lang) -> Result<()> {
    match args.first().and_then(|s| s.to_str()) {
        Some("--version") if args.len() == 1 => {
            println!("MyActivity {VERSION} (Rust)");
            return Ok(());
        }
        Some("--licenses") if args.len() == 1 => {
            println!("{}", include_str!("../LICENSE"));
            println!("{}", include_str!("../THIRD-PARTY-NOTICES.md"));
            println!("{}", include_str!("../THIRD-PARTY-LICENSES.txt"));
            return Ok(());
        }
        Some("--help" | "-h") if args.len() == 1 => {
            println!("MyActivity {VERSION} (Rust)\n{}\n--version  --licenses  --privacy  --verify-package",
                lang.pick("Open MyActivity.exe for setup and controls.",
                          "Откройте MyActivity.exe для настройки и управления."));
            return Ok(());
        }
        Some("--privacy") if args.len() == 1 => {
            println!("{}", include_str!("../PRIVACY.md"));
            return Ok(());
        }
        Some("--background") if args.len() == 1 => unsafe {
            windows_sys::Win32::System::Console::FreeConsole();
        },
        Some("--internal-worker" | "--verify-package") if args.len() == 1 => (),
        None if args.is_empty() => (),
        _ => bail!("Open MyActivity.exe without arguments to use the menu."),
    }
    let paths = Paths::from_env()?;
    let exe = std::env::current_exe()
        .map_err(|_| anyhow!("The MyActivity executable path is not available."))?;
    let scope = Scope::new(&exe, &paths.profile);
    match args.first().and_then(|s| s.to_str()) {
        Some("--internal-worker") => ipc::child(&paths, &scope),
        Some("--background") => ipc::background(&paths, &scope),
        Some("--verify-package") => {
            worker::smoke(&paths)?;
            println!("{}",lang.pick(
                "Verified bundled Discord SDK and Windows sensors. No Discord account was opened.",
                "Встроенный Discord SDK и датчики Windows проверены. Учётная запись Discord не открывалась."
            ));
            Ok(())
        }
        _ => ui::run(&mut App::new(exe, paths)),
    }
}
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let quiet = args
        .first()
        .and_then(|s| s.to_str())
        .is_some_and(|s| matches!(s, "--internal-worker" | "--background"));
    let lang = if quiet {
        Lang::En
    } else {
        Paths::from_env()
            .and_then(|p| storage::load_locale(&p))
            .unwrap_or_default()
    };
    std::panic::set_hook(Box::new(move |_| {
        if !quiet {
            eprintln!(
                "{}",
                lang.pick(
                    "MyActivity stopped unexpectedly.",
                    "MyActivity неожиданно завершилась."
                )
            );
        }
    }));
    let result = std::panic::catch_unwind(|| app(&args, lang))
        .unwrap_or_else(|_| Err(anyhow!("Close MyActivity and try again.")));
    if let Err(e) = result {
        if !quiet {
            eprintln!("{}", backend(lang, &e.to_string()));
            if args.is_empty() && io::stdin().is_terminal() && io::stdout().is_terminal() {
                eprint!(
                    "{}",
                    lang.pick(
                        "Press Enter to close.",
                        "Нажмите Enter, чтобы закрыть окно."
                    )
                );
                let _ = io::stderr().flush();
                let _ = io::stdin().read_line(&mut String::new());
            }
        }
        std::process::exit(1);
    }
}
