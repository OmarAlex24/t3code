//! Ported from `packages/contracts/src/clientRpcPermissions.ts` (Wave 1B lane F1-05).

use crate::auth::AuthEnvironmentScope;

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
/// The input-dependent branches (`git.preparePullRequestThread`, `git.runStackedAction` and
/// `peerLinks.pairLink` with a payload) need schemas owned by other lanes; with no input they
/// fall through to this table, which is what the golden fixture exercises.
#[must_use]
pub fn client_rpc_required_scopes(method: &str) -> Vec<AuthEnvironmentScope> {
    if let Some((_, scopes)) = SPECIAL_CASE_SCOPES.iter().find(|(name, _)| *name == method) {
        return scopes.to_vec();
    }
    CLIENT_GUARDED_RPC_SCOPES
        .iter()
        .find(|(name, _)| *name == method)
        .map_or_else(Vec::new, |(_, scope)| vec![*scope])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarded_methods_resolve_to_their_single_scope() {
        assert_eq!(
            client_rpc_required_scopes("provider.auth.removeMethod"),
            vec![AuthEnvironmentScope::ProvidersManage]
        );
        assert_eq!(
            client_rpc_required_scopes("preview.close"),
            vec![AuthEnvironmentScope::PreviewOperate]
        );
    }

    #[test]
    fn special_cases_return_their_scope_lists() {
        assert_eq!(
            client_rpc_required_scopes("guestShare.create"),
            vec![
                AuthEnvironmentScope::AccessWrite,
                AuthEnvironmentScope::OrchestrationRead
            ]
        );
        assert_eq!(
            client_rpc_required_scopes("server.checkSecretSource"),
            vec![
                AuthEnvironmentScope::SettingsWrite,
                AuthEnvironmentScope::ProvidersManage
            ]
        );
    }

    #[test]
    fn unknown_methods_need_no_scope() {
        assert!(client_rpc_required_scopes("server.getConfig").is_empty());
        assert!(client_rpc_required_scopes("").is_empty());
        assert!(client_rpc_required_scopes("unknown.method").is_empty());
    }
}
