/* This Source Code Form is subject to the Mozilla Public License, v. 2.0.
 * If a copy of the MPL was not distributed with this file, You can obtain
 * one at https://mozilla.org/MPL/2.0/. */
use anyhow::Result;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn parse_id(value: &str) -> Option<u64> {
    let v = value.as_bytes();
    if !(17..=20).contains(&v.len()) || v[0] == b'0' || !v.iter().all(u8::is_ascii_digit) {
        return None;
    }
    value.parse().ok()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Online,
    Idle,
    Dnd,
    Invisible,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Profile {
    pub app_id: u64,
    pub user_id: Option<u64>,
    pub minutes: u16,
    pub game: Option<Status>,
    pub display_off: Option<Status>,
    pub inactivity: Option<Status>,
    pub active: Option<Status>,
}
impl Default for Profile {
    fn default() -> Self {
        Self {
            app_id: 0, // A public build never ships an Application ID.
            user_id: None,
            minutes: 15,
            game: Some(Status::Dnd),
            display_off: Some(Status::Idle),
            inactivity: Some(Status::Idle),
            active: None,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Install {
    Ready,
    Missing,
    Conflict,
    Unavailable,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Running {
    Stopped,
    Waiting,
    Ready,
    Stopping,
    Other,
}
pub struct Home {
    pub first_run: bool,
    pub profile: Profile,
    pub has_grant: bool,
    pub plugin: Install,
    pub startup: Install,
    pub worker: Running,
    pub issue: Option<crate::issue::Issue>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Temporary,
    Connect,
    Relink,
    Linked,
    Background,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Waiting,
    Approve,
    Exchange,
    Refresh,
    Retry,
    Connect,
    Ready,
}
impl Stage {
    pub fn text(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting for Phoenix and Game Signal.",
            Self::Approve => "Approve the connection in Discord.",
            Self::Exchange => "Finishing Discord sign-in.",
            Self::Refresh => "Checking saved Discord access.",
            Self::Retry => "Temporary connection error. Retrying shortly.",
            Self::Connect => "Connecting to Discord.",
            Self::Ready => "Discord is ready.",
        }
    }
}
pub struct SessionReady {
    pub persisted: bool,
}
pub trait Backend {
    fn locale(&mut self) -> Result<crate::i18n::Lang>;
    fn set_locale(&mut self, lang: crate::i18n::Lang) -> Result<()>;
    fn home(&mut self) -> Result<Home>;
    fn save_settings(&mut self, profile: &Profile) -> Result<()>;
    fn dismiss_welcome(&mut self) -> Result<()>;
    fn install_plugin(&mut self) -> Result<()>;
    fn stop_worker(&mut self) -> Result<()>;
    fn phoenix_ready(&mut self) -> Result<bool>;
    fn launch(
        &mut self,
        mode: Mode,
        progress: &mut dyn FnMut(Stage) -> bool,
    ) -> Result<SessionReady>;
    fn startup(&mut self, enable: bool) -> Result<bool>;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_snowflake_bounds() {
        assert_eq!(
            parse_id("100000000000000001"),
            Some(100_000_000_000_000_001)
        );
        assert_eq!(parse_id("18446744073709551615"), Some(u64::MAX));
        for x in [
            "",
            " 100000000000000001",
            "01844674407370955161",
            "18446744073709551616",
            "1.582743e18",
        ] {
            assert_eq!(parse_id(x), None);
        }
    }
}
