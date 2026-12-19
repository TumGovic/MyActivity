/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use crate::i18n::Lang;
use std::{fmt, time::Duration};

/// The only failure data saved locally or sent as a typed IPC message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Issue {
    Missing,
    Unreadable,
    Rejected,
    Mismatch,
    Connection,
    RateLimited,
    Uncertain,
    Save,
    Other,
    Interrupted,
}
impl Issue {
    const ALL: [Self; 10] = [
        Self::Missing,
        Self::Unreadable,
        Self::Rejected,
        Self::Mismatch,
        Self::Connection,
        Self::RateLimited,
        Self::Uncertain,
        Self::Save,
        Self::Other,
        Self::Interrupted,
    ];
    pub fn code(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Unreadable => "unreadable",
            Self::Rejected => "rejected",
            Self::Mismatch => "mismatch",
            Self::Connection => "connection",
            Self::RateLimited => "rate-limited",
            Self::Uncertain => "renewal-uncertain",
            Self::Save => "save",
            Self::Other => "other",
            Self::Interrupted => "interrupted",
        }
    }
    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|i| i.code() == code)
    }
    pub fn relink(self) -> bool {
        matches!(
            self,
            Self::Missing | Self::Unreadable | Self::Rejected | Self::Mismatch
        )
    }
    pub fn text(self, lang: Lang) -> &'static str {
        let (en, ru) = match self {
            Self::Missing => (
                "There's no saved Discord access. Link Discord to use the helper.",
                "Нет сохранённого доступа. Привяжите Discord, чтобы запускать помощник."),
            Self::Unreadable => (
                "Windows couldn't open the saved Discord access. Choose Relink Discord.",
                "Windows не смогла прочитать сохранённый доступ. Выберите «Перепривязать Discord»."),
            Self::Rejected => (
                "Discord didn't accept the saved access. Choose Relink Discord.",
                "Discord отклонил сохранённый доступ. Выберите «Перепривязать Discord»."),
            Self::Mismatch => (
                "Discord returned a different account. Nothing was changed. Relink only if you want to switch.",
                "Discord вернул другой аккаунт. Статус не изменён. Перепривяжите Discord, только если хотите сменить аккаунт."),
            Self::Connection => (
                "Couldn't connect to Discord. Check the network and that Phoenix is open, then try again.",
                "Не удалось подключиться к Discord. Проверьте сеть и Phoenix, затем повторите."),
            Self::RateLimited => (
                "Discord asked us to wait before trying again. Try again later.",
                "Discord попросил подождать перед повтором. Попробуйте позже."),
            Self::Uncertain => (
                "Discord didn't confirm renewal. Check your connection and try again. If Discord rejects access, relink it.",
                "Discord не подтвердил обновление доступа. Проверьте сеть и повторите. Если Discord отклонит доступ, перепривяжите его."),
            Self::Save => (
                "Windows couldn't save updated access. Check that MyActivity can write its settings, then relink Discord.",
                "Windows не смогла сохранить обновлённый доступ. Проверьте доступ к папке настроек и перепривяжите Discord."),
            Self::Other => (
                "The helper couldn't start or keep running. Choose Start helper to see the error.",
                "Помощник не смог запуститься или продолжить работу. Выберите «Запустить помощник», чтобы увидеть ошибку."),
            Self::Interrupted => (
                "The last background session was interrupted. Choose Start helper to check the connection.",
                "Последний фоновый сеанс прервался. Выберите «Запустить помощник», чтобы проверить подключение."),
        };
        lang.pick(en, ru)
    }
}

#[derive(Debug)]
pub struct Fault {
    pub issue: Issue,
    pub retry_after: Option<Duration>,
}
impl Fault {
    pub fn stop(issue: Issue) -> Self {
        Self {
            issue,
            retry_after: None,
        }
    }
    pub fn retry(issue: Issue, after: Duration) -> Self {
        Self {
            issue,
            retry_after: Some(after),
        }
    }
    pub fn issue_in(error: &anyhow::Error) -> Option<Issue> {
        error.downcast_ref::<Self>().map(|fault| fault.issue)
    }
}
impl fmt::Display for Fault {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.issue.text(Lang::En))
    }
}
impl std::error::Error for Fault {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_fixed_issues_cross_boundaries() {
        for reason in Issue::ALL {
            assert_eq!(Issue::parse(reason.code()), Some(reason));
        }
        assert!(Issue::parse("rejected 123").is_none());
        assert!(Issue::Rejected.relink());
        assert!(!Issue::Connection.relink());
    }
}
