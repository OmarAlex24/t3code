//! Ported from `packages/contracts/src/clientRpcPermissions.ts` (Wave 1B lane F1-05).

use crate::auth::{AuthEnvironmentScope, AuthMcpClientAccess, mcp_client_scopes};
use crate::js::js_trim;

/// Errors from `client_rpc_required_scopes` when the payload fails to decode.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PermissionInputError {
    /// The payload for `method` does not decode as its TS schema.
    #[error("invalid input for {method}")]
    InvalidInput { method: String },
}

/// The optional `threadId` field: when present it must be a non-blank string after JS trim.
fn validate_thread_id(
    input: &serde_json::Map<String, serde_json::Value>,
    method: &str,
) -> Result<Option<String>, PermissionInputError> {
    let Some(thread_id) = input.get("threadId") else {
        return Ok(None);
    };
    let Some(thread_id) = thread_id.as_str() else {
        return Err(PermissionInputError::InvalidInput {
            method: method.to_owned(),
        });
    };
    if js_trim(thread_id).is_empty() {
        return Err(PermissionInputError::InvalidInput {
            method: method.to_owned(),
        });
    }
    Ok(Some(thread_id.to_owned()))
}

/// The scope an RPC method requires, in TS declaration order; the server still authorizes
/// every request, this table is only incremental client enforcement.
pub const CLIENT_GUARDED_RPC_SCOPES: &[(&str, AuthEnvironmentScope)] = &[
    (
        "provider.auth.removeMethod",
        AuthEnvironmentScope::ProvidersManage,
    ),
    (
        "provider.mcpSignIn.start",
        AuthEnvironmentScope::ProvidersManage,
    ),
    (
        "mcpGateway.signIn.start",
        AuthEnvironmentScope::ProvidersManage,
    ),
    (
        "mcpGateway.signIn.complete",
        AuthEnvironmentScope::ProvidersManage,
    ),
    ("mcpGateway.signOut", AuthEnvironmentScope::ProvidersManage),
    (
        "provider.mcpSignIn.complete",
        AuthEnvironmentScope::ProvidersManage,
    ),
    ("preview.close", AuthEnvironmentScope::PreviewOperate),
    (
        "preview.stopLocalServer",
        AuthEnvironmentScope::TerminalOperate,
    ),
    (
        "server.runStorageCleanup",
        AuthEnvironmentScope::SettingsWrite,
    ),
    (
        "server.reclaimDatabaseSpace",
        AuthEnvironmentScope::EnvironmentMaintain,
    ),
    (
        "server.checkOtlpEndpoint",
        AuthEnvironmentScope::SettingsWrite,
    ),
    (
        "server.checkSecretSource",
        AuthEnvironmentScope::SettingsWrite,
    ),
    (
        "server.listTextGeneratorModels",
        AuthEnvironmentScope::SettingsWrite,
    ),
    (
        "server.refreshProviders",
        AuthEnvironmentScope::OrchestrationRead,
    ),
    (
        "pullRequests.runAction",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "pullRequests.update",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "pullRequests.comment",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "pullRequests.updateComment",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "pullRequests.submitReview",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "pullRequests.replyToThread",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "pullRequests.setThreadResolution",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "pullRequests.setReaction",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "pullRequests.setFilesViewed",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "pullRequests.requestReviewers",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "pullRequests.setLabels",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    ("issues.create", AuthEnvironmentScope::SourceControlWrite),
    ("issues.comment", AuthEnvironmentScope::SourceControlWrite),
    ("issues.update", AuthEnvironmentScope::SourceControlWrite),
    ("issues.setState", AuthEnvironmentScope::SourceControlWrite),
    ("issues.react", AuthEnvironmentScope::SourceControlWrite),
    ("issueTrackers.connect", AuthEnvironmentScope::SettingsWrite),
    (
        "issueTrackers.bindProject",
        AuthEnvironmentScope::SettingsWrite,
    ),
    (
        "pullRequests.generateReviewGuide",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "projects.createFromThread",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "threads.moveWorkspace",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "sourceControl.cloneRepository",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "sourceControl.publishRepository",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "sourceControl.star",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "sourceControl.signInStart",
        AuthEnvironmentScope::SettingsWrite,
    ),
    (
        "sourceControl.signInWait",
        AuthEnvironmentScope::SettingsWrite,
    ),
    (
        "sourceControl.signInCancel",
        AuthEnvironmentScope::SettingsWrite,
    ),
    (
        "projectClone.start",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "projectClone.cancel",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "projectClone.retry",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    ("vcs.pull", AuthEnvironmentScope::SourceControlWrite),
    (
        "git.runStackedAction",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "git.preparePullRequestThread",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "vcs.createWorktree",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "vcs.removeWorktree",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "workspace.addTaskFolderRepository",
        AuthEnvironmentScope::SourceControlWrite,
    ),
    (
        "workspace.approveLayoutCommands",
        AuthEnvironmentScope::TerminalOperate,
    ),
    ("vcs.createRef", AuthEnvironmentScope::SourceControlWrite),
    ("vcs.switchRef", AuthEnvironmentScope::SourceControlWrite),
    ("vcs.init", AuthEnvironmentScope::SourceControlWrite),
    (
        "server.prepareTriage",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "scheduledTasks.upsert",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "scheduledTasks.setEnabled",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "scheduledTasks.delete",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "scheduledTasks.runNow",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "scheduledTasks.rotateWebhookToken",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "orchestration.stopWorkflow",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "workflows.answer",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "workflows.resume",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "workflows.cancel",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "workflows.saveDefinition",
        AuthEnvironmentScope::TerminalOperate,
    ),
    (
        "workflows.deleteDefinition",
        AuthEnvironmentScope::TerminalOperate,
    ),
    (
        "orchestration.forceStopThread",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    ("guestShare.create", AuthEnvironmentScope::AccessWrite),
    ("peerLinks.link", AuthEnvironmentScope::AccessWrite),
    ("peerLinks.unlink", AuthEnvironmentScope::AccessWrite),
    ("peerLinks.answerRequest", AuthEnvironmentScope::AccessWrite),
    ("peerLinks.pairClient", AuthEnvironmentScope::AccessWrite),
    ("peerLinks.pairLink", AuthEnvironmentScope::AccessWrite),
    (
        "threadHandoff.start",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "threadHandoff.cancel",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "threadHandoff.adopt",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
    (
        "agentFeedback.answerRequest",
        AuthEnvironmentScope::OrchestrationOperate,
    ),
];

/// The scopes `clientRpcRequiredScopes` returns for the methods it special-cases without an
/// input: handing out access takes holding it, and checking a secret source applies it.
const SPECIAL_CASE_SCOPES: &[(&str, &[AuthEnvironmentScope])] = &[
    (
        "guestShare.create",
        &[
            AuthEnvironmentScope::AccessWrite,
            AuthEnvironmentScope::OrchestrationRead,
        ],
    ),
    (
        "server.checkSecretSource",
        &[
            AuthEnvironmentScope::SettingsWrite,
            AuthEnvironmentScope::ProvidersManage,
        ],
    ),
];

/// The scopes a client needs for `method`, following the TS `clientRpcRequiredScopes`.
///
/// Payload-dependent branches (`git.preparePullRequestThread`, `git.runStackedAction` and
/// `peerLinks.pairLink` with a payload) fail closed when the payload does not decode.
pub fn client_rpc_required_scopes(
    method: &str,
    input: Option<&serde_json::Value>,
) -> Result<Vec<AuthEnvironmentScope>, PermissionInputError> {
    if method == "git.preparePullRequestThread"
        && let Some(input) = input
    {
        let invalid = || PermissionInputError::InvalidInput {
            method: method.to_owned(),
        };
        let Some(input) = input.as_object() else {
            return Err(invalid());
        };
        let mode = input.get("mode").and_then(serde_json::Value::as_str);
        let Some(mode) = mode.filter(|mode| *mode == "local" || *mode == "worktree") else {
            return Err(invalid());
        };
        let thread_id = validate_thread_id(input, method)?;
        if mode == "worktree" && thread_id.is_some() {
            return Ok(vec![
                AuthEnvironmentScope::SourceControlWrite,
                AuthEnvironmentScope::OrchestrationOperate,
            ]);
        }
    }
    if method == "git.runStackedAction"
        && let Some(input) = input
    {
        let invalid = || PermissionInputError::InvalidInput {
            method: method.to_owned(),
        };
        let Some(input) = input.as_object() else {
            return Err(invalid());
        };
        let action = input.get("action").and_then(serde_json::Value::as_str);
        let Some(action) = action else {
            return Err(invalid());
        };
        let thread_id = validate_thread_id(input, method)?;
        if thread_id.is_some() && (action == "create_pr" || action == "commit_push_pr") {
            return Ok(vec![
                AuthEnvironmentScope::SourceControlWrite,
                AuthEnvironmentScope::OrchestrationRead,
            ]);
        }
    }
    // Handing out access takes holding it: the caller gets back a credential it can spend itself.
    if method == "peerLinks.pairLink"
        && let Some(input) = input
    {
        let access = input
            .get("access")
            .and_then(|access| serde_json::from_value::<AuthMcpClientAccess>(access.clone()).ok());
        let Some(access) = access else {
            return Err(PermissionInputError::InvalidInput {
                method: method.to_owned(),
            });
        };
        let mut scopes = vec![AuthEnvironmentScope::AccessWrite];
        scopes.extend(mcp_client_scopes(access));
        return Ok(scopes);
    }
    if let Some((_, scopes)) = SPECIAL_CASE_SCOPES.iter().find(|(name, _)| *name == method) {
        return Ok(scopes.to_vec());
    }
    Ok(CLIENT_GUARDED_RPC_SCOPES
        .iter()
        .find(|(name, _)| *name == method)
        .map_or_else(Vec::new, |(_, scope)| vec![*scope]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarded_methods_resolve_to_their_single_scope() {
        assert_eq!(
            client_rpc_required_scopes("provider.auth.removeMethod", None).unwrap(),
            vec![AuthEnvironmentScope::ProvidersManage]
        );
        assert_eq!(
            client_rpc_required_scopes("preview.close", None).unwrap(),
            vec![AuthEnvironmentScope::PreviewOperate]
        );
    }

    #[test]
    fn special_cases_return_their_scope_lists() {
        assert_eq!(
            client_rpc_required_scopes("guestShare.create", None).unwrap(),
            vec![
                AuthEnvironmentScope::AccessWrite,
                AuthEnvironmentScope::OrchestrationRead
            ]
        );
        assert_eq!(
            client_rpc_required_scopes("server.checkSecretSource", None).unwrap(),
            vec![
                AuthEnvironmentScope::SettingsWrite,
                AuthEnvironmentScope::ProvidersManage
            ]
        );
    }

    #[test]
    fn unknown_methods_need_no_scope() {
        assert!(
            client_rpc_required_scopes("server.getConfig", None)
                .unwrap()
                .is_empty()
        );
        assert!(client_rpc_required_scopes("", None).unwrap().is_empty());
        assert!(
            client_rpc_required_scopes("unknown.method", None)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn pair_link_requires_access_write_plus_held_scopes() {
        let full = serde_json::json!({"environmentId": "e", "access": "full-access"});
        assert_eq!(
            client_rpc_required_scopes("peerLinks.pairLink", Some(&full)).unwrap(),
            vec![
                AuthEnvironmentScope::AccessWrite,
                AuthEnvironmentScope::OrchestrationRead,
                AuthEnvironmentScope::OrchestrationOperate,
                AuthEnvironmentScope::SettingsWrite,
                AuthEnvironmentScope::SourceControlWrite,
            ]
        );
        let read_only = serde_json::json!({"environmentId": "e", "access": "read-only"});
        assert_eq!(
            client_rpc_required_scopes("peerLinks.pairLink", Some(&read_only)).unwrap(),
            vec![
                AuthEnvironmentScope::AccessWrite,
                AuthEnvironmentScope::OrchestrationRead,
            ]
        );
    }

    #[test]
    fn pair_link_with_invalid_access_fails_closed() {
        let root = serde_json::json!({"environmentId": "e", "access": "root"});
        assert_eq!(
            client_rpc_required_scopes("peerLinks.pairLink", Some(&root)),
            Err(PermissionInputError::InvalidInput {
                method: "peerLinks.pairLink".to_owned()
            })
        );
        let missing = serde_json::json!({"environmentId": "e"});
        assert_eq!(
            client_rpc_required_scopes("peerLinks.pairLink", Some(&missing)),
            Err(PermissionInputError::InvalidInput {
                method: "peerLinks.pairLink".to_owned()
            })
        );
    }

    #[test]
    fn prepare_pull_request_thread_escalates_only_for_worktree_threads() {
        let worktree = serde_json::json!({
            "cwd": "/r", "reference": "1", "mode": "worktree", "threadId": "t-1"
        });
        assert_eq!(
            client_rpc_required_scopes("git.preparePullRequestThread", Some(&worktree)).unwrap(),
            vec![
                AuthEnvironmentScope::SourceControlWrite,
                AuthEnvironmentScope::OrchestrationOperate,
            ]
        );
        let local = serde_json::json!({
            "cwd": "/r", "reference": "1", "mode": "local", "threadId": "t-1"
        });
        assert_eq!(
            client_rpc_required_scopes("git.preparePullRequestThread", Some(&local)).unwrap(),
            vec![AuthEnvironmentScope::SourceControlWrite]
        );
        let bad_mode = serde_json::json!({
            "cwd": "/r", "reference": "1", "mode": "nope"
        });
        assert_eq!(
            client_rpc_required_scopes("git.preparePullRequestThread", Some(&bad_mode)),
            Err(PermissionInputError::InvalidInput {
                method: "git.preparePullRequestThread".to_owned()
            })
        );
        let blank_thread = serde_json::json!({
            "cwd": "/r", "reference": "1", "mode": "worktree", "threadId": "  "
        });
        assert!(
            client_rpc_required_scopes("git.preparePullRequestThread", Some(&blank_thread))
                .is_err()
        );
    }

    #[test]
    fn run_stacked_action_escalates_only_for_pr_actions_with_threads() {
        let pr = serde_json::json!({
            "actionId": "a", "cwd": "/r", "action": "commit_push_pr", "threadId": "t-1"
        });
        assert_eq!(
            client_rpc_required_scopes("git.runStackedAction", Some(&pr)).unwrap(),
            vec![
                AuthEnvironmentScope::SourceControlWrite,
                AuthEnvironmentScope::OrchestrationRead,
            ]
        );
        let commit = serde_json::json!({
            "actionId": "a", "cwd": "/r", "action": "commit", "threadId": "t-1"
        });
        assert_eq!(
            client_rpc_required_scopes("git.runStackedAction", Some(&commit)).unwrap(),
            vec![AuthEnvironmentScope::SourceControlWrite]
        );
        let no_action = serde_json::json!({"actionId": "a", "cwd": "/r"});
        assert_eq!(
            client_rpc_required_scopes("git.runStackedAction", Some(&no_action)),
            Err(PermissionInputError::InvalidInput {
                method: "git.runStackedAction".to_owned()
            })
        );
    }
}
