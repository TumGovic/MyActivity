/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use crate::{
    issue::{Fault, Issue},
    model::{Mode, Profile, Stage, Status},
    policy::{self, Lease},
    runtime,
    sdk::{Api, Native},
    session::{Gate, Window},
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
const REFRESHING: i32 = 8;
const CLOSE_DRAIN: Duration = Duration::from_secs(5);
const BACKOFF: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(6)];

fn retry_delay(fault: &Fault, attempt: usize) -> Option<Duration> {
    let delay = BACKOFF.get(attempt)?.max(fault.retry_after.as_ref()?);
    (*delay <= Duration::from_secs(30)).then_some(*delay)
}

fn sdk_fault(kind: i32, stage: i32, after: i32, timed_out: bool) -> Fault {
    if timed_out {
        if stage == REFRESHING {
            return Fault::stop(Issue::Uncertain);
        }
        return Fault::retry(Issue::Connection, Duration::ZERO);
    }
    match kind {
        1 => Fault::retry(Issue::Connection, Duration::ZERO),
        2 => Fault::stop(Issue::Rejected),
        3 => Fault::stop(Issue::Uncertain),
        4 => Fault::retry(
            Issue::RateLimited,
            Duration::from_millis(after.max(1000) as u64),
        ),
        _ if stage == REFRESHING => Fault::stop(Issue::Uncertain),
        _ => Fault::stop(Issue::Connection),
    }
}
fn saved_sdk_fault(api: &Api, timed_out: bool) -> anyhow::Error {
    unsafe {
        sdk_fault(
            (api.failure_kind)(),
            (api.handshake_stage)(),
            (api.retry_after_ms)(),
            timed_out,
        )
        .into()
    }
}

#[derive(Default)]
struct Rotation(i32);
impl Rotation {
    fn poll(&mut self, api: &Api, save_to: Option<(&Paths, &Profile)>) -> Result<i32> {
        let phase = unsafe { (api.poll)() };
        if let Some((paths, profile)) = save_to {
            let revision = unsafe { (api.revision)() };
            // Process a successful rotation even if the SDK also reported a later
            // connection failure during this pump. No status write is authorized here.
            if revision > self.0 && unsafe { (api.rotated)() } == 1 {
                let blob = encrypted(api).map_err(|_| Fault::stop(Issue::Save))?;
                let mut saved = storage::persist_rotation(paths, profile, &blob);
                // Only retry the same encrypted disk write, never re-send refresh here.
                for delay in [80, 240] {
                    if saved.is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(delay));
                    saved = storage::persist_rotation(paths, profile, &blob);
                }
                saved.map_err(|_| Fault::stop(Issue::Save))?;
                self.0 = revision;
            }
        }
        Ok(phase)
    }
    fn finish_in_flight(&mut self, api: &Api, to: (&Paths, &Profile), gate: &Gate) -> Result<()> {
        let deadline = Instant::now() + CLOSE_DRAIN;
        loop {
            let until = gate.deadline().map_or(deadline, |end| end.min(deadline));
            if Instant::now() >= until {
                return Err(Fault::stop(Issue::Uncertain).into());
            }
            if self.poll(api, Some(to))? != REFRESHING {
                return Ok(());
            }
            std::thread::sleep(PUMP.min(until.saturating_duration_since(Instant::now())));
        }
    }
}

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
        return Err(Fault::stop(Issue::Mismatch).into());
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
fn phase_error(stage: i32, failed: bool) -> &'static str {
    match stage {
        9=>"Authorization cancelled. Choose Run once to try again.",
        1 if failed=>"Discord did not complete approval. Approve access in Discord or check the Application ID.",
        1=>"Discord approval timed out. Keep Phoenix open and approve access, then retry.",
        2=>"Discord could not exchange the authorization code. Check Public Client and the desktop redirect in the Developer Portal.",
        3=>"The SDK could not use Discord authorization. Reopen Phoenix and retry.",
        4=>"Discord did not connect after authorization. Check the network and retry.",
        _=>"Discord sign-in did not finish. Open Discord through Sunbird and retry.",
    }
}
fn begin(
    api: &Api,
    (paths, p): (&Paths, &Profile),
    mode: Mode,
    stop: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Stage),
    rotation: &mut Rotation,
    gate: &Gate,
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
        let grant = storage::read_grant(paths, p)
            .map_err(|_| Fault::stop(Issue::Unreadable))?
            .ok_or_else(|| Fault::stop(Issue::Missing))?;
        let expected = expected.ok_or_else(|| Fault::stop(Issue::Missing))?;
        if !gate.wait_to_start(stop) {
            return Ok(None);
        }
        if unsafe { (api.resume)(p.app_id, expected, grant.as_ptr(), grant.len() as u32) } != 1 {
            return Err(Fault::stop(Issue::Unreadable).into());
        }
    } else {
        if !gate.wait_to_start(stop) {
            return Ok(None);
        }
        progress(Stage::Approve);
        if !gate.wait_to_start(stop) {
            return Ok(None);
        }
        if unsafe { (api.start)(p.app_id, expected.unwrap_or(0)) } != 1 {
            bail!("Could not start Discord authorization.")
        }
    }
    // Three saved attempts plus backoff fit within the interactive IPC deadline.
    let deadline = Instant::now() + Duration::from_secs(if saved { 38 } else { 180 });
    let mut last = -1;
    let mut first_ready = None::<Instant>;
    loop {
        if stop() {
            if saved {
                rotation.finish_in_flight(api, (paths, p), gate)?;
            }
            return Ok(None);
        }
        let current = rotation.poll(api, saved.then_some((paths, p)))?;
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
                return Err(Fault::stop(Issue::Mismatch).into());
            }
            if since.elapsed() >= Duration::from_secs(8) {
                if saved {
                    return Err(Fault::retry(Issue::Connection, Duration::ZERO).into());
                }
                bail!("Discord did not provide a verified account. Reopen Phoenix and retry.")
            }
        }
        if current == FAILED || current == 9 || Instant::now() >= deadline {
            if saved {
                return Err(saved_sdk_fault(api, current != FAILED && current != 9));
            }
            bail!(phase_error(
                unsafe { (api.handshake_stage)() },
                current == FAILED,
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
    verified(Some(id), unsafe { (api.user_id)() })?
        .ok_or_else(|| Fault::stop(Issue::Connection))?;
    let blob = encrypted(api)?;
    storage::persist_grant(paths, prior, id, &blob, stop)
}
fn encrypted(api: &Api) -> Result<Zeroizing<Vec<u8>>> {
    let mut blob = Zeroizing::new(vec![0u8; storage::MAX_GRANT]);
    let len = unsafe { (api.save_blob)(blob.as_mut_ptr(), blob.len() as u32) };
    if len <= 0 || len as usize > blob.len() {
        return Err(Fault::stop(Issue::Save).into());
    }
    blob.truncate(len as usize);
    Ok(blob)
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
// The C bridge delivers status writes only for its previously bound identity. Recheck
// the socket epoch as well: reconnecting to the same account does not revive a lease.
fn observe_connection(api: &Api, epoch: &mut u32, lease: &mut Lease) {
    let next = unsafe { (api.epoch)() };
    if next != *epoch {
        lease.disconnected();
        *epoch = next;
    }
    match status(unsafe { (api.observed)() }) {
        Some(current) => lease.observe(current),
        None => lease.disconnected(),
    }
}
fn still_bound(api: &Api, id: u64, epoch: u32) -> bool {
    unsafe { (api.epoch)() == epoch && id != 0 && (api.user_id)() == id }
}
fn settle(
    api: &Api,
    id: u64,
    epoch: u32,
    want: Status,
    until: Instant,
    allowed: &dyn Fn() -> bool,
) -> bool {
    while Instant::now() < until && allowed() {
        if unsafe { (api.poll)() } != READY || !still_bound(api, id, epoch) {
            break;
        }
        let flag = unsafe { (api.write_state)() };
        if flag == 2 && status(unsafe { (api.current)() }) == Some(want) {
            return true;
        }
        if flag == 3 {
            break;
        }
        std::thread::sleep(
            Duration::from_millis(32).min(until.saturating_duration_since(Instant::now())),
        );
    }
    false
}
fn restore_owned(
    api: &Api,
    id: u64,
    epoch: u32,
    lease: &mut Lease,
    until: Instant,
    allowed: &dyn Fn() -> bool,
) -> bool {
    if Instant::now() >= until
        || !allowed()
        || unsafe { (api.poll)() } != READY
        || !still_bound(api, id, epoch)
        || unsafe { (api.write_state)() } != 2
    {
        return false;
    }
    let Some(now) = status(unsafe { (api.current)() }) else {
        return false;
    };
    let Some(prior) = lease.restore(now) else {
        return false;
    };
    // ma_apply also compare-checks the expected current status and bound identity.
    if Instant::now() >= until || !allowed() || unsafe { (api.apply)(code(prior), code(now)) } != 1
    {
        return false;
    }
    if settle(api, id, epoch, prior, until, allowed) {
        lease.restored(prior);
        true
    } else {
        false
    }
}

struct Link<'a> {
    paths: &'a Paths,
    profile: &'a Profile,
    api: &'a Api,
    sample: &'a dyn Fn() -> (Option<bool>, Option<u32>),
    id: u64,
    remember: bool,
    stop: &'a dyn Fn() -> bool,
    accept: &'a mut dyn FnMut() -> Result<()>,
    ready: &'a mut dyn FnMut(bool) -> Result<()>,
    live: &'a mut dyn FnMut(bool),
    rotation: &'a mut Rotation,
    handed_off: &'a mut bool,
    ready_since: Option<Instant>,
    gate: &'a Gate,
    lease: &'a mut Lease,
}
impl Link<'_> {
    fn watch(&mut self, monitor: &mut Monitor<'_>) -> Result<bool> {
        let api = self.api;
        let start = Instant::now();
        let mut next_pump = start;
        let mut pending = None;
        let lease = &mut *self.lease;
        let mut epoch = unsafe { (api.epoch)() };
        let mut revision = -1;
        let mut next_refresh = None;
        let mut refreshing = None::<Instant>;
        let mut announced = false;
        let mut was_ready = false;
        let mut identity_unavailable = None::<Instant>;
        let mut bound = self.profile.clone();
        let mut outcome = (|| {
            while !(self.stop)() {
                let now = Instant::now();
                let old_signal = monitor.signal;
                monitor.read(now);
                if self.gate.running()
                    && !monitor.signal.live
                    && now.saturating_duration_since(monitor.last_live) > Duration::from_secs(6)
                {
                    break;
                }
                let pumped = now >= next_pump;
                if pumped {
                    next_pump = now + PUMP;
                    let save_to =
                        (self.remember && *self.handed_off).then_some((self.paths, &bound));
                    let phase = self.rotation.poll(api, save_to)?;
                    observe_connection(api, &mut epoch, lease);
                    if phase == FAILED
                        || refreshing
                            .is_some_and(|when| now.duration_since(when) > Duration::from_secs(60))
                    {
                        return Err(saved_sdk_fault(api, phase != FAILED));
                    }
                    if phase != READY && was_ready {
                        (self.live)(false);
                        was_ready = false;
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
                                return Err(Fault::retry(Issue::Connection, Duration::ZERO).into());
                            }
                            monitor.wait(next_pump);
                            continue;
                        }
                        identity_unavailable = None;
                        refreshing = None;
                        let current = unsafe { (api.current)() };
                        if current == -2 {
                            return Err(Fault::stop(Issue::Mismatch).into());
                        }
                        if current >= 0 && (announced || monitor.signal.live) {
                            if !announced && !*self.handed_off {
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
                                    if self.rotation.0 < rev {
                                        if !persist(api, self.paths, &bound, self.id, self.stop)? {
                                            break;
                                        }
                                        self.rotation.0 = rev;
                                        bound.user_id = Some(self.id);
                                    }
                                }
                            }
                            if !announced && !(self.stop)() {
                                if !*self.handed_off {
                                    (self.ready)(self.remember)?;
                                    *self.handed_off = true;
                                }
                                self.ready_since = Some(now);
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
                        return Err(Fault::stop(Issue::Mismatch).into());
                    }
                    if let Some((target, deadline)) = pending {
                        let flag = unsafe { (api.write_state)() };
                        let observed = status(current);
                        let ok = flag == 2 && observed == Some(target);
                        if (ok || flag == 3 || now >= deadline) && !self.gate.ending() {
                            lease.acknowledge(ok, observed);
                            pending = None;
                        }
                    } else if self.gate.running()
                        && next_refresh.is_some_and(|when| now >= when)
                        && refreshing.is_none()
                    {
                        if unsafe { (api.refresh)() } == 1 {
                            refreshing = Some(now);
                            next_refresh = None;
                        } else {
                            next_refresh = Some(now + Duration::from_secs(1));
                        }
                    } else if self.gate.running() && monitor.signal.live {
                        if let Some(current) = status(current) {
                            let (off, age) = (self.sample)();
                            let wish = policy::plan(self.profile, off, age, monitor.signal.playing);
                            if let Some(write) = lease.wish(
                                wish,
                                current,
                                now.duration_since(start).as_millis() as u64,
                            ) {
                                if !self.gate.running() || (self.stop)() {
                                    lease.not_sent();
                                } else if unsafe { (api.apply)(code(write.to), code(write.from)) }
                                    == 1
                                {
                                    pending = Some((write.to, now + Duration::from_secs(8)));
                                } else {
                                    lease.acknowledge(false, Some(current));
                                }
                            }
                        }
                    }
                }
                monitor.wait(next_pump);
            }
            Ok(announced)
        })();
        let refreshing_on_exit = refreshing.is_some();
        if outcome.is_ok() && self.remember && *self.handed_off && refreshing_on_exit {
            if let Err(error) = self
                .rotation
                .finish_in_flight(api, (self.paths, &bound), self.gate)
            {
                outcome = Err(error);
            }
        }
        // On ordinary Stop keep the existing callback-drain behavior, but abort that
        // longer path immediately if Windows begins an end-session query.
        if outcome.is_ok() && announced && !refreshing_on_exit && self.gate.running() {
            if let Some((target, _)) = pending {
                let allowed = || self.gate.running();
                let ok = settle(
                    api,
                    self.id,
                    epoch,
                    target,
                    Instant::now() + Duration::from_secs(4),
                    &allowed,
                );
                if self.gate.running() {
                    lease.acknowledge(ok, status(unsafe { (api.current)() }));
                    pending = None;
                }
            }
        }
        if outcome.is_ok() && announced && !refreshing_on_exit && pending.is_none() {
            if self.gate.ending() {
                if let Some(end) = self.gate.deadline() {
                    let _ = restore_owned(api, self.id, epoch, lease, end, &|| self.gate.ending());
                }
            } else if self.gate.running() {
                let _ = restore_owned(
                    api,
                    self.id,
                    epoch,
                    lease,
                    Instant::now() + Duration::from_secs(6),
                    &|| self.gate.running(),
                );
            }
        }
        if self.gate.ending() {
            self.gate.acknowledge();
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
    if matches!(mode, Mode::Background | Mode::Linked)
        && !storage::has_grant(paths, &profile).map_err(|_| Fault::stop(Issue::Unreadable))?
    {
        return Err(Fault::stop(Issue::Missing).into());
    }
    let window = Window::open()?;
    let gate = &*window.gate;
    let stopped = || stop() || gate.ending();
    let stop: &dyn Fn() -> bool = &stopped;
    let mut lease = Lease::default();
    let mut monitor = Monitor::new(&paths.marker)?;
    progress(Stage::Waiting);
    if !monitor.wait_ready(stop, !background)? {
        return Ok(());
    }
    if !gate.wait_to_start(stop) {
        return Ok(());
    }
    let embedded = runtime::materialize(paths)?;
    let native = Native::open(&embedded.bridge, &embedded.sdk).map_err(|e| anyhow!(e))?;
    // On early exit with no verified Link, release the end-session receiver ahead of SDK teardown.
    struct Finished<'a>(&'a Gate);
    impl Drop for Finished<'_> {
        fn drop(&mut self) {
            self.0.acknowledge();
        }
    }
    let _finished = Finished(gate);
    let mut launch = mode;
    let mut handed_off = false;
    let mut attempt = 0;
    loop {
        if !gate.wait_to_start(stop) {
            return Ok(());
        }
        let mut rotation = Rotation::default();
        let outcome = match begin(
            &native.api,
            (paths, &profile),
            launch,
            stop,
            progress,
            &mut rotation,
            gate,
        ) {
            Ok(Some(id)) => {
                let mut link = Link {
                    paths,
                    profile: &profile,
                    api: &native.api,
                    sample: &|| native.sample(),
                    id,
                    remember,
                    stop,
                    accept,
                    ready,
                    live,
                    rotation: &mut rotation,
                    handed_off: &mut handed_off,
                    ready_since: None,
                    gate,
                    lease: &mut lease,
                };
                let result = link.watch(&mut monitor);
                if link
                    .ready_since
                    .is_some_and(|ready| ready.elapsed() >= Duration::from_secs(90))
                {
                    attempt = 0;
                }
                result
            }
            Ok(None) => return Ok(()),
            Err(error) => Err(error),
        };
        lease.disconnected();
        if gate.ending() {
            gate.acknowledge();
            return outcome.map(|_| ());
        }
        unsafe {
            (native.api.stop)();
        }
        if stop() {
            return outcome.map(|_| ());
        }
        let can_resume =
            remember && (handed_off || matches!(launch, Mode::Background | Mode::Linked));
        match outcome {
            Ok(announced) => {
                if !(background || (announced && can_resume)) {
                    return Ok(());
                }
            }
            Err(error) => {
                let delay = if can_resume {
                    error
                        .downcast_ref::<Fault>()
                        .and_then(|fault| retry_delay(fault, attempt))
                } else {
                    None
                };
                let Some(delay) = delay else {
                    return Err(error);
                };
                attempt += 1;
                progress(Stage::Retry);
                let until = Instant::now() + delay;
                while !stop() && Instant::now() < until {
                    std::thread::sleep(until.saturating_duration_since(Instant::now()).min(PUMP));
                }
                if stop() {
                    return Ok(());
                }
            }
        }
        if !gate.wait_to_start(stop) {
            return Ok(());
        }
        if unsafe { (native.api.reset)() } != 1 {
            bail!("Discord could not reset the local connection. Restart MyActivity.")
        }
        profile = storage::load(paths)?;
        launch = if background {
            Mode::Background
        } else {
            Mode::Linked
        };
        monitor = Monitor::new(&paths.marker)?;
        // Don't restart an unbounded interactive wait before handing the menu off.
        if !monitor.wait_ready(stop, !background && !handed_off)? {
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
    fn rotation_is_saved_even_when_connect_fails_in_the_same_pump() {
        unsafe extern "C" fn failed() -> i32 {
            FAILED
        }
        unsafe extern "C" fn one() -> i32 {
            1
        }
        unsafe extern "C" fn zero() -> i32 {
            0
        }
        unsafe extern "C" fn no_user() -> u64 {
            0
        }
        unsafe extern "C" fn bind(_: u64) -> i32 {
            panic!("no identity approved")
        }
        unsafe extern "C" fn start(_: u64, _: u64) -> i32 {
            panic!("no OAuth window")
        }
        unsafe extern "C" fn resume(_: u64, _: u64, _: *const u8, _: u32) -> i32 {
            0
        }
        unsafe extern "C" fn apply(_: i32, _: i32) -> i32 {
            panic!("no presence write")
        }
        unsafe extern "C" fn no_op() {}
        unsafe extern "C" fn save(out: *mut u8, cap: u32) -> i32 {
            let fixture = b"rotated fixture blob";
            if cap < fixture.len() as u32 {
                return 0;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(fixture.as_ptr(), out, fixture.len());
            }
            fixture.len() as i32
        }
        let api = Api {
            poll: failed,
            start,
            resume,
            user_id: no_user,
            bind_user: bind,
            save_blob: save,
            revision: one,
            expiry: zero,
            refresh: zero,
            reset: zero,
            current: zero,
            observed: zero,
            epoch: {
                unsafe extern "C" fn epoch() -> u32 {
                    0
                }
                epoch
            },
            apply,
            write_state: zero,
            handshake_stage: zero,
            failure_kind: zero,
            retry_after_ms: zero,
            rotated: one,
            stop: no_op,
        };
        storage::tests::with_bound_test_profile(|paths, profile| {
            let mut rotation = Rotation::default();
            let phase = rotation.poll(&api, None).unwrap();
            assert_eq!(phase, FAILED);
            assert_eq!(
                storage::read_grant(paths, profile)
                    .unwrap()
                    .unwrap()
                    .as_slice(),
                b"old fixture blob"
            );
            let phase = rotation.poll(&api, Some((paths, profile))).unwrap();
            assert_eq!(phase, FAILED);
            assert_eq!(
                storage::read_grant(paths, profile)
                    .unwrap()
                    .unwrap()
                    .as_slice(),
                b"rotated fixture blob"
            );
            assert_eq!(rotation.0, 1);
            assert_eq!(storage::load(paths).unwrap().user_id, profile.user_id);
        });
    }
    #[test]
    fn retry_is_bounded_and_only_for_safe_failures() {
        let invalid = sdk_fault(2, REFRESHING, 0, false);
        assert_eq!(invalid.issue, Issue::Rejected);
        assert_eq!(retry_delay(&invalid, 0), None);
        let ambiguous = sdk_fault(1, REFRESHING, 0, true);
        assert_eq!(ambiguous.issue, Issue::Uncertain);
        assert_eq!(retry_delay(&ambiguous, 0), None);
        let network = sdk_fault(1, REFRESHING, 0, false);
        assert_eq!(retry_delay(&network, 0), Some(Duration::from_secs(2)));
        assert_eq!(retry_delay(&network, 1), Some(Duration::from_secs(6)));
        assert_eq!(retry_delay(&network, 2), None);
        let wait = sdk_fault(4, REFRESHING, 9620, false);
        assert_eq!(wait.issue, Issue::RateLimited);
        assert_eq!(retry_delay(&wait, 0), Some(Duration::from_millis(9620)));
        assert_eq!(
            retry_delay(&sdk_fault(4, REFRESHING, 30001, false), 0),
            None
        );
    }
    #[test]
    fn refresh_and_cancel_feedback() {
        assert_eq!(refresh_after(0), Duration::from_secs(1575));
        assert_eq!(refresh_after(4), Duration::from_secs(15));
        assert!(phase_error(9, true).contains("cancelled"));
    }
    mod shutdown {
        use super::*;
        use crate::policy::{Intent, Rule};
        use std::cell::Cell;
        #[derive(Clone, Copy)]
        struct Mock {
            phase: i32,
            user: u64,
            epoch: u32,
            now: i32,
            write: i32,
            calls: usize,
            confirm: bool,
        }
        impl Default for Mock {
            fn default() -> Self {
                Self {
                    phase: READY,
                    user: 42,
                    epoch: 3,
                    now: code(Status::Dnd),
                    write: 2,
                    calls: 0,
                    confirm: true,
                }
            }
        }
        thread_local! { static STATE: Cell<Mock> = Cell::new(Mock::default()); }
        fn api() -> Api {
            unsafe extern "C" fn poll() -> i32 {
                STATE.with(|s| s.get().phase)
            }
            unsafe extern "C" fn current() -> i32 {
                STATE.with(|s| s.get().now)
            }
            unsafe extern "C" fn result() -> i32 {
                STATE.with(|s| s.get().write)
            }
            unsafe extern "C" fn user() -> u64 {
                STATE.with(|s| s.get().user)
            }
            unsafe extern "C" fn epoch() -> u32 {
                STATE.with(|s| s.get().epoch)
            }
            unsafe extern "C" fn apply(to: i32, from: i32) -> i32 {
                STATE.with(|s| {
                    let mut m = s.get();
                    if m.now != from {
                        return 0;
                    }
                    m.calls += 1;
                    m.write = if m.confirm {
                        m.now = to;
                        2
                    } else {
                        1
                    };
                    s.set(m);
                    1
                })
            }
            unsafe extern "C" fn no() -> i32 {
                0
            }
            unsafe extern "C" fn bind(_: u64) -> i32 {
                0
            }
            unsafe extern "C" fn start(_: u64, _: u64) -> i32 {
                0
            }
            unsafe extern "C" fn resume(_: u64, _: u64, _: *const u8, _: u32) -> i32 {
                0
            }
            unsafe extern "C" fn save(_: *mut u8, _: u32) -> i32 {
                0
            }
            unsafe extern "C" fn stop() {}
            Api {
                poll,
                user_id: user,
                epoch,
                observed: current,
                current,
                apply,
                write_state: result,
                start,
                resume,
                bind_user: bind,
                save_blob: save,
                revision: no,
                expiry: no,
                refresh: no,
                reset: no,
                handshake_stage: no,
                failure_kind: no,
                retry_after_ms: no,
                rotated: no,
                stop,
            }
        }
        const GAME: Option<Intent> = Some(Intent {
            rule: Rule::Game,
            target: Some(Status::Dnd),
        });
        fn lease(ack: bool) -> Lease {
            let mut l = Lease::default();
            l.wish(GAME, Status::Online, 0).unwrap();
            if ack {
                l.acknowledge(true, Some(Status::Dnd));
            }
            l
        }
        fn run(mock: Mock, mut l: Lease, allowed: bool, expired: bool) -> (bool, usize) {
            STATE.with(|s| s.set(mock));
            let gate = Gate::new(Duration::from_millis(100));
            gate.confirm();
            let end = if expired {
                Instant::now()
            } else {
                gate.deadline().unwrap()
            };
            let ok = restore_owned(&api(), 42, 3, &mut l, end, &|| allowed && gate.ending());
            (ok, STATE.with(|s| s.get().calls))
        }
        #[test]
        fn hidden_window_drives_the_live_worker_loop_through_confirmed_game_and_restore() {
            // Real worker logic and Win32 receiver, but no real SDK client, account or game.
            let window = Window::open().unwrap();
            let simulate = window.simulated_shutdown();
            let (tx, rx) = std::sync::mpsc::channel();
            let sender = std::thread::spawn(move || {
                rx.recv_timeout(Duration::from_secs(3))
                    .expect("confirmed automated game status");
                simulate();
            });
            let now = Instant::now();
            let stop = || window.gate.ending() || now.elapsed() > Duration::from_secs(4);
            let root = std::path::Path::new("unused-test-directory");
            let paths = Paths::for_roots(root, root);
            let profile = Profile::default();
            let mut monitor = Monitor {
                path: &paths.marker,
                since: clock(),
                watcher: None,
                probe: None,
                fallback: now + Duration::from_secs(30),
                last_live: now,
                signal: Signal {
                    live: true,
                    playing: Some(true),
                },
                retried: false,
            };
            let mut lease = Lease::default();
            STATE.with(|s| {
                s.set(Mock {
                    now: code(Status::Online),
                    write: 0,
                    ..Mock::default()
                })
            });
            let sample = || {
                // Rule evaluation resumes only AFTER the worker has acknowledged its first write.
                if STATE.with(|s| s.get().calls == 1) {
                    let _ = tx.send(());
                }
                (Some(false), Some(0))
            };
            let mut rotation = Rotation::default();
            let mut handoff = false;
            let mut link = Link {
                paths: &paths,
                profile: &profile,
                api: &api(),
                sample: &sample,
                id: 42,
                remember: false,
                stop: &stop,
                accept: &mut || Ok(()),
                ready: &mut |_| Ok(()),
                live: &mut |_| {},
                rotation: &mut rotation,
                handed_off: &mut handoff,
                ready_since: None,
                gate: &window.gate,
                lease: &mut lease,
            };
            assert!(link.watch(&mut monitor).unwrap());
            sender.join().unwrap();
            assert!(window.gate.ending());
            assert_eq!(
                STATE.with(|s| (s.get().calls, s.get().now)),
                (2, code(Status::Online))
            );
            // A successful undo on an ordinary clean close must not leave the next connection paused.
            lease.disconnected();
            assert!(lease.wish(GAME, Status::Online, 9000).is_some());
        }
        #[test]
        fn confirmed_ready_owned_status_writes_original_exactly_once() {
            assert_eq!(run(Mock::default(), lease(true), true, false), (true, 1));
            assert_eq!(STATE.with(|s| s.get().now), code(Status::Online));
        }
        #[test]
        fn shutdown_refuses_unowned_pending_failed_stale_or_overridden_status() {
            let original = Mock::default();
            for state in [
                Mock {
                    user: 0,
                    ..original
                },
                Mock {
                    user: 41,
                    ..original
                },
                Mock {
                    epoch: 4,
                    ..original
                },
                Mock {
                    phase: FAILED,
                    ..original
                },
                Mock {
                    phase: REFRESHING,
                    ..original
                },
                Mock {
                    now: code(Status::Invisible),
                    ..original
                },
                Mock {
                    now: -2,
                    ..original
                },
                Mock {
                    write: 1,
                    ..original
                },
                Mock {
                    write: 3,
                    ..original
                },
            ] {
                assert_eq!(run(state, lease(true), true, false), (false, 0));
            }
            assert_eq!(run(original, lease(false), true, false), (false, 0));
            assert_eq!(run(original, Lease::default(), true, false), (false, 0));
            assert_eq!(run(original, lease(true), true, true), (false, 0));
            assert_eq!(run(original, lease(true), false, false), (false, 0));
            let mut l = lease(true);
            l.observe(Status::Idle);
            assert_eq!(run(original, l, true, false), (false, 0));
        }
        #[test]
        fn disconnect_and_reconnect_in_one_sdk_pump_loses_lease() {
            let mut l = lease(true);
            let mut epoch = 3;
            STATE.with(|s| {
                s.set(Mock {
                    epoch: 4,
                    ..Mock::default()
                })
            });
            observe_connection(&api(), &mut epoch, &mut l);
            assert_eq!(epoch, 4);
            assert_eq!(l.restore(Status::Dnd), None);
            assert!(l.wish(GAME, Status::Online, 9000).is_none());
        }
        #[test]
        fn no_callback_never_starts_another_write_or_retries_after_deadline() {
            let t = Instant::now();
            assert_eq!(
                run(
                    Mock {
                        confirm: false,
                        ..Mock::default()
                    },
                    lease(true),
                    true,
                    false
                ),
                (false, 1)
            );
            assert!(t.elapsed() < Duration::from_secs(2));
        }
    }
}
