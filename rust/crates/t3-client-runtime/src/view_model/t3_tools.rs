//! `T3_MCP_TOOLS` from `packages/shared/src/t3McpToolPresentation.ts`, entry for entry: each T3
//! MCP tool's labels (action, running, completed, detail), its summary action and its icon.

use super::work_log::WorkIcon;

/// One T3 MCP tool's presentation (`T3McpToolDefinition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct T3Tool {
    /// `[action, running, completed, detail]`: "Watch", "Watching", "Watching", "a pull request".
    pub labels: [&'static str; 4],
    /// The summary action (`T3McpToolSummaryAction`).
    pub action: &'static str,
    /// The row's icon.
    pub icon: WorkIcon,
}

/// `PULL_REQUEST_SEARCH`: `pull_request_list` with a query.
pub const PULL_REQUEST_SEARCH: T3Tool = T3Tool {
    labels: ["Search", "Searching", "Searched", "pull requests"],
    action: "search-repo-prs",
    icon: WorkIcon::PullRequest,
};

/// `MCP_SERVER_REMOVE`: `t3_mcp_server_update` with `server: null`.
pub const MCP_SERVER_REMOVE: T3Tool = T3Tool {
    labels: ["Remove", "Removing", "Removed", "an MCP server"],
    action: "mcp-server-remove",
    icon: WorkIcon::T3Code,
};

/// Every T3 MCP tool by its name.
pub const T3_TOOLS: &[(&str, T3Tool)] = &[
    (
        "link_pull_request",
        T3Tool {
            labels: ["Link", "Linking", "Linked", "a pull request"],
            action: "link-pr",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "link_pull_requests",
        T3Tool {
            labels: ["Link", "Linking", "Linked", "pull requests"],
            action: "link-pr",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "unlink_pull_request",
        T3Tool {
            labels: ["Unlink", "Unlinking", "Unlinked", "a pull request"],
            action: "unlink-pr",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "unlink_pull_requests",
        T3Tool {
            labels: ["Unlink", "Unlinking", "Unlinked", "pull requests by state"],
            action: "unlink-pr",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "list_thread_pull_requests",
        T3Tool {
            labels: ["Check", "Checking", "Checked", "linked pull requests"],
            action: "list-prs",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "watch_pull_request",
        T3Tool {
            labels: ["Watch", "Watching", "Watching", "a pull request"],
            action: "watch-pr",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "unwatch_pull_request",
        T3Tool {
            labels: [
                "Stop watching",
                "Unwatching",
                "Stopped watching",
                "a pull request",
            ],
            action: "unwatch-pr",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "write_pull_request_guides",
        T3Tool {
            labels: ["Write", "Writing", "Started writing", "review guides"],
            action: "write-pr-guides",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "read_pull_request_guide",
        T3Tool {
            labels: ["Read", "Reading", "Read", "a review guide"],
            action: "read-pr-guide",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "list_issues",
        T3Tool {
            labels: ["List", "Listing", "Listed", "issues"],
            action: "list-issues",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "read_issue",
        T3Tool {
            labels: ["Read", "Reading", "Read", "an issue"],
            action: "read-issue",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "create_issue",
        T3Tool {
            labels: ["File", "Filing", "Filed", "an issue"],
            action: "create-issue",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "comment_on_issue",
        T3Tool {
            labels: ["Comment on", "Commenting on", "Commented on", "an issue"],
            action: "comment-issue",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "set_issue_state",
        T3Tool {
            labels: ["Change", "Changing", "Changed", "an issue's state"],
            action: "set-issue-state",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "link_issue",
        T3Tool {
            labels: ["Link", "Linking", "Linked", "an issue"],
            action: "link-issue",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "unlink_issue",
        T3Tool {
            labels: ["Unlink", "Unlinking", "Unlinked", "an issue"],
            action: "unlink-issue",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "list_thread_issues",
        T3Tool {
            labels: ["Check", "Checking", "Checked", "linked issues"],
            action: "list-thread-issues",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "pull_request_read",
        T3Tool {
            labels: ["Read", "Reading", "Read", "a pull request"],
            action: "read-pr",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "pull_request_list",
        T3Tool {
            labels: ["List", "Listing", "Listed", "pull requests"],
            action: "list-repo-prs",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "pull_request_create",
        T3Tool {
            labels: ["Open", "Opening", "Opened", "a pull request"],
            action: "create-pr",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "pull_request_update",
        T3Tool {
            labels: ["Update", "Updating", "Updated", "a pull request"],
            action: "update-pr",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "pull_request_respond",
        T3Tool {
            labels: ["Respond", "Responding", "Responded", "on a pull request"],
            action: "respond-pr",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "pull_request_review",
        T3Tool {
            labels: ["Review", "Reviewing", "Reviewed", "a pull request"],
            action: "review-pr",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "ci_logs",
        T3Tool {
            labels: ["Read", "Reading", "Read", "CI logs"],
            action: "ci-logs",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "ci_rerun",
        T3Tool {
            labels: ["Re-run", "Re-running", "Re-ran", "CI"],
            action: "ci-rerun",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "pull_request_merge",
        T3Tool {
            labels: ["Merge", "Merging", "Merged", "a pull request"],
            action: "merge-pr",
            icon: WorkIcon::PullRequest,
        },
    ),
    (
        "orchestrator_capabilities",
        T3Tool {
            labels: ["Get", "Getting", "Got", "orchestration capabilities"],
            action: "capabilities",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "delegate_task",
        T3Tool {
            labels: ["Delegate", "Delegating", "Delegated", "a child task"],
            action: "delegate",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "task_status",
        T3Tool {
            labels: ["Get", "Getting", "Got", "delegated task status"],
            action: "task-status",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "task_cancel",
        T3Tool {
            labels: [
                "Cancel",
                "Canceling",
                "Requested cancellation of",
                "a delegated task",
            ],
            action: "task-cancel",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "schedule_task",
        T3Tool {
            labels: ["Schedule", "Scheduling", "Scheduled", "a task"],
            action: "schedule-create",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "list_scheduled_tasks",
        T3Tool {
            labels: ["List", "Listing", "Listed", "scheduled tasks"],
            action: "schedule-list",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "update_scheduled_task",
        T3Tool {
            labels: ["Update", "Updating", "Updated", "a scheduled task"],
            action: "schedule-update",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "delete_scheduled_task",
        T3Tool {
            labels: [
                "Delete",
                "Deleting",
                "Requested deletion of",
                "a scheduled task",
            ],
            action: "schedule-delete",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "request_secret",
        T3Tool {
            labels: ["Ask for", "Asking for", "Asked for", "a secret"],
            action: "secret-request",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "create_threads",
        T3Tool {
            labels: ["Create", "Creating", "Created", "T3 threads"],
            action: "thread-create",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_start",
        T3Tool {
            labels: ["Start", "Starting", "Started", "a T3 thread"],
            action: "thread-create",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_list",
        T3Tool {
            labels: ["List", "Listing", "Listed", "T3 threads"],
            action: "thread-list",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_read",
        T3Tool {
            labels: ["Read", "Reading", "Read", "a T3 thread"],
            action: "thread-read",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_send",
        T3Tool {
            labels: ["Send", "Sending", "Sent", "to a T3 thread"],
            action: "thread-send",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_wait",
        T3Tool {
            labels: ["Wait", "Waiting", "Waited", "for a T3 thread"],
            action: "thread-wait",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_workflow_stop",
        T3Tool {
            labels: ["Stop", "Stopping", "Requested a stop for", "a workflow"],
            action: "workflow-stop",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_background_wait",
        T3Tool {
            labels: ["Update", "Updating", "Updated", "background waits"],
            action: "background-wait",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_interrupt",
        T3Tool {
            labels: [
                "Interrupt",
                "Interrupting",
                "Requested an interrupt of",
                "a T3 thread",
            ],
            action: "thread-interrupt",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_worktree_handoff",
        T3Tool {
            labels: [
                "Hand off",
                "Handing off",
                "Handed off",
                "thread to a git worktree",
            ],
            action: "worktree-handoff",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_worktree_status",
        T3Tool {
            labels: ["Get", "Getting", "Got", "thread worktree status"],
            action: "worktree-status",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "preview_status",
        T3Tool {
            labels: ["Get", "Getting", "Got", "preview browser status"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_open",
        T3Tool {
            labels: ["Open", "Opening", "Opened", "a page in the preview browser"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_navigate",
        T3Tool {
            labels: ["Navigate", "Navigating", "Navigated", "the preview browser"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_dialog",
        T3Tool {
            labels: [
                "Respond",
                "Responding",
                "Responded",
                "to a preview browser dialog",
            ],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_snapshot",
        T3Tool {
            labels: [
                "Take a snapshot of",
                "Taking a snapshot of",
                "Took a snapshot of",
                "the preview page",
            ],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_act",
        T3Tool {
            labels: ["Use", "Using", "Used", "the preview browser"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_click",
        T3Tool {
            labels: ["Click", "Clicking", "Clicked", "in the preview browser"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_press",
        T3Tool {
            labels: [
                "Press",
                "Pressing",
                "Pressed",
                "a key in the preview browser",
            ],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_type",
        T3Tool {
            labels: ["Type", "Typing", "Typed", "in the preview browser"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_hover",
        T3Tool {
            labels: ["Hover", "Hovering", "Hovered", "in the preview browser"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_select",
        T3Tool {
            labels: [
                "Choose",
                "Choosing",
                "Chose",
                "an option in the preview browser",
            ],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_drag",
        T3Tool {
            labels: ["Drag", "Dragging", "Dragged", "in the preview browser"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_upload",
        T3Tool {
            labels: [
                "Upload",
                "Uploading",
                "Uploaded",
                "files to the preview browser",
            ],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_scroll",
        T3Tool {
            labels: ["Scroll", "Scrolling", "Scrolled", "the preview browser"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_resize",
        T3Tool {
            labels: ["Resize", "Resizing", "Resized", "the preview browser"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_evaluate",
        T3Tool {
            labels: [
                "Evaluate",
                "Evaluating",
                "Evaluated",
                "script in the preview browser",
            ],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_wait_for",
        T3Tool {
            labels: ["Wait", "Waiting", "Waited", "for the preview page"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_set_appearance",
        T3Tool {
            labels: ["Set", "Setting", "Set", "preview browser appearance"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_recording_start",
        T3Tool {
            labels: [
                "Start",
                "Starting",
                "Started",
                "recording the preview browser",
            ],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "preview_recording_stop",
        T3Tool {
            labels: [
                "Stop",
                "Stopping",
                "Stopped",
                "recording the preview browser",
            ],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "device_list",
        T3Tool {
            labels: ["List", "Listing", "Listed", "simulators and emulators"],
            action: "device",
            icon: WorkIcon::Device,
        },
    ),
    (
        "device_open",
        T3Tool {
            labels: ["Open", "Opening", "Opened", "a device in the Device panel"],
            action: "device",
            icon: WorkIcon::Device,
        },
    ),
    (
        "device_screenshot",
        T3Tool {
            labels: [
                "Take a screenshot of",
                "Taking a screenshot of",
                "Took a screenshot of",
                "the device",
            ],
            action: "device",
            icon: WorkIcon::Device,
        },
    ),
    (
        "device_close",
        T3Tool {
            labels: ["Close", "Closing", "Closed", "a device"],
            action: "device",
            icon: WorkIcon::Device,
        },
    ),
    (
        "run_scheduled_task_now",
        T3Tool {
            labels: ["Run", "Running", "Requested a run of", "a scheduled task"],
            action: "schedule-run",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_queue",
        T3Tool {
            labels: ["Manage", "Managing", "Managed", "queued messages"],
            action: "queue-edit",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_pending_request",
        T3Tool {
            labels: ["Handle", "Handling", "Handled", "pending questions"],
            action: "question-respond",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_workflow",
        T3Tool {
            labels: ["Use", "Using", "Used", "workflow runs"],
            action: "thread-send",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_submit_output",
        T3Tool {
            labels: ["Submit", "Submitting", "Submitted", "the result"],
            action: "thread-send",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_queue_list",
        T3Tool {
            labels: ["List", "Listing", "Listed", "queued messages"],
            action: "queue-list",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_queue_read",
        T3Tool {
            labels: ["Read", "Reading", "Read", "a queued message"],
            action: "queue-read",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_queue_edit",
        T3Tool {
            labels: ["Edit", "Editing", "Edited", "a queued message"],
            action: "queue-edit",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_queue_cancel",
        T3Tool {
            labels: [
                "Cancel",
                "Canceling",
                "Requested cancellation of",
                "a queued run",
            ],
            action: "queue-cancel",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_queue_reorder",
        T3Tool {
            labels: ["Reorder", "Reordering", "Reordered", "a queued run"],
            action: "queue-reorder",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_queue_promote_to_steer",
        T3Tool {
            labels: [
                "Steer with",
                "Steering with",
                "Requested steering with",
                "a queued message",
            ],
            action: "queue-steer",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_pending_request_list",
        T3Tool {
            labels: ["List", "Listing", "Listed", "pending questions"],
            action: "question-list",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_pending_request_read",
        T3Tool {
            labels: ["Read", "Reading", "Read", "pending questions"],
            action: "question-read",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_pending_request_respond",
        T3Tool {
            labels: ["Answer", "Answering", "Answered", "pending questions"],
            action: "question-respond",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_configuration",
        T3Tool {
            labels: ["Read", "Reading", "Read", "thread configuration"],
            action: "thread-configuration",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_configure",
        T3Tool {
            labels: ["Use", "Using", "Used", "thread model settings"],
            action: "thread-configure",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_transfer",
        T3Tool {
            labels: ["Use", "Using", "Used", "thread transfers"],
            action: "thread-fork",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_fork",
        T3Tool {
            labels: ["Fork", "Forking", "Requested a fork of", "this thread"],
            action: "thread-fork",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_merge_back",
        T3Tool {
            labels: ["Merge", "Merging", "Requested a merge of", "thread context"],
            action: "thread-merge",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_search",
        T3Tool {
            labels: ["Search", "Searching", "Searched", "thread content"],
            action: "thread-search",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_transfers",
        T3Tool {
            labels: ["Read", "Reading", "Read", "thread transfers"],
            action: "thread-transfers",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_organize",
        T3Tool {
            labels: ["Organize", "Organizing", "Organized", "a thread"],
            action: "thread-organize",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_update",
        T3Tool {
            labels: ["Update", "Updating", "Updated", "T3 thread metadata"],
            action: "thread-update",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_worktree_list",
        T3Tool {
            labels: ["List", "Listing", "Listed", "workspace branches"],
            action: "worktree-list",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_preview_list",
        T3Tool {
            labels: ["List", "Listing", "Listed", "preview tabs"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "t3_preview_close",
        T3Tool {
            labels: ["Close", "Closing", "Closed", "a preview tab"],
            action: "browser",
            icon: WorkIcon::Browser,
        },
    ),
    (
        "t3_environment_read",
        T3Tool {
            labels: ["Read", "Reading", "Read", "environment preferences"],
            action: "environment-read",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_handoff",
        T3Tool {
            labels: [
                "Ask",
                "Asking",
                "Asked",
                "to move this thread to another environment",
            ],
            action: "thread-update",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_environment_links",
        T3Tool {
            labels: ["List", "Listing", "Listed", "linked environments"],
            action: "environment-links",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_environment_link",
        T3Tool {
            labels: [
                "Ask to link",
                "Asking to link",
                "Asked to link",
                "an environment",
            ],
            action: "environment-link",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_environment_unlink",
        T3Tool {
            labels: ["Forget", "Forgetting", "Forgot", "a linked environment"],
            action: "environment-unlink",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_environment_preferences_update",
        T3Tool {
            labels: ["Update", "Updating", "Updated", "environment preferences"],
            action: "environment-update",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_theme_read",
        T3Tool {
            labels: ["Read", "Reading", "Read", "themes"],
            action: "theme-read",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_theme_set",
        T3Tool {
            labels: ["Set", "Setting", "Set", "the theme"],
            action: "theme-set",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_mcp_servers_read",
        T3Tool {
            labels: ["List", "Listing", "Listed", "MCP servers"],
            action: "mcp-server-list",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_mcp_server_update",
        T3Tool {
            labels: ["Set up", "Setting up", "Set up", "an MCP server"],
            action: "mcp-server-update",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_launch",
        T3Tool {
            labels: ["Launch", "Launching", "Launched", "a project thread"],
            action: "thread-create",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_import",
        T3Tool {
            labels: [
                "Import",
                "Importing",
                "Imported",
                "a thread from another environment",
            ],
            action: "thread-create",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_project_list",
        T3Tool {
            labels: ["List", "Listing", "Listed", "projects"],
            action: "project-list",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_project_read",
        T3Tool {
            labels: ["Read", "Reading", "Read", "a project"],
            action: "project-read",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_project_create",
        T3Tool {
            labels: ["Register", "Registering", "Registered", "a project"],
            action: "project-create",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_project_update",
        T3Tool {
            labels: ["Update", "Updating", "Updated", "a project"],
            action: "project-update",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_project_delete",
        T3Tool {
            labels: ["Delete", "Deleting", "Deleted", "a project"],
            action: "project-delete",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_project_clone",
        T3Tool {
            labels: ["Clone", "Cloning", "Cloned", "a repository"],
            action: "project-clone",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_attachment_prepare_upload",
        T3Tool {
            labels: ["Prepare", "Preparing", "Prepared", "an attachment upload"],
            action: "attachment-prepare",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_attachment_discard",
        T3Tool {
            labels: ["Discard", "Discarding", "Discarded", "a pending attachment"],
            action: "attachment-discard",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "t3_thread_send_attachments",
        T3Tool {
            labels: ["Send", "Sending", "Sent", "attachments"],
            action: "attachment-send",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "html_preview",
        T3Tool {
            labels: ["Preview", "Previewing", "Previewed", "an HTML page"],
            action: "html-preview",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "html_render",
        T3Tool {
            labels: ["Render", "Rendering", "Rendered", "an HTML page"],
            action: "html-render",
            icon: WorkIcon::T3Code,
        },
    ),
    (
        "send_to_user",
        T3Tool {
            labels: ["Send", "Sending", "Sent", "a message"],
            action: "send-to-user",
            icon: WorkIcon::T3Code,
        },
    ),
];
