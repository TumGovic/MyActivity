/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use crate::{
    model::{Mode, Profile, Stage, Status},
    policy::{self, Lease},
    runtime,
    sdk::{Api, Native},
    signal::{self, Signal},
    storage::{self, Paths},
    watcher::{self, Notice, Watcher},
};
use anyhow::{anyhow, bail, Result};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;
const PUMP: Duration = Duration::from_millis(125);
const COALESCE: Duration = Duration::from_millis(32);
const RETRY: Duration = Duration::from_millis(48);
const FALLBACK: Duration = Duration::from_secs(4);
const READY: i32 = 5;
const FAILED: i32 = 6;
const ACCOUNT_MISMATCH: &str =
    "Discord signed in to a different account. Relink Discord explicitly to switch accounts.";

fn clock() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn verified(expected: Option<u64>, actual: u64) -> Result<Option<u64>> {
    if actual == 0 {
        return Ok(None);
    }
    if expected.is_some_and(|id| id != actual) {
        bail!(ACCOUNT_MISMATCH)
    }
    Ok(Some(actual))
}
fn status(code: i32) -> Option<Status> {
    match code {
        0 => Some(Status::Online),
        3 => Some(Status::Idle),
        4 => Some(Status::Dnd),
        5 => Some(Status::Invisible),
        _ => None,
    }
}
fn code(status: Status) -> i32 {
    match status {
        Status::Online => 0,
        Status::Idle => 3,
        Status::Dnd => 4,
        Status::Invisible => 5,
    }
}
fn phase_error(stage: i32, failed: bool, saved: bool) -> &'static str {
    match stage {
        9=>"Authorization cancelled. Choose Run once to try again.",
        1 if failed=>"Discord did not complete approval. Approve access in Discord or check the Application ID.",
        1=>"Discord approval timed out. Keep Phoenix open and approve access, then retry.",
        2=>"Discord could not exchange the authorization code. Check Public Client and the desktop redirect in the Developer Portal.",
        8=>"Discord could not renew saved access. Choose Relink Discord.",
        3=>"The SDK could not use Discord authorization. Reopen Phoenix and retry.",
        4=>"Discord did not connect after authorization. Check the network and retry.",
        _ if saved=>"Discord did not start with the saved access. Choose Relink Discord.",
        _=>"Discord sign-in did not finish. Open Discord through Sunbird and retry.",
    }
}
fn begin(
    api: &Api,
    paths: &Paths,
    p: &Profile,
    mode: Mode,
    stop: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Stage),
) -> Result<Option<u64>> {
    let saved = matches!(mode, Mode::Linked | Mode::Background);
    let expected = if matches!(mode, Mode::Relink) {
        None
    } else {
        p.user_id
    };
    if stop() {
        return Ok(None);
    }
    if saved {
        let grant = storage::read_grant(paths, p)?
            .ok_or_else(|| anyhow!("Link Discord in the MyActivity menu first."))?;
        let expected = expected.ok_or_else(|| {
            anyhow!("Saved Discord access has no verified account. Choose Relink Discord.")
        })?;
        if unsafe { (api.resume)(p.app_id, expected, grant.as_ptr(), grant.len() as u32) } != 1 {
            bail!("Windows could not open the saved Discord access. Choose Relink Discord.")
        }
    } else {
        progress(Stage::Approve);
        if unsafe { (api.start)(p.app_id, expected.unwrap_or(0)) } != 1 {
            bail!("Could not start Discord authorization.")
        }
    }
    let deadline = Instant::now()
        + Duration::from_secs(if matches!(mode, Mode::Background) {
            60
        } else {
            180
        });
    let mut last = -1;
    let mut first_ready = None::<Instant>;
    loop {
        if stop() {
            return Ok(None);
        }
        let current = unsafe { (api.poll)() };
        if current != last {
            match current {
                1 => progress(Stage::Approve),
                2 => progress(Stage::Exchange),
                3 | 4 => progress(Stage::Connect),
                8 => progress(Stage::Refresh),
                _ => {}
            }
            last = current;
        }
        if current == READY {
            let since = first_ready.get_or_insert_with(Instant::now);
            if let Some(id) = verified(expected, unsafe { (api.user_id)() })? {
                if unsafe { (api.bind_user)(id) } == 1 {
                    return Ok(Some(id));
                }
                bail!(ACCOUNT_MISMATCH);
            }
            if since.elapsed() >= Duration::from_secs(8) {
                bail!("Discord did not provide a verified account. Reopen Phoenix and retry.")
            }
        }
        if current == FAILED || current == 9 || Instant::now() >= deadline {
            bail!(phase_error(
                unsafe { (api.handshake_stage)() },
                current == FAILED,
                saved
            ));
        }
        std::thread::sleep(PUMP);
    }
}
fn persist(
    api: &Api,
    paths: &Paths,
    prior: &Profile,
    id: u64,
    stop: &dyn Fn() -> bool,
) -> Result<bool> {
    if stop() {
        return Ok(false);
    }
    verified(Some(id), unsafe { (api.user_id)() })?.ok_or_else(|| anyhow!(ACCOUNT_MISMATCH))?;
    let mut blob = Zeroizing::new(vec![0u8; 65536]);
    let len = unsafe { (api.save_blob)(blob.as_mut_ptr(), blob.len() as u32) };
    if len <= 0 || len as usize > blob.len() {
        bail!("Windows could not encrypt the Discord authorization.")
    }
    storage::persist_grant(paths, prior, id, &blob[..len as usize], stop)
}
fn refresh_after(expires: i32) -> Duration {
    let ttl = if expires > 0 { expires as u64 } else { 1800 };
    Duration::from_secs(ttl.saturating_sub((ttl / 8).clamp(3, 300)).max(15))
}

struct Monitor<'a> {
    path: &'a std::path::Path,
    since: u64,
    watcher: Option<Watcher>,
    probe: Option<Instant>,
    fallback: Instant,
    last_live: Instant,
    signal: Signal,
    retried: bool,
}
impl<'a> Monitor<'a> {
    fn new(path: &'a std::path::Path) -> Result<Self> {
        let parent = path
            .parent()
            .ok_or_else(|| anyhow!("The Sunbird storage folder is missing."))?;
        let now = Instant::now();
        Ok(Self {
            path,
            since: clock(),
            watcher: Watcher::open(parent),
            probe: Some(now),
            fallback: now + FALLBACK,
            last_live: now,
            signal: Signal::default(),
            retried: false,
        })
    }
    fn read(&mut self, now: Instant) {
        let Some(parent) = self.path.parent() else {
            return;
        };
        if now >= self.fallback {
            drop(self.watcher.take());
            self.watcher = Watcher::open(parent);
            self.fallback = now + FALLBACK;
            self.probe = Some(now);
        }
        if self.probe.is_some_and(|due| now >= due) {
            self.probe = None;
            let newer = if watcher::safe_input(parent) {
                signal::read(self.path, self.since, clock())
            } else {
                Signal::default()
            };
            if self.signal.live && !newer.live && !self.retried {
                self.retried = true;
                self.probe = Some(now + RETRY);
            } else {
                self.retried = false;
                if newer.live {
                    self.last_live = now;
                }
                self.signal = newer;
            }
        }
    }
    fn wait(&mut self, until: Instant) {
        let wake = until.min(self.fallback).min(self.probe.unwrap_or(until));
        let delay = wake.saturating_duration_since(Instant::now());
        let ms = delay.as_nanos().div_ceil(1_000_000) as u32;
        if ms == 0 {
            return;
        }
        if let Some(w) = &mut self.watcher {
            match w.wait(ms) {
                Notice::None => {}
                Notice::Changed => {
                    let at = Instant::now() + COALESCE;
                    self.probe = Some(self.probe.map_or(at, |old| old.min(at)));
                }
                Notice::Rescan => {
                    self.probe = Some(Instant::now());
                }
                Notice::Disconnected => {
                    drop(self.watcher.take());
                    self.probe = Some(Instant::now());
                }
            }
        } else {
            std::thread::sleep(Duration::from_millis(ms.into()));
        }
    }
    fn wait_ready(&mut self, stop: &dyn Fn() -> bool, bounded: bool) -> Result<bool> {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !stop() {
            let now = Instant::now();
            self.read(now);
            if self.signal.live {
                return Ok(true);
            }
            if bounded && now >= deadline {
                bail!("Open Discord through Sunbird and enable MyActivity Game Signal.")
            }
            self.wait(now + PUMP);
        }
        Ok(false)
    }
}
fn settle(api: &Api, id: u64, want: Status, duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if unsafe { (api.poll)() } == FAILED || unsafe { (api.user_id)() } != id {
            return false;
        }
        let flag = unsafe { (api.write_state)() };
        if flag == 2 && status(unsafe { (api.current)() }) == Some(want) {
            return true;
        }
        if flag == 3 || Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(PUMP);
    }
}

struct Link<'a> {
    paths: &'a Paths,
    profile: &'a Profile,
    native: &'a Native,
    id: u64,
    remember: bool,
    stop: &'a dyn Fn() -> bool,
    accept: &'a mut dyn FnMut() -> Result<()>,
    ready: &'a mut dyn FnMut(bool) -> Result<()>,
    live: &'a mut dyn FnMut(bool),
}
impl Link<'_> {
    fn watch(&mut self, monitor: &mut Monitor<'_>, announce: bool) -> Result<bool> {
        let api = &self.native.api;
        let start = Instant::now();
        let mut next_pump = start;
        let mut pending = None;
        let mut lease = Lease::default();
        let mut revision = -1;
        let mut next_refresh = None;
        let mut refreshing = None::<Instant>;
        let mut announced = false;
        let mut was_ready = false;
        let mut identity_unavailable = None::<Instant>;
        let mut bound = self.profile.clone();
        let outcome = (|| {
            while !(self.stop)() {
                let now = Instant::now();
                let old_signal = monitor.signal;
                monitor.read(now);
                if !monitor.signal.live
                    && now.saturating_duration_since(monitor.last_live) > Duration::from_secs(6)
                {
                    break;
                }
                let pumped = now >= next_pump;
                if pumped {
                    next_pump = now + PUMP;
                    let phase = unsafe { (api.poll)() };
                    if phase == FAILED
                        || refreshing
                            .is_some_and(|when| now.duration_since(when) > Duration::from_secs(60))
                    {
                        bail!("Discord stopped responding. Relink Discord if the problem persists.")
                    }
                    // Verify the live SDK identity before each write; C also enforces it at the boundary.
                    if phase == READY {
                        if verified(Some(self.id), unsafe { (api.user_id)() })?.is_none() {
                            if was_ready {
                                (self.live)(false);
                                was_ready = false;
                            }
                            let since = *identity_unavailable.get_or_insert(now);
                            if now.duration_since(since) > Duration::from_secs(60) {
                                bail!("Discord lost its verified connection. Reopen Phoenix and try again.")
                            }
                            monitor.wait(next_pump);
                            continue;
                        }
                        identity_unavailable = None;
                        refreshing = None;
                        let current = unsafe { (api.current)() };
                        if current == -2 {
                            bail!(ACCOUNT_MISMATCH)
                        }
                        if current >= 0 && (announced || monitor.signal.live) {
                            if !announced && announce {
                                (self.accept)()?;
                                if (self.stop)() {
                                    break;
                                }
                            }
                            let rev = unsafe { (api.revision)() };
                            if rev != revision {
                                revision = rev;
                                next_refresh = (rev >= 1)
                                    .then(|| now + refresh_after(unsafe { (api.expiry)() }));
                                if self.remember {
                                    if rev < 1 {
                                        bail!("Discord did not provide a renewable authorization.")
                                    }
                                    if !persist(api, self.paths, &bound, self.id, self.stop)? {
                                        break;
                                    }
                                    bound.user_id = Some(self.id);
                                }
                            }
                            if !announced && !(self.stop)() {
                                if announce {
                                    (self.ready)(self.remember)?
                                }
                                (self.live)(true);
                                was_ready = true;
                                announced = true;
                            } else if announced && !was_ready && !(self.stop)() {
                                (self.live)(true);
                                was_ready = true;
                            }
                        }
                    }
                }
                if !pumped && old_signal == monitor.signal {
                    monitor.wait(next_pump);
                    continue;
                }
                let phase_ready = unsafe { (api.user_id)() } == self.id;
                if phase_ready && announced && !(self.stop)() {
                    let current = unsafe { (api.current)() };
                    if current == -2 {
                        bail!(ACCOUNT_MISMATCH)
                    }
                    if let Some((target, deadline)) = pending {
                        let flag = unsafe { (api.write_state)() };
                        let observed = status(current);
                        let ok = flag == 2 && observed == Some(target);
                        if ok || flag == 3 || now >= deadline {
                            lease.acknowledge(ok, observed.unwrap_or(target));
                            pending = None;
                        }
                    } else if next_refresh.is_some_and(|when| now >= when) && refreshing.is_none() {
                        if unsafe { (api.refresh)() } == 1 {
                            refreshing = Some(now);
                            next_refresh = None;
                        } else {
                            next_refresh = Some(now + Duration::from_secs(1));
                        }
                    } else if monitor.signal.live {
                        if let Some(current) = status(current) {
                            let (off, age) = self.native.sample();
                            let wish = policy::plan(self.profile, off, age, monitor.signal.playing);
                            if let Some(write) = lease.wish(
                                wish,
                                current,
                                now.duration_since(start).as_millis() as u64,
                            ) {
                                if unsafe { (api.apply)(code(write.to), code(write.from)) } == 1 {
                                    pending = Some((write.to, now + Duration::from_secs(8)));
                                } else {
                                    lease.acknowledge(false, current);
                                }
                            }
                        }
                    }
                }
                monitor.wait(next_pump);
            }
            Ok(announced)
        })();
        // On failed/mismatched authorization never issue even a restore write.
        if outcome.is_ok() && announced && unsafe { (api.user_id)() } == self.id {
            if let Some((target, _)) = pending {
                let ok = settle(api, self.id, target, Duration::from_secs(4));
                lease.acknowledge(ok, status(unsafe { (api.current)() }).unwrap_or(target));
            }
            if unsafe { (api.user_id)() } == self.id {
                if let Some(current) = status(unsafe { (api.current)() }) {
                    if let Some(prior) = lease.restore(current) {
                        if unsafe { (api.apply)(code(prior), code(current)) } == 1 {
                            let _ = settle(api, self.id, prior, Duration::from_secs(6));
                        }
                    }
                }
            }
        }
        (self.live)(false);
        outcome
    }
}
pub fn run(
    paths: &Paths,
    mode: Mode,
    stop: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Stage),
    accept: &mut dyn FnMut() -> Result<()>,
    ready: &mut dyn FnMut(bool) -> Result<()>,
    live: &mut dyn FnMut(bool),
) -> Result<()> {
    let mut profile = storage::load(paths)?;
    let background = matches!(mode, Mode::Background);
    if profile.app_id == 0 {
        if background {
            return Ok(());
        }
        bail!("Set the Discord Application ID in Discord account.");
    }
    let remember = !matches!(mode, Mode::Temporary);
    if matches!(mode, Mode::Background | Mode::Linked) && !storage::has_grant(paths, &profile)? {
        if background {
            return Ok(());
        } else {
            bail!("Link Discord in the MyActivity menu first.")
        }
    }
    let mut monitor = Monitor::new(&paths.marker)?;
    progress(Stage::Waiting);
    if !monitor.wait_ready(stop, !background)? {
        return Ok(());
    }
    let embedded = runtime::materialize(paths)?;
    let native = Native::open(&embedded.bridge, &embedded.sdk).map_err(|e| anyhow!(e))?;
    let mut first = true;
    loop {
        let launch = if first { mode } else { Mode::Linked };
        let Some(id) = begin(&native.api, paths, &profile, launch, stop, progress)? else {
            return Ok(());
        };
        let mut link = Link {
            paths,
            profile: &profile,
            native: &native,
            id,
            remember,
            stop,
            accept,
            ready,
            live,
        };
        let announced = link.watch(&mut monitor, first)?;
        unsafe {
            (native.api.stop)();
        }
        if stop() || (!background && (!remember || !announced)) {
            return Ok(());
        }
        if !announced && first && !background {
            return Ok(());
        }
        if unsafe { (native.api.reset)() } != 1 {
            bail!("Discord could not reset the local connection. Restart MyActivity.")
        }
        profile = storage::load(paths)?;
        first = false;
        monitor = Monitor::new(&paths.marker)?;
        if !monitor.wait_ready(stop, false)? {
            return Ok(());
        }
    }
}
pub fn smoke(paths: &Paths) -> Result<()> {
    let embedded = runtime::materialize(paths)?;
    let n = Native::open(&embedded.bridge, &embedded.sdk).map_err(|e| anyhow!(e))?;
    let _ = n.sample();
    if unsafe { (n.api.poll)() } != 0 || unsafe { (n.api.user_id)() } != 0 {
        bail!("The offline SDK probe unexpectedly had a client.")
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_boundary() {
        assert_eq!(verified(None, 1u64 << 63).unwrap(), Some(1u64 << 63));
        assert!(verified(Some(2), 3).is_err());
        assert!(verified(Some(2), 0).unwrap().is_none());
    }
    #[test]
    fn refresh_and_cancel_feedback() {
        assert_eq!(refresh_after(0), Duration::from_secs(1575));
        assert_eq!(refresh_after(4), Duration::from_secs(15));
        assert!(phase_error(9, true, false).contains("cancelled"));
        assert!(phase_error(8, true, true).contains("Relink"));
    }
}
