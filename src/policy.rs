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
// In-memory only. A lease belongs to one verified connection, never to the next login.
#[derive(Clone, Copy)]
struct Owned {
    prior: Status,
    ours: Status,
}
#[derive(Clone, Copy)]
pub struct Write {
    pub from: Status,
    pub to: Status,
    owns: Option<Owned>,
}
#[derive(Default)]
pub struct Lease {
    owner: Option<Owned>,
    pending: Option<Write>,
    last: Option<Status>,
    hands_off: bool,
    cooldown_until: u64,
}
impl Lease {
    fn yield_control(&mut self) {
        self.owner = None;
        self.pending = None;
        self.hands_off = true;
    }
    // Called even while the inputs are unknown, a shutdown is being queried, or a
    // write callback is pending. A later rule or reconnection cannot undo an override.
    pub fn observe(&mut self, now: Status) {
        if self.hands_off {
            return;
        }
        let external = match self.pending {
            Some(p) => (now != p.from && now != p.to) || (self.last == Some(p.to) && now == p.from),
            None => self
                .last
                .map_or(now != Status::Online, |previous| now != previous),
        };
        if external {
            self.yield_control();
        }
        self.last = Some(now);
    }
    pub fn disconnected(&mut self) {
        if self.owner.is_some() || self.pending.is_some() {
            self.yield_control();
        }
        // Do not carry baselines, observations or pending writes to a new SDK session.
        // An existing manual hold, however, lasts until the worker is explicitly restarted.
        self.last = None;
        self.cooldown_until = 0;
    }
    pub fn wish(&mut self, intent: Option<Intent>, current: Status, now: u64) -> Option<Write> {
        self.observe(current);
        if self.hands_off || self.pending.is_some() || now < self.cooldown_until {
            return None;
        }
        let intent = intent?;
        let prior = self.owner.map_or(current, |o| o.prior);
        let to = if intent.rule == Rule::Active {
            intent.target.unwrap_or(self.owner?.prior)
        } else {
            intent.target?
        };
        if current == to {
            return None;
        } // A matching status never establishes ownership.
        let write = Write {
            from: current,
            to,
            owns: (prior != to).then_some(Owned { prior, ours: to }),
        };
        self.pending = Some(write);
        self.cooldown_until = now.saturating_add(5_000);
        Some(write)
    }
    // A gate may close after planning but before the SDK call was admitted.
    pub fn not_sent(&mut self) {
        self.pending = None;
        self.cooldown_until = 0;
    }
    pub fn acknowledge(&mut self, ok: bool, observed: Option<Status>) {
        if let Some(p) = self.pending.take() {
            if ok && observed == Some(p.to) {
                self.owner = p.owns;
                self.last = observed;
            } else {
                // A failed/timed-out/contradicted command is not evidence that we
                // still own an older status. Never try to compensate for it later.
                self.yield_control();
            }
        }
    }
    pub fn restored(&mut self, baseline: Status) {
        self.owner = None;
        self.pending = None;
        self.last = Some(baseline);
    }
    pub fn restore(&self, current: Status) -> Option<Status> {
        let own = self.owner?;
        (!self.hands_off && self.pending.is_none() && current == own.ours && current != own.prior)
            .then_some(own.prior)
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
    const GAME: Option<Intent> = Some(Intent {
        rule: Rule::Game,
        target: Some(Status::Dnd),
    });
    const IDLE: Option<Intent> = Some(Intent {
        rule: Rule::Idle,
        target: Some(Status::Idle),
    });
    const ACTIVE: Option<Intent> = Some(Intent {
        rule: Rule::Active,
        target: None,
    });
    fn owned() -> Lease {
        let mut lease = Lease::default();
        let write = lease.wish(GAME, Status::Online, 0).unwrap();
        assert_eq!((write.from, write.to), (Status::Online, Status::Dnd));
        lease.acknowledge(true, Some(Status::Dnd));
        lease
    }
    #[test]
    fn preexisting_manual_status_and_matching_rule_are_never_claimed() {
        for initial in [Status::Dnd, Status::Idle, Status::Invisible] {
            let mut l = Lease::default();
            for rule in [None, GAME, IDLE, ACTIVE] {
                assert!(l.wish(rule, initial, 9000).is_none());
                assert_eq!(l.restore(initial), None);
            }
        }
        let mut l = Lease::default();
        let same = Some(Intent {
            rule: Rule::Game,
            target: Some(Status::Online),
        });
        assert!(l.wish(same, Status::Online, 0).is_none());
        assert_eq!(l.restore(Status::Online), None);
    }
    #[test]
    fn chained_owned_rules_restore_original_baseline() {
        let mut l = owned();
        assert!(l.wish(IDLE, Status::Dnd, 4999).is_none());
        assert!(l.wish(IDLE, Status::Dnd, 5000).is_some());
        assert_eq!(l.restore(Status::Dnd), None); // In flight, even if old value still matches.
        l.acknowledge(true, Some(Status::Idle));
        assert_eq!(l.restore(Status::Idle), Some(Status::Online));
        assert_eq!(
            l.wish(ACTIVE, Status::Idle, 10000).unwrap().to,
            Status::Online
        );
        l.acknowledge(true, Some(Status::Online));
        assert_eq!(l.restore(Status::Online), None);
    }
    #[test]
    fn configured_active_value_remains_owned_until_original_is_restored() {
        let mut l = owned();
        let custom = Some(Intent {
            rule: Rule::Active,
            target: Some(Status::Idle),
        });
        assert_eq!(l.wish(custom, Status::Dnd, 6000).unwrap().to, Status::Idle);
        l.acknowledge(true, Some(Status::Idle));
        assert_eq!(l.restore(Status::Idle), Some(Status::Online));
    }
    #[test]
    fn manual_override_lasts_across_rules_and_reconnect() {
        let mut l = owned();
        l.observe(Status::Online);
        assert!(l.wish(IDLE, Status::Online, 5000).is_none());
        l.disconnected();
        assert!(l.wish(GAME, Status::Online, 25000).is_none());
        assert_eq!(l.restore(Status::Dnd), None);
        assert!(Lease::default().wish(GAME, Status::Online, 0).is_some());
    }
    #[test]
    fn late_or_conflicting_ack_cannot_reacquire_control() {
        for observed in [Status::Invisible, Status::Idle] {
            let mut l = Lease::default();
            l.wish(GAME, Status::Online, 0).unwrap();
            l.observe(observed);
            l.acknowledge(true, Some(Status::Dnd));
            assert_eq!(l.restore(Status::Dnd), None);
            assert!(l.wish(ACTIVE, Status::Dnd, 9000).is_none());
        }
        for observed in [Some(Status::Dnd), None, Some(Status::Online)] {
            let mut l = owned();
            l.wish(IDLE, Status::Dnd, 7500).unwrap();
            l.acknowledge(false, observed);
            assert_eq!(l.restore(Status::Dnd), None);
        }
    }
    #[test]
    fn stale_owned_and_unacknowledged_commands_do_not_survive_disconnect() {
        for confirmed in [false, true] {
            let mut l = Lease::default();
            l.wish(GAME, Status::Online, 0).unwrap();
            if confirmed {
                l.acknowledge(true, Some(Status::Dnd));
            }
            l.disconnected();
            assert!(l.wish(IDLE, Status::Dnd, 10000).is_none());
            assert_eq!(l.restore(Status::Dnd), None);
        }
    }
    #[test]
    fn gated_unsent_plan_does_not_destroy_a_prior_confirmed_lease() {
        let mut l = owned();
        l.wish(IDLE, Status::Dnd, 6000).unwrap();
        l.not_sent();
        assert_eq!(l.restore(Status::Dnd), Some(Status::Online));
    }
}
