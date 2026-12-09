//! Exhaustive reachable-state exploration of the production control reducer.
//! No sampled traces and no depth bound: closure over all states and actions.
#[path = "../crates/dl-cli/src/tui/control.rs"]
mod control;
use control::{Action, Control, Phase, Transfer};
use std::collections::{HashMap, VecDeque};
const ACTIONS: &[Action] = &[
    Action::Resolve, Action::Resolved, Action::ResolveFailed, Action::Plan,
    Action::Planned, Action::PlanFailed, Action::Approve, Action::Submitted,
    Action::SubmissionUnused, Action::SubmitFailed, Action::Recover,
    Action::Restore, Action::Edit, Action::Back, Action::StartTransfer,
    Action::TransferDone, Action::CancelTransfer, Action::DropPending, Action::Quit,
];
fn main() {
    let initial=Control::default();
    let mut reached=HashMap::from([(initial,Vec::<Action>::new())]);
    let mut frontier=VecDeque::from([initial]);
    let mut edges=0usize;
    while let Some(before)=frontier.pop_front() {
        for &action in ACTIONS {
            let mut after=before;
            let effects=after.apply(action);
            let mut trace=reached[&before].clone();trace.push(action);
            let check=|condition:bool,property:&str| {
                if !condition { eprintln!("COUNTEREXAMPLE {property}: {trace:?}\nbefore={before:?}\nafter={after:?}\neffects={effects:?}");std::process::exit(1); }
            };
            check(after.pending()<=64,"queue capacity");
            check(after.phase()!=Phase::Submitting || after.pending()<64,"reserved submission capacity");
            check(!effects.enqueue || (!before.closing() && before.phase()==Phase::Ready && action==Action::Approve),"explicit confirmation only");
            check(!effects.start || (!before.closing() && before.transfer()==Transfer::Idle && before.pending()>0 && action==Action::StartTransfer),"one active transfer and prior approval credit");
            check(!before.closing() || (after.closing() && !effects.start && !effects.resolve && !effects.plan && !effects.enqueue && !effects.recover),"shutdown cannot start work or reopen");
            let grant=before.phase()==Phase::Submitting && action==Action::Submitted;
            let drop=!before.closing() && action==Action::DropPending && before.pending()>0;
            check(i16::from(after.pending())==i16::from(before.pending())+i16::from(grant)-i16::from(effects.start)-i16::from(drop),"approval credit conservation");
            check(!(effects.start && effects.cancel_transfer),"start/cancel mutually exclusive");
            check(before.transfer()!=Transfer::Stopping || action==Action::TransferDone || after.transfer()==Transfer::Stopping,"cancel must await completion acknowledgement");
            if action==Action::Quit {
                check(after.closing(),"quit closes admission");
                check(before.transfer()!=Transfer::Running || (effects.cancel_transfer && after.transfer()==Transfer::Stopping),"quit checkpoints active work");
            }
            if matches!(action,Action::Edit|Action::Back) && before.phase()==Phase::Ready && !before.closing() {
                check(effects.invalidate && after.phase()==Phase::Review,"settings/back invalidate confirmation");
            }
            if matches!(action,Action::Edit|Action::Back) && before.phase()==Phase::Planning && !before.closing() {
                check(effects.invalidate && after.phase()==Phase::DiscardingPlan,"context change invalidates in-flight plan");
            }
            if before.phase()==Phase::DiscardingPlan {
                let expected=if matches!(action,Action::Planned|Action::PlanFailed) {Phase::Review} else {Phase::DiscardingPlan};
                check(after.phase()==expected && !effects.enqueue,"late plan result cannot resurrect confirmation");
            }
            // Conditional liveness: when active operations acknowledge cancellation,
            // shutdown can finish even if durable queued jobs remain.
            if after.closing() {
                let mut drained=after;
                for ack in [Action::ResolveFailed,Action::PlanFailed,Action::SubmissionUnused,Action::TransferDone] {drained.apply(ack);}
                check(drained.can_exit(),"shutdown drains under completion fairness");
            }
            edges+=1;
            if !reached.contains_key(&after) {reached.insert(after,trace);frontier.push_back(after);}
        }
    }
    println!("{{\"states\":{},\"transitions\":{},\"trace_depth_bound\":null,\"queue_capacity\":64,\"properties\":14}}",reached.len(),edges);
}
