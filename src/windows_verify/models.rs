use stateright::{Checker, Model, Property};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Step {
    Outside,
    OneLock,
    BothLocks,
    Done,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Actor {
    Run,
    Undo,
}

struct Admission {
    legacy_undo: bool,
}

impl Admission {
    fn circular(&self, steps: &[Step; 2]) -> bool {
        self.legacy_undo && *steps == [Step::OneLock; 2]
    }

    fn available(&self, steps: &[Step; 2], actor: Actor) -> bool {
        let index = actor as usize;
        let other = steps[1 - index];
        match steps[index] {
            Step::Outside => {
                other != Step::BothLocks && (self.legacy_undo || other != Step::OneLock)
            }
            Step::OneLock => !matches!(other, Step::OneLock | Step::BothLocks),
            Step::BothLocks => true,
            Step::Done => false,
        }
    }
}

impl Model for Admission {
    type State = [Step; 2];
    type Action = Actor;

    fn init_states(&self) -> Vec<Self::State> {
        vec![[Step::Outside; 2]]
    }

    fn actions(&self, steps: &Self::State, actions: &mut Vec<Actor>) {
        actions.extend(
            [Actor::Run, Actor::Undo]
                .into_iter()
                .filter(|&actor| self.available(steps, actor)),
        );
    }

    fn next_state(&self, steps: &Self::State, actor: Actor) -> Option<Self::State> {
        if !self.available(steps, actor) {
            return None;
        }
        let mut next = *steps;
        let slot = &mut next[actor as usize];
        *slot = match *slot {
            Step::Outside => Step::OneLock,
            Step::OneLock => Step::BothLocks,
            Step::BothLocks => Step::Done,
            Step::Done => return None,
        };
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        if self.legacy_undo {
            vec![Property::sometimes(
                "opposing lock order can deadlock",
                |model, s| model.circular(s),
            )]
        } else {
            vec![
                Property::always("no circular wait", |model, s| !model.circular(s)),
                Property::always("a pending request can progress", |model, s| {
                    *s == [Step::Done; 2]
                        || [Actor::Run, Actor::Undo]
                            .into_iter()
                            .any(|actor| model.available(s, actor))
                }),
                Property::sometimes("both requests can finish", |_, s| *s == [Step::Done; 2]),
            ]
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Phase {
    Idle,
    Captured,
    Unknown,
    Written,
    Recorded,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Ledger {
    initial: u8,
    disk: u8,
    before: Option<u8>,
    after: Option<u8>,
    phase: Phase,
    prepared: u8,
    desired: u8,
    confirmed: bool,
    external: bool,
    undone: bool,
    attempts: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BackupAction {
    Capture(u8),
    PersistUnknown,
    Write,
    RecordAfter,
    PersistConfirmation,
    Crash,
    Observe,
    External(u8),
    Undo,
}

struct Backup;

impl Model for Backup {
    type State = Ledger;
    type Action = BackupAction;

    fn init_states(&self) -> Vec<Ledger> {
        (0..=1)
            .map(|initial| Ledger {
                initial,
                disk: initial,
                before: None,
                after: None,
                phase: Phase::Idle,
                prepared: initial,
                desired: initial,
                confirmed: false,
                external: false,
                undone: false,
                attempts: 0,
            })
            .collect()
    }

    fn actions(&self, s: &Ledger, actions: &mut Vec<BackupAction>) {
        use BackupAction::*;
        if s.undone {
            return;
        }
        if s.phase == Phase::Idle && s.attempts < 2 {
            actions.extend((0..=2).map(Capture));
        }
        actions.extend((0..=2).filter(|disk| *disk != s.disk).map(External));
        match s.phase {
            Phase::Idle => {
                if s.after.is_some() {
                    actions.push(Observe);
                }
                if s.before.is_some() {
                    actions.push(Undo);
                }
            }
            Phase::Captured => actions.extend([PersistUnknown, Crash]),
            Phase::Unknown => {
                if s.disk == s.prepared {
                    actions.push(Write);
                }
                actions.push(Crash);
            }
            Phase::Written => actions.extend([RecordAfter, Crash]),
            Phase::Recorded => actions.extend([PersistConfirmation, Crash]),
        }
    }

    fn next_state(&self, s: &Ledger, action: BackupAction) -> Option<Ledger> {
        use BackupAction::*;
        let mut next = *s;
        match action {
            Capture(desired) => {
                next.prepared = s.disk;
                next.desired = desired;
                next.phase = Phase::Captured;
                next.attempts += 1;
                if s.after.is_some_and(|after| after != s.disk) {
                    next.external = true;
                }
            }
            PersistUnknown => {
                next.before.get_or_insert(s.prepared);
                next.confirmed = false;
                next.phase = Phase::Unknown;
            }
            Write => {
                next.disk = s.desired;
                next.phase = Phase::Written;
            }
            RecordAfter => {
                next.phase = Phase::Recorded;
            }
            PersistConfirmation => {
                next.after = Some(s.desired);
                next.confirmed = true;
                next.phase = Phase::Idle;
            }
            Crash => {
                next.phase = Phase::Idle;
            }
            Observe => {
                next.external |= s.after != Some(s.disk);
            }
            External(disk) => {
                next.disk = disk;
            }
            Undo if s.confirmed
                && !s.external
                && (s.after == Some(s.disk) || s.before == Some(s.disk)) =>
            {
                next.disk = s.before.expect("Undo with original snapshot");
                next.undone = true;
            }
            Undo => return None,
        }
        // Properties across an individual transition are independent of traversal history.
        assert!(!s.external || next.external);
        assert!(s.before.is_none() || next.before == s.before);
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(
                "Undo requires confirmed unchanged ledger",
                |_, s: &Ledger| !s.undone || s.confirmed && !s.external && s.before == Some(s.disk),
            ),
            Property::always(
                "uncommitted changes cannot be confirmed",
                |_, s: &Ledger| {
                    !matches!(s.phase, Phase::Unknown | Phase::Written | Phase::Recorded)
                        || !s.confirmed
                },
            ),
            Property::sometimes("successful restore is reachable", |_, s: &Ledger| s.undone),
            Property::sometimes("crash leaves durable unknown ledger", |_, s: &Ledger| {
                s.attempts == 1
                    && s.phase == Phase::Idle
                    && s.before.is_some()
                    && !s.confirmed
                    && s.before != Some(s.disk)
            }),
        ]
    }
}

#[test]
fn stateright_exhausts_run_undo_admission_interleavings() {
    for legacy_undo in [true, false] {
        let checker = Admission { legacy_undo }
            .checker()
            .threads(1)
            .spawn_bfs()
            .join();
        checker.assert_properties();
        println!(
            "Lock states (legacy_undo={legacy_undo}): {}",
            checker.unique_state_count()
        );
    }
}

#[test]
fn stateright_exhausts_backup_protocol_with_two_mutation_attempts() {
    let checker = Backup.checker().threads(1).spawn_bfs().join();
    checker.assert_properties();
    println!("Backup states: {}", checker.unique_state_count());
}
