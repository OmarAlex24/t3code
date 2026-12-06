//! Sorts a changed file by its path alone, using common naming conventions.

use std::sync::LazyLock;

/// The kind a changed file sorts into, from its path alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangedFileKind {
    /// Application logic.
    Code,
    /// Tests themselves.
    Tests,
    /// Test support: mocks, fixtures, snapshots.
    Mocks,
    /// Lockfiles and build output.
    Generated,
    /// Prose: Markdown, plain text.
    Docs,
}

/// Added and removed line counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct ChangeCounts {
    /// Lines added.
    pub additions: u64,
    /// Lines removed.
    pub deletions: u64,
}

/// Per-kind totals of a change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct ChangeBreakdown {
    /// Code totals.
    pub code: ChangeCounts,
    /// Tests totals.
    pub tests: ChangeCounts,
    /// Mocks totals.
    pub mocks: ChangeCounts,
    /// Generated totals.
    pub generated: ChangeCounts,
    /// Docs totals.
    pub docs: ChangeCounts,
}

/// One changed file as it arrives from Git.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct ChangedFile {
    /// Repo-relative path; `/` is the only separator.
    pub path: String,
    /// Lines added.
    pub additions: u64,
    /// Lines removed.
    pub deletions: u64,
}

static GENERATED_FILES: LazyLock<[&str; 20]> = LazyLock::new(|| {
    [
        "bun.lock",
        "bun.lockb",
        "cargo.lock",
        "composer.lock",
        "deno.lock",
        "flake.lock",
        "gemfile.lock",
        "go.sum",
        "gradle.lockfile",
        "mix.lock",
        "npm-shrinkwrap.json",
        "package-lock.json",
        "packages.lock.json",
        "pipfile.lock",
        "pnpm-lock.yaml",
        "podfile.lock",
        "poetry.lock",
        "pubspec.lock",
        "uv.lock",
        "yarn.lock",
    ]
});

/// Compiles a static pattern, mapping a construction failure to never matching.
fn byte_regex(pattern: &str) -> Option<regex::bytes::Regex> {
    regex::bytes::Regex::new(pattern).ok()
}

/// Compiles a static case-sensitive pattern, mapping a failure to never matching.
fn text_regex(pattern: &str) -> Option<regex::Regex> {
    regex::Regex::new(pattern).ok()
}

/// Matches a byte pattern, treating a missing pattern as no match.
fn byte_matches(pattern: Option<&regex::bytes::Regex>, text: &[u8]) -> bool {
    pattern.as_ref().is_some_and(|regex| regex.is_match(text))
}

/// Matches a text pattern, treating a missing pattern as no match.
fn text_matches(pattern: Option<&regex::Regex>, text: &str) -> bool {
    pattern.as_ref().is_some_and(|regex| regex.is_match(text))
}

// JS `/i` without `u` folds ASCII letters only, so `ſ` must not match `s`.
static GENERATED_NAME: LazyLock<Option<regex::bytes::Regex>> = LazyLock::new(|| {
    byte_regex(
        r"(?i-u)(\.generated\.|\.gen\.|\.g\.dart$|\.pb\.go$|_pb2(_grpc)?\.py$|\.pb\.(cc|h)$|\.min\.(js|css)$|\.([cm]?js|jsx|d\.[cm]?ts|css)\.map$)",
    )
});
static GENERATED_DIRS: LazyLock<[&str; 3]> =
    LazyLock::new(|| ["__generated__", "_generated", "generated"]);

static MOCK_NAME: LazyLock<Option<regex::bytes::Regex>> =
    LazyLock::new(|| byte_regex(r"(?i-u)(\.snap$|\.(mocks?|fixtures?|stubs?|fakes?)\.[^.]+$)"));
// Case-sensitive after the prefix: `MockClock.ts` is a mock, `Mockup.ts` is not.
static MOCK_PREFIX: LazyLock<Option<regex::Regex>> =
    LazyLock::new(|| text_regex(r"^([Mm]ocks?|[Ff]ixtures?|[Ss]tubs?|[Ff]akes?)([-_.A-Z]|$)"));
static MOCK_DIRS: LazyLock<[&str; 10]> = LazyLock::new(|| {
    [
        "__fixtures__",
        "__mocks__",
        "__snapshots__",
        "fakes",
        "fixture",
        "fixtures",
        "mock",
        "mocks",
        "stubs",
        "testdata",
    ]
});

static TEST_NAME: LazyLock<Option<regex::bytes::Regex>> = LazyLock::new(|| {
    byte_regex(
        r"(?i-u)(\.(test|spec|e2e|eval|stories)\.[^.]+$|\.(test|spec)-d\.[cm]?[jt]sx?$|\.cy\.[cm]?[jt]sx?$|_(tests?|spec)\.[^.]+$|^test_.+\.py$|^conftest\.py$|^(vitest|jest)\.setup\.[^.]+$)",
    )
});
// Case-sensitive: `FooTest.java` is a test class, `Latest.java` is not.
static CLASS_TEST_NAME: LazyLock<Option<regex::Regex>> =
    LazyLock::new(|| text_regex(r"(Tests?|Spec)\.(java|kt|kts|scala|groovy|cs|php|swift|m)$"));
static TEST_DIRS: LazyLock<[&str; 9]> = LazyLock::new(|| {
    [
        "__tests__",
        "__test__",
        "cypress",
        "e2e",
        "evals",
        "spec",
        "specs",
        "test",
        "tests",
    ]
});

static DOCS_NAME: LazyLock<Option<regex::bytes::Regex>> =
    LazyLock::new(|| byte_regex(r"(?i-u)\.(md|mdx|markdown|rst|adoc|txt)$"));
// Plain-text files that tools read as config or input, not prose.
static NOT_DOCS_NAME: LazyLock<Option<regex::bytes::Regex>> = LazyLock::new(|| {
    byte_regex(r"(?i-u)^(requirements.*|constraints.*|CMakeLists|robots|llms)\.txt$")
});

/// Classifies one changed file by its path alone.
#[must_use]
pub fn classify_changed_file(path: &str) -> ChangedFileKind {
    let segments: Vec<&str> = path.split('/').collect();
    let name = segments.last().copied().unwrap_or("");
    let name_bytes = name.as_bytes();
    let dirs: Vec<String> = segments[..segments.len().saturating_sub(1)]
        .iter()
        .map(|segment| segment.to_lowercase())
        .collect();
    let in_dirs = |set: &[&str]| dirs.iter().any(|dir| set.contains(&dir.as_str()));
    if GENERATED_FILES.contains(&name.to_lowercase().as_str())
        || byte_matches(GENERATED_NAME.as_ref(), name_bytes)
        || in_dirs(&GENERATED_DIRS[..])
    {
        return ChangedFileKind::Generated;
    }
    if byte_matches(MOCK_NAME.as_ref(), name_bytes)
        || text_matches(MOCK_PREFIX.as_ref(), name)
        || in_dirs(&MOCK_DIRS[..])
    {
        return ChangedFileKind::Mocks;
    }
    if byte_matches(TEST_NAME.as_ref(), name_bytes)
        || text_matches(CLASS_TEST_NAME.as_ref(), name)
        || in_dirs(&TEST_DIRS[..])
    {
        return ChangedFileKind::Tests;
    }
    if byte_matches(DOCS_NAME.as_ref(), name_bytes)
        && !byte_matches(NOT_DOCS_NAME.as_ref(), name_bytes)
    {
        return ChangedFileKind::Docs;
    }
    ChangedFileKind::Code
}

/// Whether a changed file is a test or test support.
#[must_use]
pub fn is_test_changed_file(path: &str) -> bool {
    matches!(
        classify_changed_file(path),
        ChangedFileKind::Tests | ChangedFileKind::Mocks
    )
}

/// Sums additions and deletions per file kind.
#[must_use]
pub fn summarize_changed_files(files: &[ChangedFile]) -> ChangeBreakdown {
    let mut breakdown = ChangeBreakdown::default();
    for file in files {
        let bucket = match classify_changed_file(&file.path) {
            ChangedFileKind::Code => &mut breakdown.code,
            ChangedFileKind::Tests => &mut breakdown.tests,
            ChangedFileKind::Mocks => &mut breakdown.mocks,
            ChangedFileKind::Generated => &mut breakdown.generated,
            ChangedFileKind::Docs => &mut breakdown.docs,
        };
        bucket.additions = bucket.additions.saturating_add(file.additions);
        bucket.deletions = bucket.deletions.saturating_add(file.deletions);
    }
    breakdown
}
