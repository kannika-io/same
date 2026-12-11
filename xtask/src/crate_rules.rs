//! The workspace keeps the crate layout of the architecture.
//!
//! From `cargo metadata`, against [`LAYOUT`]:
//!
//! - CR-1: every workspace package but `xtask` is in exactly one of
//!   [`SANS_IO_CRATES`], [`EDGE_CRATES`] and [`TEST_CRATES`], and those list
//!   only workspace packages.
//! - CR-2: a package depends, in any dependency kind, only on the workspace
//!   packages its [`WORKSPACE_DEPS`] entry lists; a new package needs an entry.
//! - CR-3: a sans-IO crate depends, in any dependency kind, only on sans-IO
//!   crates.
//! - CR-4: an edge crate other than `same` has exactly one workspace crate
//!   among its normal and build dependencies, and that crate is sans-IO.
//! - CR-5: no package depends on `same`.
//! - CR-6: every package but `same` and `xtask` is named `same_<name>`, with
//!   underscores, and its manifest is `crates/<name>/Cargo.toml`.
//! - CR-7: only `same_secrets_os` depends on `keyring`.
//! - CR-8: no edge crate, the binary included, depends on a file or wire
//!   format package.
//! - CR-9: only `same` depends on `dirs`.
//! - CR-10: only test crates name a test crate in a normal or build
//!   dependency.
//!
//! [`UNSPLIT`] exempts a package from CR-7, CR-8 and CR-9 until the crate
//! split.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Result;

use crate::cargo::{self, Dependency, Metadata, Package};
use crate::layout::{BINARY, LAYOUT, Layout, SECRETS_EDGE, TOOLING, in_words};

/// The prefix of every package name but [`BINARY`] and [`TOOLING`].
const PACKAGE_PREFIX: &str = "same_";

/// The directory, relative to the workspace root, holding the packages.
const CRATES_DIR: &str = "crates";

/// The OS keyring package, which only [`SECRETS_EDGE`] may use.
const KEYRING: &str = "keyring";

/// The package that finds the user's directories, which only the binary may
/// use.
const DIRS: &str = "dirs";

/// File and wire format packages, used in sans-IO crates only.
const FORMAT_PACKAGES: &[&str] = &["serde_yml", "serde_json", "apache-avro", "jsonschema"];

pub fn check(root: &Path) -> Result<Vec<String>> {
    check_workspace(root, &LAYOUT)
}

fn check_workspace(root: &Path, layout: &Layout) -> Result<Vec<String>> {
    Ok(check_metadata(&cargo::metadata(root)?, layout))
}

/// Every rule, over `cargo metadata` output.
fn check_metadata(metadata: &Metadata, layout: &Layout) -> Vec<String> {
    let member_names = metadata.member_names();
    let mut problems = listing_problems(&member_names, layout);
    for package in metadata.members() {
        let name = package.name.as_str();
        let workspace_dependencies: Vec<&Dependency> = package
            .dependencies
            .iter()
            .filter(|dependency| member_names.contains(dependency.name.as_str()))
            .collect();
        problems.extend(direction_problems(name, &workspace_dependencies, layout));
        if layout.edge.contains(&name) && name != BINARY {
            problems.extend(edge_problems(name, &workspace_dependencies, layout));
        }
        if name != BINARY && name != TOOLING {
            problems.extend(naming_problems(package, metadata));
        }
        if !layout.unsplit.contains(&name) {
            problems.extend(external_problems(package, layout));
        }
    }
    problems
}

/// CR-1.
fn listing_problems(member_names: &BTreeSet<&str>, layout: &Layout) -> Vec<String> {
    let lists = [
        ("SANS_IO_CRATES", layout.sans_io),
        ("EDGE_CRATES", layout.edge),
        ("TEST_CRATES", layout.test),
    ];
    let mut problems = Vec::new();
    for name in member_names {
        if *name == TOOLING {
            continue;
        }
        let listed_in: Vec<&str> = lists
            .iter()
            .filter(|(_, names)| names.contains(name))
            .map(|(list, _)| *list)
            .collect();
        match listed_in.as_slice() {
            [_] => {}
            [] => problems.push(format!(
                "CR-1: package `{name}` is in none of SANS_IO_CRATES, EDGE_CRATES and \
                 TEST_CRATES in xtask/src/crate_rules.rs; list it in the one that says what it \
                 holds: logic only, IO, or tests"
            )),
            _ => problems.push(format!(
                "CR-1: package `{name}` is in {} in xtask/src/crate_rules.rs; keep it in one",
                listed_in.join(" and ")
            )),
        }
    }
    for (list, names) in lists {
        for name in names {
            if !member_names.contains(name) {
                problems.push(format!(
                    "CR-1: {list} in xtask/src/crate_rules.rs lists `{name}`, which is not a \
                     workspace package; remove it"
                ));
            }
        }
    }
    problems
}

/// CR-2, CR-3, CR-5 and CR-10: the dependencies between workspace packages.
fn direction_problems(
    name: &str,
    workspace_dependencies: &[&Dependency],
    layout: &Layout,
) -> Vec<String> {
    let Some(allowed) = layout.allowed_dependencies(name) else {
        return vec![format!(
            "CR-2: package `{name}` has no entry in WORKSPACE_DEPS in xtask/src/crate_rules.rs; \
             add one listing the workspace packages it may depend on"
        )];
    };
    let mut problems = Vec::new();
    for dependency in workspace_dependencies {
        let on = dependency.name.as_str();
        if on == BINARY {
            problems.push(format!(
                "CR-5: `{name}` depends on `{BINARY}`; nothing depends on the binary package, \
                 so move the code `{name}` needs from `{BINARY}` into the crate it belongs to"
            ));
            continue;
        }
        if !allowed.contains(&on) {
            problems.push(format!(
                "CR-2: `{name}` depends on `{on}`, which its WORKSPACE_DEPS entry does not \
                 list (it lists {}); remove the dependency, or add `{on}` to the entry if the \
                 architecture has `{name}` depend on it",
                in_words(allowed)
            ));
        }
        if layout.sans_io.contains(&name) && !layout.sans_io.contains(&on) {
            problems.push(format!(
                "CR-3: `{name}` is sans-IO and depends on `{on}`, which is not; the code that \
                 needs `{on}` belongs in an edge crate or the binary"
            ));
        }
        if layout.test.contains(&on) && !layout.test.contains(&name) && dependency.is_used_by_code()
        {
            problems.push(format!(
                "CR-10: `{name}` depends on the test crate `{on}` outside its dev-dependencies; \
                 move it to `[dev-dependencies]`"
            ));
        }
    }
    problems
}

/// CR-4: an edge crate serves exactly one sans-IO crate.
fn edge_problems(
    name: &str,
    workspace_dependencies: &[&Dependency],
    layout: &Layout,
) -> Vec<String> {
    let served: Vec<&str> = workspace_dependencies
        .iter()
        .filter(|dependency| dependency.is_used_by_code())
        .map(|dependency| dependency.name.as_str())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    match served.as_slice() {
        [on] if layout.sans_io.contains(on) => Vec::new(),
        [on] => vec![format!(
            "CR-4: edge crate `{name}` depends on `{on}`, which is not sans-IO; an edge crate \
             serves the sans-IO crate it depends on, and composing edge crates is the binary's \
             job"
        )],
        _ => vec![format!(
            "CR-4: edge crate `{name}` has {} among its normal and build dependencies in the \
             workspace; an edge crate depends on exactly one, the sans-IO crate it serves, and \
             composing more is the binary's job",
            in_words(&served)
        )],
    }
}

/// CR-6: the package name and manifest location.
fn naming_problems(package: &Package, metadata: &Metadata) -> Vec<String> {
    let name = package.name.as_str();
    let mut problems = Vec::new();
    if !name.starts_with(PACKAGE_PREFIX) || name.contains('-') {
        problems.push(format!(
            "CR-6: package `{name}`: workspace package names start with `{PACKAGE_PREFIX}` and \
             use underscores, not hyphens; rename it"
        ));
    }
    let expected = format!("{CRATES_DIR}/{name}/Cargo.toml");
    let found = metadata.relative(&package.manifest_path);
    if found != expected {
        problems.push(format!(
            "CR-6: the manifest of `{name}` is `{found}`; move the package so it is `{expected}`"
        ));
    }
    problems
}

/// CR-7, CR-8 and CR-9: packages from outside the workspace that belong in
/// one place.
fn external_problems(package: &Package, layout: &Layout) -> Vec<String> {
    let name = package.name.as_str();
    let mut problems = Vec::new();
    for dependency in &package.dependencies {
        let on = dependency.name.as_str();
        if on == KEYRING && name != SECRETS_EDGE {
            problems.push(format!(
                "CR-7: `{name}` depends on `{KEYRING}`; the OS keyring is read and written in \
                 `{SECRETS_EDGE}` only, so call it from there"
            ));
        }
        if layout.edge.contains(&name) && FORMAT_PACKAGES.contains(&on) {
            problems.push(format!(
                "CR-8: edge crate `{name}` depends on `{on}`; file and wire formats are \
                 encoded and decoded in a sans-IO crate and the edge moves bytes, so move the \
                 code that uses `{on}` to the sans-IO crate `{name}` serves"
            ));
        }
        if on == DIRS && name != BINARY {
            problems.push(format!(
                "CR-9: `{name}` depends on `{DIRS}`; the binary finds the user's directories \
                 and hands them in as paths, so take the path as a parameter"
            ));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    //! Each test plants one violation in a fixture workspace laid out as the
    //! architecture plans it, and expects the check to name it.

    use super::*;
    use crate::fixture::{DiskWorkspace, Fixture, assert_problem};

    /// Two districts of the planned architecture, each a sans-IO crate and
    /// its edge crate, a test crate, and the binary composing them.
    const FIXTURE_LAYOUT: Layout = Layout {
        sans_io: &["same_registry", "same_secrets"],
        edge: &[BINARY, "same_registry_http", "same_secrets_os"],
        test: &["same_e2e"],
        workspace_deps: &[
            ("same_registry", &[]),
            ("same_secrets", &[]),
            ("same_registry_http", &["same_registry", "same_secrets_os"]),
            ("same_secrets_os", &["same_secrets", "same_e2e"]),
            (
                BINARY,
                &[
                    "same_registry",
                    "same_secrets",
                    "same_registry_http",
                    "same_secrets_os",
                ],
            ),
            ("same_e2e", &[]),
            (TOOLING, &[]),
        ],
        unsplit: &[],
    };

    /// The workspace of [`FIXTURE_LAYOUT`], which keeps every rule.
    fn planned() -> Fixture {
        Fixture::new()
            .member(BINARY)
            .member_in(TOOLING, Path::new(TOOLING))
            .member("same_registry")
            .member("same_secrets")
            .member("same_registry_http")
            .member("same_secrets_os")
            .member("same_e2e")
            .depends("same_registry", "serde_json")
            .depends("same_registry_http", "same_registry")
            .dev_depends("same_registry_http", "same_secrets_os")
            .depends("same_secrets_os", "same_secrets")
            .depends("same_secrets_os", KEYRING)
            .dev_depends("same_secrets_os", "same_e2e")
            .depends(BINARY, "same_registry_http")
            .depends(BINARY, "same_secrets_os")
            .depends(BINARY, "same_registry")
            .depends(BINARY, "same_secrets")
            .depends(BINARY, DIRS)
    }

    fn problems(fixture: &Fixture) -> Vec<String> {
        check_metadata(&fixture.metadata, &FIXTURE_LAYOUT)
    }

    #[test]
    fn real_tree_passes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        assert_eq!(check(root).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn planned_layout_passes() {
        assert_eq!(problems(&planned()), Vec::<String>::new());
    }

    #[test]
    fn real_cargo_metadata_reports_a_sans_io_crate_depending_on_an_edge_crate() {
        let layout = Layout {
            sans_io: &["same_secrets"],
            edge: &[BINARY, "same_secrets_os"],
            test: &[],
            workspace_deps: &[
                ("same_secrets", &["same_secrets_os"]),
                ("same_secrets_os", &["same_secrets"]),
                (BINARY, &["same_secrets", "same_secrets_os"]),
            ],
            unsplit: &[],
        };
        let mut workspace = DiskWorkspace::new();
        workspace
            .member("same_secrets")
            .member("same_secrets_os")
            .member(BINARY)
            .depends("same_secrets_os", "same_secrets")
            .dev_depends("same_secrets", "same_secrets_os")
            .depends(BINARY, "same_secrets")
            .depends(BINARY, "same_secrets_os")
            .write();
        let problems = check_workspace(workspace.root(), &layout).unwrap();
        assert_problem(
            &problems,
            &[
                "CR-3",
                "`same_secrets`",
                "`same_secrets_os`",
                "edge crate or the binary",
            ],
        );
        assert_eq!(problems.len(), 1, "{problems:#?}");
    }

    #[test]
    fn package_of_no_kind() {
        assert_problem(
            &problems(&planned().member("same_cache")),
            &["CR-1", "`same_cache`", "list it"],
        );
    }

    #[test]
    fn package_of_two_kinds() {
        let layout = Layout {
            edge: &[
                BINARY,
                "same_registry_http",
                "same_secrets_os",
                "same_registry",
            ],
            ..FIXTURE_LAYOUT
        };
        assert_problem(
            &check_metadata(&planned().metadata, &layout),
            &[
                "CR-1",
                "`same_registry`",
                "SANS_IO_CRATES and EDGE_CRATES",
                "keep it in one",
            ],
        );
    }

    #[test]
    fn listed_crate_that_does_not_exist() {
        let layout = Layout {
            sans_io: &["same_registry", "same_secrets", "same_mapping"],
            ..FIXTURE_LAYOUT
        };
        assert_problem(
            &check_metadata(&planned().metadata, &layout),
            &["CR-1", "SANS_IO_CRATES", "`same_mapping`", "remove it"],
        );
    }

    #[test]
    fn package_without_workspace_deps_entry() {
        let layout = Layout {
            sans_io: &["same_registry", "same_secrets", "same_mapping"],
            ..FIXTURE_LAYOUT
        };
        assert_problem(
            &check_metadata(&planned().member("same_mapping").metadata, &layout),
            &["CR-2", "`same_mapping`", "add one"],
        );
    }

    #[test]
    fn dependency_off_the_workspace_deps_entry() {
        assert_problem(
            &problems(&planned().depends("same_registry", "same_secrets")),
            &[
                "CR-2",
                "`same_registry` depends on `same_secrets`",
                "it lists no workspace package",
            ],
        );
    }

    #[test]
    fn sans_io_crate_dev_depending_on_an_edge_crate() {
        assert_problem(
            &problems(&planned().dev_depends("same_secrets", "same_secrets_os")),
            &[
                "CR-3",
                "`same_secrets`",
                "`same_secrets_os`",
                "edge crate or the binary",
            ],
        );
    }

    #[test]
    fn edge_crate_serving_two_crates() {
        assert_problem(
            &problems(&planned().build_depends("same_secrets_os", "same_registry")),
            &[
                "CR-4",
                "`same_secrets_os` has `same_registry`, `same_secrets` among",
                "exactly one",
            ],
        );
    }

    #[test]
    fn edge_crate_serving_no_crate() {
        assert_problem(
            &problems(&planned().without_dependency("same_registry_http", "same_registry")),
            &[
                "CR-4",
                "`same_registry_http` has no workspace package among",
                "exactly one",
            ],
        );
    }

    #[test]
    fn edge_crate_serving_an_edge_crate() {
        let fixture = planned()
            .without_dependency("same_registry_http", "same_registry")
            .depends("same_registry_http", "same_secrets_os");
        assert_problem(
            &problems(&fixture),
            &[
                "CR-4",
                "`same_registry_http` depends on `same_secrets_os`",
                "not sans-IO",
            ],
        );
    }

    #[test]
    fn dependency_on_the_binary() {
        assert_problem(
            &problems(&planned().dev_depends("same_registry_http", BINARY)),
            &["CR-5", "`same_registry_http` depends on `same`"],
        );
    }

    #[test]
    fn package_name_with_hyphens_or_another_prefix() {
        let found = problems(&planned().member("same-cache").member("cache"));
        assert_problem(&found, &["CR-6", "`same-cache`", "rename it"]);
        assert_problem(&found, &["CR-6", "`cache`", "rename it"]);
    }

    #[test]
    fn package_outside_the_crates_directory() {
        assert_problem(
            &problems(&planned().member_in("same_cache", Path::new("same_cache"))),
            &[
                "CR-6",
                "`same_cache` is `same_cache/Cargo.toml`",
                "move the package so it is `crates/same_cache/Cargo.toml`",
            ],
        );
    }

    #[test]
    fn keyring_outside_the_secrets_edge_crate() {
        assert_problem(
            &problems(&planned().depends("same_registry_http", KEYRING)),
            &["CR-7", "`same_registry_http` depends on `keyring`"],
        );
    }

    #[test]
    fn binary_with_a_format_package() {
        assert_problem(
            &problems(&planned().depends(BINARY, "serde_yml")),
            &["CR-8", "`same` depends on `serde_yml`"],
        );
    }

    #[test]
    fn edge_crate_with_a_format_package() {
        assert_problem(
            &problems(&planned().depends("same_registry_http", "serde_json")),
            &["CR-8", "`same_registry_http` depends on `serde_json`"],
        );
    }

    #[test]
    fn dirs_outside_the_binary() {
        assert_problem(
            &problems(&planned().depends("same_secrets_os", DIRS)),
            &["CR-9", "`same_secrets_os` depends on `dirs`"],
        );
    }

    #[test]
    fn test_crate_as_a_normal_dependency() {
        assert_problem(
            &problems(&planned().depends("same_secrets_os", "same_e2e")),
            &[
                "CR-10",
                "`same_secrets_os`",
                "`same_e2e`",
                "[dev-dependencies]",
            ],
        );
    }

    #[test]
    fn unsplit_package_is_exempt_from_cr_7_to_cr_9() {
        let layout = Layout {
            unsplit: &["same_registry_http"],
            ..FIXTURE_LAYOUT
        };
        let fixture = planned()
            .depends("same_registry_http", KEYRING)
            .depends("same_registry_http", "serde_yml")
            .depends("same_registry_http", DIRS);
        assert_eq!(
            check_metadata(&fixture.metadata, &layout),
            Vec::<String>::new()
        );
    }
}
