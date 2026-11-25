//! Runtime rule-directory scopes (`core/rules-scope.ts`).

/// Which `rules/` subdirectories a runtime loads after the shared top-level rules.
#[repr(usize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RulesScope {
    Shared = 0,
    Main = 1,
    SubAgent = 2,
    Supervisor = 3,
}

/// Rule directories for each scope, in `RulesScope` discriminant order.
pub const RULES_SCOPE_DIRECTORIES: [&[&str]; 4] = [&[], &["main"], &["sub-agent"], &["main", "supervisor"]];

impl RulesScope {
    /// Returns the exact TypeScript scope literal.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Main => "main",
            Self::SubAgent => "sub-agent",
            Self::Supervisor => "supervisor",
        }
    }

    /// Directories loaded after the shared top-level rules.
    pub const fn directories(self) -> &'static [&'static str] {
        RULES_SCOPE_DIRECTORIES[self as usize]
    }
}
