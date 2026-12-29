#![cfg(feature = "cloud")]
use maktab_slint::reducer::*;
use std::cell::Cell;

#[derive(Default)]
struct Port(Cell<usize>);
impl UiPort for Port {
    fn dispatch(&self, _: CloudIntent) -> Result<(), UnsentIntent> {
        self.0.set(self.0.get() + 1);
        Ok(())
    }
}
fn event(seq: u64, patch: UiPatch) -> UiEvent {
    UiEvent {
        account_gen: 1,
        instance: 2,
        seq,
        patch,
    }
}
#[test]
fn stale_duplicate_gap_and_recovery() {
    let mut state = State::new(1, 2);
    let status = |seq| event(seq, UiPatch::Status(3));
    assert_eq!(
        state.apply(UiEvent {
            account_gen: 0,
            ..status(1)
        }),
        Effect::Ignored
    );
    assert_eq!(
        state.apply(UiEvent {
            instance: 4,
            ..status(1)
        }),
        Effect::Ignored
    );
    assert_eq!(state.apply(status(1)), Effect::Render);
    assert_eq!(state.apply(status(1)), Effect::Ignored);
    assert_eq!(state.apply(status(3)), Effect::Refresh);
    assert_eq!(state.apply(status(2)), Effect::Ignored);
    assert_eq!(
        state.apply(event(4, UiPatch::Snapshot(Box::default()))),
        Effect::Render
    );
    assert_eq!(state.model().pending, None);
    state.dispose();
    assert_eq!(state.apply(status(5)), Effect::Ignored);
}
#[test]
fn grants_are_independent_and_rechecked() {
    let port = Port::default();
    for role in [Role::Owner, Role::Editor, Role::Commenter, Role::Viewer] {
        for signer in [true, false] {
            let mut s = State::new(1, 2);
            let mut m = Model {
                role,
                signer,
                can_share: true,
                link_generation: 5,
                frozen_version: Some(9),
                ..Default::default()
            };
            s.apply(event(1, UiPatch::Snapshot(Box::new(m.clone()))));
            assert!(s.submit(CloudIntent::Request(9), &port).is_err());
            assert!(s.submit(CloudIntent::Revoke(4), &port).is_err());
            assert!(s.submit(CloudIntent::Mention(99), &port).is_err());
            m.pending = Some(0);
            m.can_request = true;
            s.apply(event(2, UiPatch::Snapshot(Box::new(m))));
            assert!(s.submit(CloudIntent::Request(9), &port).is_ok());
            assert!(s.submit(CloudIntent::Request(8), &port).is_err());
        }
    }
    assert_eq!(port.0.get(), 8);
}

#[test]
fn stale_subscription_and_dirty_switch_are_inert() {
    let mut state = State::new(1, 2);
    let port = Port::default();
    state.apply(event(
        1,
        UiPatch::Snapshot(Box::new(Model {
            subscription: 7,
            dirty: true,
            accounts: [1].into(),
            ..Default::default()
        })),
    ));
    assert_eq!(
        state.apply(event(
            2,
            UiPatch::Peers {
                subscription: 6,
                ids: [9].into()
            }
        )),
        Effect::Ignored
    );
    assert!(state.submit(CloudIntent::Follow(9), &port).is_err());
    assert!(state.submit(CloudIntent::SwitchTo(1), &port).is_err());
    assert_eq!(port.0.get(), 0);
    assert_eq!(
        state.apply(event(
            3,
            UiPatch::Peers {
                subscription: 7,
                ids: [9].into()
            }
        )),
        Effect::Render
    );
    assert!(state.submit(CloudIntent::Follow(9), &port).is_ok());
}

/// What a person's role and their own agents allow, apart from the server's own checks.
#[test]
fn agents_never_get_more_than_their_person_and_only_their_person_manages_them() {
    use AgentMode::{Comment, Edit, Read, Suggest};
    let (mine, paused, theirs, stranger) = (1, 2, 3, 4);
    for (role, most, edits) in [
        (Role::Viewer, Read, false),
        (Role::Commenter, Comment, false),
        (Role::Editor, Edit, true),
        (Role::Owner, Edit, true),
    ] {
        let port = Port::default();
        let mut state = State::new(1, 2);
        let model = Model {
            role,
            agents: [mine, paused].into(),
            paused_agents: [paused, theirs].into(),
            document_agents: [mine, theirs].into(),
            ..Default::default()
        };
        state.apply(event(1, UiPatch::Snapshot(Box::new(model.clone()))));
        let allows = |intent| state.submit(intent, &port).is_ok();
        for mode in [Read, Comment, Suggest, Edit] {
            assert_eq!(allows(CloudIntent::ApproveAgent(mode)), mode <= most);
            let change = CloudIntent::ChangeAgentMode(mine, mode);
            assert_eq!(allows(change), mode <= most);
            assert!(!allows(CloudIntent::ChangeAgentMode(theirs, mode)));
        }
        assert!(allows(CloudIntent::RevokeAgent(mine)));
        assert!(!allows(CloudIntent::RevokeAgent(theirs)));
        assert!(allows(CloudIntent::ResumeAgentLoop(paused)));
        assert!(!allows(CloudIntent::ResumeAgentLoop(mine)));
        assert!(!allows(CloudIntent::ResumeAgentLoop(theirs)));
        // Editors can undo any agent's work in this document, whoever connected it.
        assert_eq!(allows(CloudIntent::UndoAgentChanges(theirs)), edits);
        assert!(!allows(CloudIntent::UndoAgentChanges(stranger)));

        let before = port.0.get();
        let locked = Model {
            locked: true,
            ..model
        };
        state.apply(event(2, UiPatch::Snapshot(Box::new(locked))));
        for intent in [
            CloudIntent::ApproveAgent(Read),
            CloudIntent::ChangeAgentMode(mine, Read),
            CloudIntent::RevokeAgent(mine),
            CloudIntent::ResumeAgentLoop(paused),
            CloudIntent::UndoAgentChanges(mine),
        ] {
            assert!(state.submit(intent, &port).is_err());
        }
        assert_eq!(port.0.get(), before);
    }
}
