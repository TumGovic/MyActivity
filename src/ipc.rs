/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
// Private inherited anonymous pipes. Only mode, consent/acceptance, and
// coarse progress go over the pipe; never a token, profile or user ID.
use crate::control::{Control, Scope};
use crate::issue::{Fault, Issue};
use crate::model::{Mode, SessionReady, Stage};
use crate::storage::{self, Paths};
use crate::worker;
use anyhow::{anyhow, bail, Result};
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const WAIT: Duration = Duration::from_secs(255);
const ACCEPT_WAIT: Duration = Duration::from_secs(12);

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Temporary => "temporary",
        Mode::Connect => "connect",
        Mode::Relink => "relink",
        Mode::Linked => "linked",
        Mode::Background => "background",
    }
}
fn parse_mode(s: &str) -> Option<Mode> {
    Some(match s {
        "temporary" => Mode::Temporary,
        "connect" => Mode::Connect,
        "relink" => Mode::Relink,
        "linked" => Mode::Linked,
        _ => return None,
    })
}
fn stage_name(s: Stage) -> &'static str {
    match s {
        Stage::Waiting => "waiting",
        Stage::Approve => "approval",
        Stage::Exchange => "exchange",
        Stage::Refresh => "refresh",
        Stage::Retry => "retry",
        Stage::Connect => "connect",
        Stage::Ready => "ready",
    }
}
fn parse_stage(s: &str) -> Option<Stage> {
    Some(match s {
        "waiting" => Stage::Waiting,
        "approval" => Stage::Approve,
        "exchange" => Stage::Exchange,
        "refresh" => Stage::Refresh,
        "retry" => Stage::Retry,
        "connect" => Stage::Connect,
        "ready" => Stage::Ready,
        _ => return None,
    })
}
fn line(reader: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut value = String::new();
    if reader.take(512).read_line(&mut value)? == 0 {
        return Ok(None);
    }
    if value.len() >= 512 || !value.ends_with('\n') {
        return Err(io::Error::other("Incomplete worker message"));
    }
    value.truncate(value.trim_end_matches(['\r', '\n']).len());
    Ok(Some(value))
}
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .scan(0usize, |count, c| {
            *count += c.len_utf8();
            (*count <= 240).then_some(c)
        })
        .collect()
}
#[derive(Debug)]
enum Message {
    Stage(Stage),
    Permit,
    Ready(bool),
    Fault(Issue),
    Error(String),
}
fn parse_message(s: &str) -> Option<Message> {
    if s == "permit" {
        return Some(Message::Permit);
    }
    if s == "online 1" {
        return Some(Message::Ready(true));
    }
    if s == "online 0" {
        return Some(Message::Ready(false));
    }
    if let Some(name) = s.strip_prefix("stage ") {
        return parse_stage(name).map(Message::Stage);
    }
    if let Some(code) = s.strip_prefix("fault ") {
        return Issue::parse(code).map(Message::Fault);
    }
    s.strip_prefix("error ").map(|e| Message::Error(clean(e)))
}
fn send(w: &mut impl Write, s: &str) -> io::Result<()> {
    writeln!(w, "{s}")?;
    w.flush()
}
pub fn launch(
    exe: &Path,
    mode: Mode,
    progress: &mut dyn FnMut(Stage) -> bool,
) -> Result<SessionReady> {
    if mode == Mode::Background {
        bail!("Windows Startup uses a separate background entry point.")
    }
    let mut child = Command::new(exe)
        .arg("--internal-worker")
        .current_dir(
            exe.parent()
                .ok_or_else(|| anyhow!("The MyActivity executable path is not available."))?,
        )
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| anyhow!("Windows could not start the MyActivity helper."))?;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("The MyActivity helper could not receive controls."))?;
    let mut output = BufReader::new(
        child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("The MyActivity helper could not report progress."))?,
    );
    let (to_main, status) = mpsc::sync_channel(16);
    thread::spawn(move || {
        while let Ok(Some(message)) = line(&mut output) {
            let Some(message) = parse_message(&message) else {
                break;
            };
            let end = matches!(
                message,
                Message::Ready(_) | Message::Fault(_) | Message::Error(_)
            );
            if to_main.send(message).is_err() || end {
                break;
            }
        }
    });
    let outcome = (|| {
        send(&mut input, mode_name(mode))
            .map_err(|_| anyhow!("The MyActivity helper did not start."))?;
        let deadline = Instant::now() + WAIT;
        let mut current = Stage::Waiting;
        let mut accepted = false;
        while Instant::now() < deadline {
            if !progress(current) {
                bail!("Authorization cancelled. Choose Run once to try again.")
            }
            match status.recv_timeout(Duration::from_millis(100)) {
                Ok(Message::Stage(stage)) => current = stage,
                Ok(Message::Permit) if !accepted => {
                    current = Stage::Ready;
                    if !progress(current) {
                        bail!("Authorization cancelled. Choose Run once to try again.")
                    }
                    send(&mut input, "accept").map_err(|_| {
                        anyhow!("The MyActivity helper could not confirm approval.")
                    })?;
                    accepted = true;
                }
                Ok(Message::Ready(persisted)) if accepted => return Ok(SessionReady { persisted }),
                Ok(Message::Fault(issue)) => return Err(Fault::stop(issue).into()),
                Ok(Message::Error(message)) => bail!(
                    "{}",
                    if message.is_empty() {
                        "MyActivity could not start."
                    } else {
                        &message
                    }
                ),
                Ok(_) => bail!("The MyActivity helper did not confirm a verified Discord session."),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if current == Stage::Waiting {
                        bail!("The helper did not see Game Signal. Open Discord through Sunbird and enable MyActivity Game Signal.");
                    }
                    bail!("MyActivity stopped before Discord was ready. Check Phoenix and retry.");
                }
                Err(mpsc::RecvTimeoutError::Timeout) => (),
            }
        }
        bail!("Discord did not finish starting. Open Phoenix and try again.")
    })();
    if outcome.is_err() {
        cancel_and_wait(&mut child, input);
    } else {
        drop(input);
    }
    outcome
}
fn cancel_and_wait(child: &mut Child, mut pipe: ChildStdin) {
    let _ = send(&mut pipe, "cancel");
    drop(pipe);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if child.try_wait().ok().flatten().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            // Kill only our own just-launched child if it refused to exit before handoff.
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
}
#[derive(Default)]
struct Permissions {
    accept: AtomicBool,
    cancel: AtomicBool,
    handed_off: AtomicBool,
}
fn writer(
    out: &mut impl Write,
    mode: Mode,
    paths: &Paths,
    scope: &Scope,
    grant: &Arc<Permissions>,
) -> Result<()> {
    let control = Control::reserve(scope)?;
    let stopped = || grant.cancel.load(Ordering::Acquire) || control.stop();
    let pipe = std::cell::RefCell::new(out);
    let result = worker::run(
        paths,
        mode,
        &stopped,
        &mut |stage| {
            if !grant.handed_off.load(Ordering::Acquire)
                && send(
                    &mut *pipe.borrow_mut(),
                    &format!("stage {}", stage_name(stage)),
                )
                .is_err()
            {
                grant.cancel.store(true, Ordering::Release);
            }
        },
        &mut || {
            if stopped() {
                bail!("Authorization cancelled.")
            }
            send(&mut *pipe.borrow_mut(), "permit").map_err(|_| anyhow!("Setup was closed."))?;
            let limit = Instant::now() + ACCEPT_WAIT;
            while !grant.accept.load(Ordering::Acquire) && !stopped() && Instant::now() < limit {
                thread::sleep(Duration::from_millis(35));
            }
            if stopped() || !grant.accept.load(Ordering::Acquire) {
                bail!("Authorization cancelled.")
            }
            Ok(())
        },
        &mut |saved| {
            if stopped() {
                bail!("Authorization cancelled.")
            }
            control.durable(saved)?;
            control.ready(true)?;
            // Mark relinquishment before writing the last message; parent is
            // allowed to close its pipe the instant it receives this record.
            grant.handed_off.store(true, Ordering::Release);
            if send(
                &mut *pipe.borrow_mut(),
                if saved { "online 1" } else { "online 0" },
            )
            .is_err()
            {
                grant.handed_off.store(false, Ordering::Release);
                bail!("Setup was closed.");
            }
            Ok(())
        },
        &mut |live| {
            let _ = control.ready(live);
        },
    );
    let detached = grant.handed_off.load(Ordering::Acquire);
    if mode != Mode::Temporary && (detached || mode == Mode::Linked) {
        remember_result(paths, scope, &result);
    }
    result
}
pub fn child(paths: &Paths, scope: &Scope) -> Result<()> {
    if io::stdin().is_terminal() || io::stdout().is_terminal() {
        bail!("This command is reserved for the interactive menu.")
    }
    let mut input = BufReader::new(io::stdin());
    let Some(mode) = line(&mut input)?.and_then(|s| parse_mode(&s)) else {
        return Ok(());
    };
    let mut out = io::stdout().lock();
    let grant = Arc::new(Permissions::default());
    let listener = Arc::clone(&grant);
    thread::spawn(move || {
        while let Ok(Some(data)) = line(&mut input) {
            match data.as_str() {
                "accept" => listener.accept.store(true, Ordering::Release),
                "cancel" => {
                    listener.cancel.store(true, Ordering::Release);
                    return;
                }
                _ => break,
            }
        }
        if !listener.handed_off.load(Ordering::Acquire) {
            listener.cancel.store(true, Ordering::Release);
        }
    });
    let result = writer(&mut out, mode, paths, scope, &grant);
    if !grant.handed_off.load(Ordering::Acquire) && !grant.cancel.load(Ordering::Acquire) {
        if let Err(e) = &result {
            let message = if let Some(issue) = Fault::issue_in(e) {
                format!("fault {}", issue.code())
            } else {
                format!("error {}", clean(&e.to_string()))
            };
            let _ = send(&mut out, &message);
        }
    }
    result
}
fn remember_result(paths: &Paths, scope: &Scope, result: &Result<()>) {
    storage::set_worker_issue(
        paths,
        scope,
        result
            .as_ref()
            .err()
            .map(|error| Fault::issue_in(error).unwrap_or(Issue::Other)),
    );
}

pub fn background(paths: &Paths, scope: &Scope) -> Result<()> {
    let access = (|| {
        let profile = storage::load(paths)?;
        storage::has_grant(paths, &profile).map_err(|_| Fault::stop(Issue::Unreadable).into())
    })();
    if !matches!(access, Ok(true)) {
        // No saved access: never open OAuth at Windows sign-in. Also leave
        // the live helper's result alone if this is a duplicate invocation.
        if scope.state().ok() == Some(crate::model::Running::Stopped) {
            let issue = access
                .as_ref()
                .err()
                .and_then(Fault::issue_in)
                .unwrap_or_else(|| {
                    if access.is_ok() {
                        Issue::Missing
                    } else {
                        Issue::Other
                    }
                });
            storage::set_worker_issue(paths, scope, Some(issue));
        }
        return access.map(|_| ());
    }
    let control = Control::reserve(scope)?;
    storage::set_worker_issue(paths, scope, Some(Issue::Interrupted));
    let result = worker::run(
        paths,
        Mode::Background,
        &|| control.stop(),
        &mut |_| {},
        &mut || Ok(()),
        &mut |persisted| {
            control.durable(persisted)?;
            control.ready(true)
        },
        &mut |live| {
            let _ = control.ready(live);
        },
    );
    remember_result(paths, scope, &result);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_fixed_mode_stage_and_readiness_go_over_pipe() {
        assert_eq!(parse_mode("temporary"), Some(Mode::Temporary));
        assert_eq!(parse_mode("background"), None);
        assert!(parse_message("stage approval").is_some());
        assert!(matches!(
            parse_message("online 1"),
            Some(Message::Ready(true))
        ));
        assert!(parse_message("online 42").is_none());
        assert!(matches!(
            parse_message("fault rejected"),
            Some(Message::Fault(Issue::Rejected))
        ));
        assert!(parse_message("fault rejected secret").is_none());
        assert!(matches!(
            parse_message("stage retry"),
            Some(Message::Stage(Stage::Retry))
        ));
        assert!(parse_message("permit\nother").is_none());
        assert_eq!(clean("release\n\r\u{1b}"), "release");
        assert!(line(&mut BufReader::new("x".repeat(513).as_bytes())).is_err());
    }
}
