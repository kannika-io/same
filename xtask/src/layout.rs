//! The crate layout of the architecture: which workspace package is of which
//! kind, and which may depend on which. `crate-rules` and `sans-io` hold the
//! workspace to it.

/// The package holding the binary; nothing may depend on it.
pub const BINARY: &str = "same";

/// The package holding these checks, outside the layout.
pub const TOOLING: &str = "xtask";

/// The one crate that reads the OS keyring and secrets from the environment.
pub const SECRETS_EDGE: &str = "same_secrets_os";

/// The crates that hold logic only. `cargo xtask sans-io` holds them to the
/// sans-IO rule.
const SANS_IO_CRATES: &[&str] = &[];

/// The crates that do IO: the binary, and one crate per medium for a sans-IO
/// crate.
const EDGE_CRATES: &[&str] = &[BINARY];

/// The packages that hold only tests.
const TEST_CRATES: &[&str] = &[];

/// The workspace packages each workspace package may depend on, in any
/// dependency kind.
const WORKSPACE_DEPS: &[(&str, &[&str])] = &[(BINARY, &[]), (TOOLING, &[])];

/// Packages that still hold code the crate split moves out, exempt from
/// CR-7, CR-8 and CR-9 until then.
const UNSPLIT: &[&str] = &[BINARY];

/// A crate layout: the workspace's, or a test fixture's.
pub struct Layout {
    pub sans_io: &'static [&'static str],
    pub edge: &'static [&'static str],
    pub test: &'static [&'static str],
    pub workspace_deps: &'static [(&'static str, &'static [&'static str])],
    pub unsplit: &'static [&'static str],
}

/// The layout of this workspace.
pub const LAYOUT: Layout = Layout {
    sans_io: SANS_IO_CRATES,
    edge: EDGE_CRATES,
    test: TEST_CRATES,
    workspace_deps: WORKSPACE_DEPS,
    unsplit: UNSPLIT,
};

impl Layout {
    /// The workspace packages `package` may depend on, if it has an entry.
    pub fn allowed_dependencies(&self, package: &str) -> Option<&'static [&'static str]> {
        self.workspace_deps
            .iter()
            .find(|(name, _)| *name == package)
            .map(|(_, allowed)| *allowed)
    }
}

/// Package names for a message: "`a`, `b`", or "no workspace package".
pub fn in_words(names: &[&str]) -> String {
    if names.is_empty() {
        return "no workspace package".to_owned();
    }
    names
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ")
}
