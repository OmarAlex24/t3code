//! The thread details card's Git rows: the quick action the `Commit, push & PR` split runs
//! (`resolveQuickAction`), the actions its menu offers (`buildMenuItems`) and the totals the
//! `Changes` row counts (`resolveChangesTotals`), from `GitActionsControl.logic.ts`.

use crate::wire::VcsStatusSummary;

/// What a Git control does when pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitActionKind {
    /// Commit the working tree.
    Commit,
    /// Commit, then push.
    CommitPush,
    /// Commit, push and open a change request.
    CommitPushPr,
    /// Push the branch.
    Push,
    /// Push and open a change request.
    CreatePr,
    /// Pull from the upstream (`run_pull`).
    Pull,
    /// Publish the repository to a forge (`open_publish`).
    Publish,
    /// Nothing to run; the control explains why (`show_hint`).
    Hint,
}

/// The glyph a Git control draws (`GitQuickActionIcon`, `GitActionItemIcon`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitActionIcon {
    /// `GitCommitIcon`.
    Commit,
    /// `CloudUploadIcon`.
    Push,
    /// `CloudDownloadIcon`.
    Pull,
    /// The forge's own mark (GitHub's, say), or the pull request glyph.
    SourceControl,
    /// `InfoIcon`.
    Info,
}

/// The `Commit, push & PR` split's primary half (`GitQuickAction`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitQuickAction {
    /// Its words.
    pub label: String,
    /// Whether it can be pressed.
    pub disabled: bool,
    /// What it does.
    pub kind: GitActionKind,
    /// Its glyph.
    pub icon: GitActionIcon,
    /// Why it cannot run, for a disabled one.
    pub hint: Option<String>,
}

/// One row of the split's menu (`GitActionMenuItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitMenuItem {
    /// `commit`, `push` or `pr`.
    pub id: &'static str,
    /// Its words.
    pub label: String,
    /// Whether it can be chosen.
    pub disabled: bool,
    /// Its glyph.
    pub icon: GitActionIcon,
}

/// The `Changes` row: lines added and deleted, and what they are counted against.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangesTotals {
    /// Added lines.
    pub insertions: u64,
    /// Deleted lines.
    pub deletions: u64,
    /// The base ref (`vs origin/main`); `None` counts the uncommitted changes.
    pub base_ref: Option<String>,
}

impl ChangesTotals {
    /// The muted words after `Changes`: `vs <ref>` or `Uncommitted`.
    #[must_use]
    pub fn base_label(&self) -> String {
        self.base_ref
            .as_ref()
            .map_or_else(|| "Uncommitted".to_owned(), |base| format!("vs {base}"))
    }
}

/// `changeRequestTermKind`: what the forge calls a change request, short.
#[must_use]
pub fn change_request_term(status: &VcsStatusSummary) -> &'static str {
    match status
        .source_control_provider
        .as_ref()
        .map(|provider| provider.kind.as_str())
    {
        Some("gitlab") => "MR",
        _ => "PR",
    }
}

fn action(label: &str, kind: GitActionKind, icon: GitActionIcon) -> GitQuickAction {
    GitQuickAction {
        label: label.to_owned(),
        disabled: false,
        kind,
        icon,
        hint: None,
    }
}

/// A disabled quick action whose glyph follows its words, as `GitQuickActionIcon` matches a
/// `show_hint` label.
fn hint(label: &str, why: &str) -> GitQuickAction {
    GitQuickAction {
        label: label.to_owned(),
        disabled: true,
        kind: GitActionKind::Hint,
        icon: match label {
            "Commit" => GitActionIcon::Commit,
            "Push" => GitActionIcon::Push,
            _ => GitActionIcon::Info,
        },
        hint: Some(why.to_owned()),
    }
}

/// `resolveQuickAction`: what the split's primary half offers for `status`.
#[must_use]
pub fn quick_action(status: Option<&VcsStatusSummary>, busy: bool) -> GitQuickAction {
    use GitActionIcon as Icon;
    use GitActionKind as Kind;
    if busy {
        return hint("Commit", "Git action in progress.");
    }
    let Some(status) = status else {
        return hint("Commit", "Git status is unavailable.");
    };
    let term = change_request_term(status);
    let has_open_pr = status.pr.as_ref().is_some_and(|pr| pr.state == "open");
    let ahead = status.ahead_count > 0;
    let behind = status.behind_count > 0;
    if status.ref_name.is_none() {
        let request = if term == "MR" {
            "merge request"
        } else {
            "pull request"
        };
        return hint(
            "Commit",
            &format!("Create and checkout a ref before pushing or opening a {request}."),
        );
    }
    if status.has_working_tree_changes {
        if behind || (!status.has_upstream && !status.has_primary_remote) {
            return action("Commit", Kind::Commit, Icon::Commit);
        }
        if has_open_pr || status.is_default_ref {
            return action("Commit & push", Kind::CommitPush, Icon::Push);
        }
        return action(
            &format!("Commit, push & {term}"),
            Kind::CommitPushPr,
            Icon::SourceControl,
        );
    }
    if !status.has_upstream {
        if !status.has_primary_remote {
            return action("Publish repository", Kind::Publish, Icon::Push);
        }
        if !ahead {
            return if has_open_pr {
                hint("Commit", "Branch is up to date. No action needed.")
            } else {
                hint("Push", "No local commits to push.")
            };
        }
        if has_open_pr || status.is_default_ref {
            return action("Push", Kind::Push, Icon::Push);
        }
        return action(
            &format!("Push & create {term}"),
            Kind::CreatePr,
            Icon::SourceControl,
        );
    }
    if ahead && behind {
        return hint(
            "Sync ref",
            "Branch has diverged from upstream. Rebase/merge first.",
        );
    }
    if behind {
        return action("Pull", Kind::Pull, Icon::Pull);
    }
    if ahead {
        if has_open_pr || status.is_default_ref {
            return action("Push", Kind::Push, Icon::Push);
        }
        return action(
            &format!("Push & create {term}"),
            Kind::CreatePr,
            Icon::SourceControl,
        );
    }
    let default_delta = status.ahead_of_default_count.unwrap_or(status.ahead_count) > 0;
    if !has_open_pr && default_delta && !status.is_default_ref {
        return action(
            &format!("Create {term}"),
            Kind::CreatePr,
            Icon::SourceControl,
        );
    }
    hint("Commit", "Branch is up to date. No action needed.")
}

/// `buildMenuItems`: Commit, then Push and Create PR when there is a remote to push to.
#[must_use]
pub fn menu_items(status: Option<&VcsStatusSummary>, busy: bool) -> Vec<GitMenuItem> {
    let Some(status) = status else {
        return Vec::new();
    };
    let has_branch = status.ref_name.is_some();
    let has_open_pr = status.pr.as_ref().is_some_and(|pr| pr.state == "open");
    let behind = status.behind_count > 0;
    let default_delta = status.ahead_of_default_count.unwrap_or(status.ahead_count) > 0;
    let reaches_remote = status.has_upstream || status.has_primary_remote;
    let can_push = !busy && has_branch && !behind && status.ahead_count > 0 && reaches_remote;
    let can_create_pr =
        !busy && has_branch && !has_open_pr && default_delta && !behind && reaches_remote;
    let mut items = vec![GitMenuItem {
        id: "commit",
        label: "Commit".to_owned(),
        disabled: busy || !status.has_working_tree_changes,
        icon: GitActionIcon::Commit,
    }];
    if !status.has_primary_remote {
        return items;
    }
    items.push(GitMenuItem {
        id: "push",
        label: "Push".to_owned(),
        disabled: !can_push,
        icon: GitActionIcon::Push,
    });
    if !has_open_pr {
        items.push(GitMenuItem {
            id: "pr",
            label: format!("Create {}", change_request_term(status)),
            disabled: !can_create_pr,
            icon: GitActionIcon::SourceControl,
        });
    }
    items
}

/// `resolveChangesTotals` from the status alone: the branch's totals against its base while it
/// has any, else the uncommitted ones, else whichever the server sent.
#[must_use]
pub fn changes_totals(status: &VcsStatusSummary) -> ChangesTotals {
    let tree = ChangesTotals {
        insertions: status.working_tree.insertions,
        deletions: status.working_tree.deletions,
        base_ref: None,
    };
    let branch = status.branch_changes.as_ref().map(|branch| ChangesTotals {
        insertions: branch.insertions,
        deletions: branch.deletions,
        base_ref: branch.base_ref.clone(),
    });
    match branch {
        Some(branch) if branch.insertions > 0 || branch.deletions > 0 => branch,
        _ if tree.insertions > 0 || tree.deletions > 0 => tree,
        Some(branch) => branch,
        None => tree,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{GitActionIcon, GitActionKind, changes_totals, menu_items, quick_action};
    use crate::wire::VcsStatusSummary;

    fn status(overrides: &Value) -> VcsStatusSummary {
        let mut status = json!({
            "isRepo": true, "hasPrimaryRemote": true, "isDefaultRef": false,
            "refName": "t3/share-links", "hasWorkingTreeChanges": false,
            "workingTree": { "files": [], "insertions": 0, "deletions": 0 },
            "hasUpstream": true, "aheadCount": 0, "behindCount": 0, "pr": null,
            "sourceControlProvider": { "kind": "github", "name": "GitHub", "baseUrl": "" }
        });
        for (key, value) in overrides.as_object().into_iter().flatten() {
            status[key] = value.clone();
        }
        serde_json::from_value(status).expect("a status")
    }

    #[test]
    fn the_quick_action_follows_resolve_quick_action() {
        let cases = [
            (
                "dirty feature branch",
                json!({ "hasWorkingTreeChanges": true }),
                "Commit, push & PR",
                GitActionKind::CommitPushPr,
            ),
            (
                "dirty on gitlab",
                json!({ "hasWorkingTreeChanges": true,
                        "sourceControlProvider": { "kind": "gitlab", "name": "GitLab" } }),
                "Commit, push & MR",
                GitActionKind::CommitPushPr,
            ),
            (
                "dirty default branch",
                json!({ "hasWorkingTreeChanges": true, "isDefaultRef": true }),
                "Commit & push",
                GitActionKind::CommitPush,
            ),
            (
                "dirty and behind",
                json!({ "hasWorkingTreeChanges": true, "behindCount": 1 }),
                "Commit",
                GitActionKind::Commit,
            ),
            (
                "clean and behind",
                json!({ "behindCount": 2 }),
                "Pull",
                GitActionKind::Pull,
            ),
            (
                "ahead without a PR",
                json!({ "aheadCount": 1 }),
                "Push & create PR",
                GitActionKind::CreatePr,
            ),
            (
                "diverged",
                json!({ "aheadCount": 1, "behindCount": 1 }),
                "Sync ref",
                GitActionKind::Hint,
            ),
            (
                "no remote at all",
                json!({ "hasUpstream": false, "hasPrimaryRemote": false }),
                "Publish repository",
                GitActionKind::Publish,
            ),
            ("up to date", json!({}), "Commit", GitActionKind::Hint),
        ];
        for (name, overrides, label, kind) in &cases {
            let action = quick_action(Some(&status(overrides)), false);
            assert_eq!(
                (action.label.as_str(), action.kind),
                (*label, *kind),
                "case {name}"
            );
            assert_eq!(action.disabled, *kind == GitActionKind::Hint, "case {name}");
        }
        assert!(!cases.is_empty());
        let busy = quick_action(Some(&status(&json!({}))), true);
        assert_eq!(busy.hint.as_deref(), Some("Git action in progress."));
        assert_eq!(quick_action(None, false).icon, GitActionIcon::Commit);
    }

    #[test]
    fn the_menu_offers_commit_push_and_create_pr() {
        let items = menu_items(
            Some(&status(
                &json!({ "hasWorkingTreeChanges": true, "aheadCount": 1 }),
            )),
            false,
        );
        let shown: Vec<(&str, bool)> = items
            .iter()
            .map(|item| (item.label.as_str(), item.disabled))
            .collect();
        assert_eq!(
            shown,
            [("Commit", false), ("Push", false), ("Create PR", false)]
        );
        let open_pr = menu_items(Some(&status(&json!({ "pr": { "state": "open" } }))), false);
        assert_eq!(open_pr.len(), 2, "an open PR drops Create PR");
        let local = menu_items(Some(&status(&json!({ "hasPrimaryRemote": false }))), false);
        assert_eq!(local.len(), 1, "only Commit without a remote");
        assert!(menu_items(None, false).is_empty());
    }

    #[test]
    fn changes_count_the_branch_against_its_base_before_the_working_tree() {
        let branch = changes_totals(&status(&json!({
            "workingTree": { "files": [], "insertions": 1, "deletions": 0 },
            "branchChanges": { "baseRef": "origin/main", "insertions": 4, "deletions": 0 }
        })));
        assert_eq!((branch.insertions, branch.deletions), (4, 0));
        assert_eq!(branch.base_label(), "vs origin/main");
        let tree = changes_totals(&status(&json!({
            "workingTree": { "files": [], "insertions": 3, "deletions": 2 },
            "branchChanges": { "baseRef": "origin/main", "insertions": 0, "deletions": 0 }
        })));
        assert_eq!((tree.insertions, tree.deletions), (3, 2));
        assert_eq!(tree.base_label(), "Uncommitted");
        let clean = changes_totals(&status(&json!({
            "branchChanges": { "baseRef": "origin/main", "insertions": 0, "deletions": 0 }
        })));
        assert_eq!(
            clean.base_label(),
            "vs origin/main",
            "a clean branch keeps its base"
        );
    }
}
