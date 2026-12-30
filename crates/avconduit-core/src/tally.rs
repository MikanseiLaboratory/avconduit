//! Program and preview tally state.

/// The program and preview tally flags of a source or receiver.
///
/// The two flags are independent: program, preview, both, or neither can be on
/// (`control.md` §3.7). The type is plain data so a transport and the facade can
/// pass the same value around without naming each other.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub struct TallyState {
    /// Whether the program tally is on.
    pub program: bool,

    /// Whether the preview tally is on.
    pub preview: bool,
}

impl TallyState {
    /// Both tallies off.
    pub const OFF: Self = Self {
        program: false,
        preview: false,
    };

    /// Builds a tally state from its two independent flags.
    #[must_use]
    pub const fn new(program: bool, preview: bool) -> Self {
        Self { program, preview }
    }

    /// Whether either tally is on.
    #[must_use]
    pub const fn is_on(self) -> bool {
        self.program || self.preview
    }
}
