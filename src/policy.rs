/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use crate::model::{Profile, Status};
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rule {
    Display,
    Idle,
    Game,
    Active,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Intent {
    pub rule: Rule,
    pub target: Option<Status>,
}
pub fn plan(
    p: &Profile,
    display_off: Option<bool>,
    input_age: Option<u32>,
    playing: Option<bool>,
) -> Option<Intent> {
    let choice = |rule, target| Some(Intent { rule, target });
    if p.display_off.is_some() && display_off == Some(true) {
        return choice(Rule::Display, p.display_off);
    }
    if p.inactivity.is_some() && input_age.is_some_and(|age| age >= u32::from(p.minutes) * 60_000) {
        return choice(Rule::Idle, p.inactivity);
    }
    if (p.display_off.is_some() && display_off != Some(false))
        || (p.inactivity.is_some() && input_age.is_none())
        || (p.game.is_some() && playing.is_none())
    {
        return None;
    }
    if p.game.is_some() && playing == Some(true) {
        return choice(Rule::Game, p.game);
    }
    choice(Rule::Active, p.active)
}
#[derive(Clone, Copy)]
struct Owned {
    prior: Status,
    ours: Status,
}
#[derive(Clone, Copy)]
pub struct Write {
    pub from: Status,
    pub to: Status,
    rule: Rule,
    owns: Option<Owned>,
}
#[derive(Default)]
pub struct Lease {
    owner: Option<Owned>,
    pending: Option<Write>,
    seen: Option<Rule>,
    blocked: Option<Rule>,
    cooldown_until: u64,
}
impl Lease {
    pub fn wish(&mut self, intent: Option<Intent>, current: Status, now: u64) -> Option<Write> {
        if self.pending.is_some() {
            return None;
        }
        if self.owner.is_some_and(|x| current != x.ours) {
            self.owner = None;
            self.blocked = intent.map(|i| i.rule).or(self.seen);
        }
        let intent = intent?;
        if current == Status::Invisible && self.owner.is_none() {
            return None;
        }
        if Some(intent.rule) != self.seen && Some(intent.rule) != self.blocked {
            self.blocked = None;
        }
        self.seen = Some(intent.rule);
        if self.seen == self.blocked || now < self.cooldown_until {
            return None;
        }
        let (to, owns) = if intent.rule == Rule::Active {
            let owned = self.owner?;
            (intent.target.unwrap_or(owned.prior), None)
        } else {
            let to = intent.target?;
            (
                to,
                Some(Owned {
                    prior: self.owner.map_or(current, |x| x.prior),
                    ours: to,
                }),
            )
        };
        if current == to {
            if intent.rule == Rule::Active {
                self.owner = None;
            }
            return None;
        }
        let write = Write {
            from: current,
            to,
            rule: intent.rule,
            owns,
        };
        self.pending = Some(write);
        self.cooldown_until = now + 5_000;
        Some(write)
    }
    pub fn acknowledge(&mut self, ok: bool, observed: Status) {
        if let Some(p) = self.pending.take() {
            if ok && p.to == observed {
                self.owner = p.owns;
            } else {
                self.blocked = Some(p.rule);
            }
        }
    }
    pub fn restore(&self, current: Status) -> Option<Status> {
        let own = self.owner?;
        (self.pending.is_none() && current == own.ours && current != own.prior).then_some(own.prior)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn priority_and_unknown() {
        let pick = |screen, age, game| plan(&Profile::default(), screen, age, game).map(|p| p.rule);
        assert_eq!(
            pick(Some(true), Some(900_000), Some(true)),
            Some(Rule::Display)
        );
        assert_eq!(
            pick(Some(false), Some(900_000), Some(true)),
            Some(Rule::Idle)
        );
        assert_eq!(
            pick(Some(false), Some(899_999), Some(true)),
            Some(Rule::Game)
        );
        assert_eq!(pick(Some(false), Some(0), Some(false)), Some(Rule::Active));
        assert_eq!(pick(None, Some(0), Some(true)), None);
        assert_eq!(pick(Some(false), None, Some(true)), None);
        assert_eq!(pick(Some(false), Some(0), None), None);
    }
    #[test]
    fn ownership_manual_override_and_cooldown() {
        let game = plan(&Profile::default(), Some(false), Some(0), Some(true));
        let active = plan(&Profile::default(), Some(false), Some(0), Some(false));
        let mut lease = Lease::default();
        assert!(lease.wish(game, Status::Invisible, 0).is_none());
        let w = lease.wish(game, Status::Online, 1_000).unwrap();
        assert_eq!((w.from, w.to), (Status::Online, Status::Dnd));
        assert!(lease.wish(active, Status::Online, 7_000).is_none());
        lease.acknowledge(true, Status::Dnd);
        assert!(lease.wish(active, Status::Dnd, 5_999).is_none());
        assert_eq!(lease.restore(Status::Dnd), Some(Status::Online));
        assert_eq!(lease.restore(Status::Idle), None);
        assert!(lease.wish(game, Status::Idle, 6_000).is_none());
        assert!(lease.wish(game, Status::Idle, 12_000).is_none());
        assert!(lease.wish(active, Status::Idle, 13_000).is_none());
        assert!(lease.wish(game, Status::Idle, 14_000).is_some());
    }
}
