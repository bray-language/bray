/// Structured cause retained by one native panic report.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct NativePanicCause(u32);

impl NativePanicCause {
    /// An explicit language `panic` expression.
    pub const MESSAGE: Self = Self(0);

    /// A failed built-in assertion.
    pub const ASSERTION: Self = Self(1);

    /// An explicit failure produced by `std.testing.fail`.
    pub const EXPLICIT_TEST_FAILURE: Self = Self(2);

    /// A contained Rust implementation panic.
    pub const RUNTIME_PANIC: Self = Self(3);

    /// Storage required for a report or its outgoing records could not be acquired.
    pub const ALLOCATION_FAILURE: Self = Self(4);

    /// Native entry or terminal cleanup failed without a transferable detailed report.
    pub const ENTRY_FAILURE: Self = Self(5);

    /// A demanded worker could not establish its target thread or attachment.
    pub const WORKER_FORMATION_FAILURE: Self = Self(6);

    /// Returns whether this cause is defined by the current native ABI.
    pub const fn is_known(&self) -> bool {
        matches!(self.0, 0..=6)
    }

    /// Returns the stable native ABI code.
    pub const fn code(self) -> u32 {
        self.0
    }
}
