//! Finite authorization/control machine. Used directly by the TUI and the
//! exhaustive checker in verification/control_check.rs (not a parallel model).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Phase {
    #[default]
    Empty,
    Resolving,
    Review,
    Planning,
    DiscardingPlan,
    Ready,
    Submitting,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Transfer {
    #[default]
    Idle,
    Running,
    Stopping,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Control {
    phase: Phase,
    transfer: Transfer,
    closing: bool,
    pending: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Resolve,
    Resolved,
    ResolveFailed,
    Plan,
    Planned,
    PlanFailed,
    Approve,
    Submitted,
    SubmissionUnused,
    SubmitFailed,
    Recover,
    Restore,
    Edit,
    Back,
    StartTransfer,
    TransferDone,
    CancelTransfer,
    DropPending,
    Quit,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effects {
    pub recover: bool,
    pub resolve: bool,
    pub plan: bool,
    pub enqueue: bool,
    pub start: bool,
    pub cancel_transfer: bool,
    pub cancel_metadata: bool,
    pub invalidate: bool,
}
impl Control {
    pub fn phase(self) -> Phase {
        self.phase
    }
    pub fn transfer(self) -> Transfer {
        self.transfer
    }
    pub fn closing(self) -> bool {
        self.closing
    }
    pub fn pending(self) -> u8 {
        self.pending
    }
    pub fn metadata_busy(self) -> bool {
        matches!(
            self.phase,
            Phase::Resolving | Phase::Planning | Phase::DiscardingPlan | Phase::Submitting
        )
    }
    pub fn can_exit(self) -> bool {
        self.closing && !self.metadata_busy() && self.transfer == Transfer::Idle
    }
    pub fn apply(&mut self, action: Action) -> Effects {
        use Action::*;
        use Phase::*;
        let mut e = Effects::default();
        // Acknowledgements drain already-started work, including during shutdown.
        match (self.phase, action) {
            (Resolving, Resolved) => self.phase = Review,
            (Resolving, ResolveFailed) => self.phase = Empty,
            (Planning, Planned) => self.phase = Ready,
            (Planning, PlanFailed) => self.phase = Review,
            (DiscardingPlan, Planned | PlanFailed) => self.phase = Review,
            (Submitting, Submitted) => {
                self.phase = Review;
                self.pending += 1;
            }
            (Submitting, SubmissionUnused) => self.phase = Review,
            (Submitting, SubmitFailed) => self.phase = Ready,
            _ => {}
        }
        if action == TransferDone {
            self.transfer = Transfer::Idle;
        }
        if action == Quit {
            self.closing = true;
            e.cancel_metadata = self.metadata_busy();
            if self.transfer == Transfer::Running {
                self.transfer = Transfer::Stopping;
                e.cancel_transfer = true;
            }
        }
        if self.closing {
            return e;
        }
        match action {
            Resolve if !self.metadata_busy() => {
                self.phase = Resolving;
                e.resolve = true;
                e.invalidate = true;
            }
            Plan if self.phase == Review => {
                self.phase = Planning;
                e.plan = true;
            }
            Restore if !self.metadata_busy() => {
                self.phase = Review;
                e.invalidate = true;
            }
            Recover if !self.metadata_busy() => {
                self.phase = Ready;
                e.recover = true;
                e.invalidate = true;
            }
            Approve if self.phase == Ready && self.pending < 64 => {
                self.phase = Submitting;
                e.enqueue = true;
            }
            Edit | Back if self.phase == Planning => {
                // A late plan result cannot resurrect a confirmation after the
                // user changed context, even if they navigate back before it arrives.
                self.phase = DiscardingPlan;
                e.invalidate = true;
            }
            Edit | Back if self.phase == Ready => {
                self.phase = Review;
                e.invalidate = true;
            }
            StartTransfer if self.transfer == Transfer::Idle && self.pending > 0 => {
                self.pending -= 1;
                self.transfer = Transfer::Running;
                e.start = true;
            }
            DropPending if self.pending > 0 => self.pending -= 1,
            CancelTransfer if self.transfer == Transfer::Running => {
                self.transfer = Transfer::Stopping;
                e.cancel_transfer = true;
            }
            _ => {}
        }
        e
    }
}
