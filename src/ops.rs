//! Typed operations shared by every adapter (CLI now, TUI/MCP later). No Ratatui, no printing here.
use serde_json::{Value, json};

/// Server paging window of a list request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Paging {
    pub offset: usize,
    pub limit: usize,
}

/// Every issue-list filter is explicit: a supplied filter is sent or the request fails, never dropped.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IssueFilter {
    pub project: Option<String>,
    pub status: Option<String>,
    pub tracker: Option<String>,
    pub assignee: Option<String>,
    pub priority: Option<String>,
    pub parent: Option<String>,
    pub created: Option<String>,
    pub updated: Option<String>,
    /// Instant (`2026-11-10T12:00:00Z`, or a date = 00:00 UTC), inclusive; excludes `updated`.
    pub updated_since: Option<String>,
    pub start: Option<String>,
    pub due: Option<String>,
    pub cf: Vec<String>,
    pub sort: Option<String>,
    pub query: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SearchArgs {
    pub q: String,
    pub types: Vec<String>,
    pub project: Option<String>,
    pub titles_only: bool,
    pub open_issues: bool,
    pub page: Option<Paging>,
}

/// Issue fields of create/update: only a supplied (Some / non-empty) field is ever sent.
/// Names (status, tracker, assignee, ...) are resolved against the Server; `none` clears assignee, parent, category, version.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IssueWrite {
    pub project: Option<String>,
    pub tracker: Option<String>,
    pub subject: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    pub category: Option<String>,
    pub version: Option<String>,
    pub parent: Option<String>,
    pub start: Option<String>,
    pub due: Option<String>,
    pub estimated_hours: Option<String>,
    pub done_ratio: Option<String>,
    pub private: Option<bool>,
    pub cf: Vec<String>,
}

/// Time-entry list/summary filters. A supplied filter is sent or the request fails, never dropped.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TimeFilter {
    pub project: Option<String>,
    pub user: Option<String>,
    pub issue: Option<String>,
    pub activity: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// Time-entry log/update fields: only a supplied field is ever sent.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TimeWrite {
    pub issue: Option<String>,
    pub project: Option<String>,
    pub hours: Option<String>,
    pub activity: Option<String>,
    pub date: Option<String>,
    pub comments: Option<String>,
    pub user: Option<String>,
}

/// Version create/update fields; `due` is YYYY-MM-DD or `none`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VersionWrite {
    pub name: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub sharing: Option<String>,
    pub due: Option<String>,
}

/// Issue category create/update fields; `assignee` is @me, an id, an exact project member name or `none`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CategoryWrite {
    pub name: Option<String>,
    pub assignee: Option<String>,
}

/// Wiki page update. Exactly one of `version`, `create`, `overwrite` says how the write is guarded.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WikiWrite {
    pub text: Option<String>,
    pub comments: Option<String>,
    /// The page version this edit was based on; the Server answers 409 when the page moved on.
    pub version: Option<u64>,
    /// The page must not exist yet.
    pub create: bool,
    /// Replace whatever is there (last writer wins).
    pub overwrite: bool,
}

/// Upload (and optionally attach) a local file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UploadArgs {
    pub file: String,
    pub name: Option<String>,
    pub content_type: Option<String>,
    pub description: Option<String>,
    pub issue: Option<u64>,
}

/// How a membership update changes the member's roles. `replace` sets the whole role set (Redmine replaces, it never
/// merges); `add` and `remove` change the current set. `replace` excludes the other two.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RoleChange {
    pub replace: Vec<String>,
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

/// How an OAuth login is to run; `scopes` is a list, or `auto` to drop a remembered one.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LoginOpts {
    pub no_browser: bool,
    pub oob: bool,
    pub scopes: Option<String>,
    pub app_page: bool,
}

/// `connection add`: an OAuth Connection to save. Never carries the client secret.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewConnection {
    pub name: String,
    pub url: String,
    pub client_id: String,
    pub secret_stdin: bool,
    pub port: u16,
    pub no_login: bool,
    pub login: LoginOpts,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Request {
    ProjectList {
        page: Paging,
    },
    ProjectGet {
        project: String,
    },
    UserList {
        name: Option<String>,
        status: Option<String>,
        page: Paging,
    },
    UserGet {
        user: String,
    },
    StatusList,
    TrackerList,
    PriorityList,
    FieldList,
    IssueAllowedStatuses {
        id: u64,
    },
    IssueList {
        filter: IssueFilter,
        page: Paging,
    },
    IssueGet {
        id: u64,
        sections: Vec<String>,
        last: Option<usize>,
    },
    IssueSearch(SearchArgs),
    SearchAll(SearchArgs),
    QueryList {
        page: Paging,
    },
    QueryGet {
        query: String,
    },
    Commands {
        resource: Option<String>,
    },
    ConnectionList,
    ConnectionCurrent,
    ConnectionUse {
        name: String,
    },
    AuthStatus,
    ConnectionAdd(NewConnection),
    AuthLogin(LoginOpts),
    AuthLogout,
    UserMe,
    IssueDelete {
        id: u64,
    },
    IssueCreate(IssueWrite),
    IssueUpdate {
        id: u64,
        w: IssueWrite,
    },
    IssueNoteList {
        id: u64,
        last: Option<usize>,
    },
    /// Journals of one issue after a cursor: exactly one of `since` and `after_journal` is set.
    IssueChanges {
        id: u64,
        since: Option<String>,
        after_journal: Option<u64>,
        limit: usize,
    },
    IssueNoteAdd {
        id: u64,
        text: String,
        private: bool,
    },
    /// The Context for an Agent, built locally from one Issue read (see ctxread.rs)
    ContextIssue {
        id: u64,
        opts: crate::ctxread::Opts,
    },
    IssueRelationList {
        id: u64,
    },
    IssueRelationAdd {
        id: u64,
        target: u64,
        kind: String,
        delay: Option<u32>,
    },
    IssueRelationRemove {
        relation_id: u64,
    },
    TimeList {
        filter: TimeFilter,
        page: Paging,
    },
    TimeGet {
        id: u64,
    },
    TimeSummary {
        filter: TimeFilter,
        by: Option<String>,
        max_entries: usize,
    },
    TimeActivityList,
    TimeLog(TimeWrite),
    TimeUpdate {
        id: u64,
        w: TimeWrite,
    },
    TimeDelete {
        id: u64,
    },
    VersionList {
        project: String,
        page: Paging,
    },
    VersionGet {
        version: String,
        project: Option<String>,
    },
    VersionCreate {
        project: String,
        w: VersionWrite,
    },
    VersionUpdate {
        version: String,
        project: Option<String>,
        w: VersionWrite,
    },
    VersionDelete {
        version: String,
        project: Option<String>,
    },
    CategoryList {
        project: String,
        page: Paging,
    },
    CategoryGet {
        category: String,
        project: Option<String>,
    },
    CategoryCreate {
        project: String,
        w: CategoryWrite,
    },
    CategoryUpdate {
        category: String,
        project: Option<String>,
        w: CategoryWrite,
    },
    CategoryDelete {
        category: String,
        project: Option<String>,
        reassign_to: Option<String>,
    },
    WikiList {
        project: String,
        page: Paging,
    },
    WikiGet {
        project: String,
        title: String,
        version: Option<u64>,
        attachments: bool,
    },
    WikiUpdate {
        project: String,
        title: String,
        w: WikiWrite,
    },
    WikiDelete {
        project: String,
        title: String,
    },
    AttachmentGet {
        id: u64,
    },
    AttachmentDownload {
        id: u64,
        dir: Option<String>,
        name: Option<String>,
    },
    AttachmentUpload(UploadArgs),
    AttachmentAttach {
        issue: u64,
        token: String,
        name: Option<String>,
        description: Option<String>,
        content_type: Option<String>,
    },
    AttachmentDelete {
        id: u64,
    },
    MembershipList {
        project: String,
        page: Paging,
    },
    MembershipGet {
        member: String,
        project: Option<String>,
    },
    MembershipAdd {
        project: String,
        user: String,
        roles: Vec<String>,
    },
    MembershipUpdate {
        member: String,
        project: Option<String>,
        change: RoleChange,
    },
    MembershipRemove {
        member: String,
        project: Option<String>,
    },
    RoleList {
        page: Paging,
    },
    RoleGet {
        role: String,
    },
    /// Read-only batch: `input` is the JSON text of the operations (see `batch.rs`).
    Batch {
        input: String,
        concurrency: usize,
        max_requests: usize,
    },
    Schema {
        op: String,
    },
    Capabilities,
    /// External extension executables (ext.rs): registration is local, `ExtRun` may make host-authorized reads.
    ExtRegister {
        name: String,
        path: String,
        timeout_ms: Option<u64>,
    },
    ExtList,
    ExtRemove {
        name: String,
    },
    ExtRun {
        command: String,
        /// JSON text of the command's arguments (an object); `None` is `{}`.
        args: Option<String>,
    },
}

impl Request {
    /// Answered by `ext::execute` (own policy checks per extension command).
    pub fn is_extension(&self) -> bool {
        matches!(
            self,
            Request::ExtRegister { .. }
                | Request::ExtList
                | Request::ExtRemove { .. }
                | Request::ExtRun { .. }
        )
    }
    /// Needs no Connection or network: answered by `execute` alone.
    pub fn is_local(&self) -> bool {
        matches!(
            self,
            Request::Commands { .. } | Request::Schema { .. } | Request::Capabilities
        )
    }
    /// Read operations answered by `reads::execute` over an authenticated client.
    pub fn is_read(&self) -> bool {
        !matches!(
            self,
            Request::Commands { .. }
                | Request::Schema { .. }
                | Request::Capabilities
                | Request::ConnectionList
                | Request::ConnectionCurrent
                | Request::ConnectionUse { .. }
                | Request::AuthStatus
                | Request::ConnectionAdd(_)
                | Request::AuthLogin(_)
                | Request::AuthLogout
                | Request::UserMe
                | Request::IssueDelete { .. }
                | Request::Batch { .. }
        ) && !self.is_extension()
            && !self.is_issue_write()
            && !self.is_resource_write()
    }
    /// Time-entry, version and category writes answered by `resources::execute_write`.
    pub fn is_resource_write(&self) -> bool {
        matches!(
            self,
            Request::TimeLog(_)
                | Request::TimeUpdate { .. }
                | Request::TimeDelete { .. }
                | Request::VersionCreate { .. }
                | Request::VersionUpdate { .. }
                | Request::VersionDelete { .. }
                | Request::CategoryCreate { .. }
                | Request::CategoryUpdate { .. }
                | Request::CategoryDelete { .. }
                | Request::WikiUpdate { .. }
                | Request::WikiDelete { .. }
                | Request::AttachmentUpload(_)
                | Request::AttachmentAttach { .. }
                | Request::AttachmentDelete { .. }
                | Request::MembershipAdd { .. }
                | Request::MembershipUpdate { .. }
                | Request::MembershipRemove { .. }
        )
    }
    /// Reads of time entries, versions and categories answered by `resources::read`.
    pub fn is_resource_read(&self) -> bool {
        matches!(
            self,
            Request::TimeList { .. }
                | Request::TimeGet { .. }
                | Request::TimeSummary { .. }
                | Request::TimeActivityList
                | Request::VersionList { .. }
                | Request::VersionGet { .. }
                | Request::CategoryList { .. }
                | Request::CategoryGet { .. }
                | Request::WikiList { .. }
                | Request::WikiGet { .. }
                | Request::AttachmentGet { .. }
                | Request::AttachmentDownload { .. }
                | Request::MembershipList { .. }
                | Request::MembershipGet { .. }
                | Request::RoleList { .. }
                | Request::RoleGet { .. }
        )
    }
    /// Issue writes answered by `writes::execute` over an authenticated client.
    pub fn is_issue_write(&self) -> bool {
        matches!(
            self,
            Request::IssueCreate(_)
                | Request::IssueUpdate { .. }
                | Request::IssueDelete { .. }
                | Request::IssueNoteAdd { .. }
                | Request::IssueRelationAdd { .. }
                | Request::IssueRelationRemove { .. }
        )
    }
    /// Registry name of the operation; policy and discovery key off it.
    pub fn name(&self) -> &'static str {
        match self {
            Request::ProjectList { .. } => "project.list",
            Request::ProjectGet { .. } => "project.get",
            Request::UserList { .. } => "user.list",
            Request::UserGet { .. } => "user.get",
            Request::StatusList => "status.list",
            Request::TrackerList => "tracker.list",
            Request::PriorityList => "priority.list",
            Request::FieldList => "field.list",
            Request::IssueAllowedStatuses { .. } => "issue.allowed_statuses",
            Request::IssueList { .. } => "issue.list",
            Request::IssueGet { .. } => "issue.get",
            Request::IssueSearch(_) => "issue.search",
            Request::SearchAll(_) => "search.all",
            Request::QueryList { .. } => "query.list",
            Request::QueryGet { .. } => "query.get",
            Request::Commands { .. } => "commands",
            Request::ConnectionList => "connection.list",
            Request::ConnectionCurrent => "connection.current",
            Request::ConnectionUse { .. } => "connection.use",
            Request::AuthStatus => "auth.status",
            Request::ConnectionAdd(_) => "connection.add",
            Request::AuthLogin(_) => "auth.login",
            Request::AuthLogout => "auth.logout",
            Request::UserMe => "user.me",
            Request::IssueDelete { .. } => "issue.delete",
            Request::IssueCreate(_) => "issue.create",
            Request::IssueUpdate { .. } => "issue.update",
            Request::IssueNoteList { .. } => "issue.note.list",
            Request::IssueChanges { .. } => "issue.changes",
            Request::ContextIssue { .. } => "context.issue",
            Request::IssueNoteAdd { .. } => "issue.note.add",
            Request::IssueRelationList { .. } => "issue.relation.list",
            Request::IssueRelationAdd { .. } => "issue.relation.add",
            Request::IssueRelationRemove { .. } => "issue.relation.remove",
            Request::TimeList { .. } => "time.list",
            Request::TimeGet { .. } => "time.get",
            Request::TimeSummary { .. } => "time.summary",
            Request::TimeActivityList => "time.activity.list",
            Request::TimeLog(_) => "time.log",
            Request::TimeUpdate { .. } => "time.update",
            Request::TimeDelete { .. } => "time.delete",
            Request::VersionList { .. } => "version.list",
            Request::VersionGet { .. } => "version.get",
            Request::VersionCreate { .. } => "version.create",
            Request::VersionUpdate { .. } => "version.update",
            Request::VersionDelete { .. } => "version.delete",
            Request::CategoryList { .. } => "category.list",
            Request::CategoryGet { .. } => "category.get",
            Request::CategoryCreate { .. } => "category.create",
            Request::CategoryUpdate { .. } => "category.update",
            Request::CategoryDelete { .. } => "category.delete",
            Request::WikiList { .. } => "wiki.list",
            Request::WikiGet { .. } => "wiki.get",
            Request::WikiUpdate { .. } => "wiki.update",
            Request::WikiDelete { .. } => "wiki.delete",
            Request::AttachmentGet { .. } => "attachment.get",
            Request::AttachmentDownload { .. } => "attachment.download",
            Request::AttachmentUpload(_) => "attachment.upload",
            Request::AttachmentAttach { .. } => "attachment.attach",
            Request::AttachmentDelete { .. } => "attachment.delete",
            Request::MembershipList { .. } => "membership.list",
            Request::MembershipGet { .. } => "membership.get",
            Request::MembershipAdd { .. } => "membership.add",
            Request::MembershipUpdate { .. } => "membership.update",
            Request::MembershipRemove { .. } => "membership.remove",
            Request::RoleList { .. } => "role.list",
            Request::RoleGet { .. } => "role.get",
            Request::Batch { .. } => "batch.run",
            Request::Schema { .. } => "schema",
            Request::Capabilities => "capabilities",
            Request::ExtRegister { .. } => "ext.register",
            Request::ExtList => "ext.list",
            Request::ExtRemove { .. } => "ext.remove",
            Request::ExtRun { .. } => "ext.run",
        }
    }
}

#[derive(Debug)]
pub struct Error {
    pub code: String,
    pub message: String,
    pub details: Value,
    pub retryable: bool,
    exit: i32,
}

impl Error {
    pub fn validation(code: &str, message: &str) -> Self {
        Error {
            code: code.into(),
            message: message.into(),
            details: json!({}),
            retryable: false,
            exit: 2,
        }
    }
    pub fn new(code: &str, message: &str, exit: i32, retryable: bool) -> Self {
        Error {
            code: code.into(),
            message: message.into(),
            details: json!({}),
            retryable,
            exit,
        }
    }
    pub fn exit_code(&self) -> i32 {
        self.exit
    }
    pub fn to_json(&self) -> Value {
        json!({"error": {"code": self.code, "message": self.message, "details": self.details, "retryable": self.retryable}})
    }
}

pub struct Spec {
    pub name: &'static str,
    pub resource: &'static str,
    pub summary: &'static str,
    pub permission: &'static str,
    pub destructive: bool,
}

/// Command registry: every operation declares its contract here. Later tickets append entries.
pub const REGISTRY: &[Spec] = &[
    Spec {
        name: "commands",
        resource: "meta",
        summary: "List the available operations",
        permission: "discovery",
        destructive: false,
    },
    Spec {
        name: "schema",
        resource: "meta",
        summary: "Describe one operation: inputs, permissions, output schema",
        permission: "discovery",
        destructive: false,
    },
    Spec {
        name: "capabilities",
        resource: "meta",
        summary: "Report what the CLI implements and what is still unknown",
        permission: "discovery",
        destructive: false,
    },
    Spec {
        name: "connection.list",
        resource: "connection",
        summary: "List saved Connections",
        permission: "discovery",
        destructive: false,
    },
    Spec {
        name: "connection.current",
        resource: "connection",
        summary: "Show the Connection in use",
        permission: "discovery",
        destructive: false,
    },
    Spec {
        name: "connection.use",
        resource: "connection",
        summary: "Make a Connection the default",
        permission: "connections.use",
        destructive: false,
    },
    Spec {
        name: "connection.add",
        resource: "connection",
        summary: "Save a new OAuth Connection and log in",
        permission: "connections.use",
        destructive: false,
    },
    Spec {
        name: "auth.status",
        resource: "auth",
        summary: "Credential state and server check",
        permission: "discovery",
        destructive: false,
    },
    Spec {
        name: "auth.login",
        resource: "auth",
        summary: "OAuth login from the CLI (authorization-code flow, tokens to the keyring)",
        permission: "connections.use",
        destructive: false,
    },
    Spec {
        name: "auth.logout",
        resource: "auth",
        summary: "Remove the stored OAuth tokens of the Connection",
        permission: "connections.use",
        destructive: false,
    },
    Spec {
        name: "user.me",
        resource: "user",
        summary: "The authenticated Redmine user",
        permission: "users.read",
        destructive: false,
    },
    Spec {
        name: "project.list",
        resource: "project",
        summary: "List visible projects",
        permission: "projects.read",
        destructive: false,
    },
    Spec {
        name: "project.get",
        resource: "project",
        summary: "One project by id or identifier",
        permission: "projects.read",
        destructive: false,
    },
    Spec {
        name: "user.list",
        resource: "user",
        summary: "List users (Redmine admins only)",
        permission: "users.read",
        destructive: false,
    },
    Spec {
        name: "user.get",
        resource: "user",
        summary: "One user by id, @me or name",
        permission: "users.read",
        destructive: false,
    },
    Spec {
        name: "status.list",
        resource: "status",
        summary: "Issue statuses",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "tracker.list",
        resource: "tracker",
        summary: "Trackers",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "priority.list",
        resource: "priority",
        summary: "Issue priorities",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "field.list",
        resource: "field",
        summary: "Custom fields (Redmine admins only)",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "issue.allowed_statuses",
        resource: "issue",
        summary: "Statuses the issue may move to for the current user",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "issue.list",
        resource: "issue",
        summary: "List issues with explicit filters, server paging",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "issue.get",
        resource: "issue",
        summary: "One issue; associations only on request (--section)",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "issue.search",
        resource: "issue",
        summary: "Full-text search over issues via /search.json",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "search.all",
        resource: "search",
        summary: "Full-text search across resource types via /search.json",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "query.list",
        resource: "query",
        summary: "Saved issue queries visible to the user",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "query.get",
        resource: "query",
        summary: "One saved query by id or name (run it with `issue list --query`)",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "issue.create",
        resource: "issue",
        summary: "Create an issue; only supplied fields are sent",
        permission: "issues.write",
        destructive: false,
    },
    Spec {
        name: "issue.update",
        resource: "issue",
        summary: "Update an issue; only supplied fields are sent, status checked against the workflow",
        permission: "issues.write",
        destructive: false,
    },
    Spec {
        name: "issue.note.list",
        resource: "issue",
        summary: "Notes (journals with text) of an issue, newest N with --last",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "issue.changes",
        resource: "issue",
        summary: "Journals of one issue after --since TIME or --after-journal ID, with a next cursor (not universal change capture)",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "context.issue",
        resource: "context",
        summary: "Deterministic Context of one issue for an agent: preset, newest notes, size budget, omitted-section counts, untrusted wrapper, no LLM",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "issue.note.add",
        resource: "issue",
        summary: "Add a note to an issue (private only when asked)",
        permission: "issues.notes.write",
        destructive: false,
    },
    Spec {
        name: "issue.relation.list",
        resource: "issue",
        summary: "Relations of an issue (ids are relation ids, not issue ids)",
        permission: "issues.read",
        destructive: false,
    },
    Spec {
        name: "issue.relation.add",
        resource: "issue",
        summary: "Relate an issue to another (type, optional delay)",
        permission: "issues.relations.write",
        destructive: false,
    },
    Spec {
        name: "issue.relation.remove",
        resource: "issue",
        summary: "Remove a relation by relation id",
        permission: "issues.relations.write",
        destructive: false,
    },
    Spec {
        name: "issue.delete",
        resource: "issue",
        summary: "Delete an issue",
        permission: "issues.delete",
        destructive: true,
    },
    Spec {
        name: "time.list",
        resource: "time",
        summary: "List time entries; filters project, user, issue, activity, from, to; server paging",
        permission: "time.read",
        destructive: false,
    },
    Spec {
        name: "time.get",
        resource: "time",
        summary: "One time entry by id",
        permission: "time.read",
        destructive: false,
    },
    Spec {
        name: "time.summary",
        resource: "time",
        summary: "Hours totals over ALL matching entries, optionally grouped; meta.complete=false when capped",
        permission: "time.read",
        destructive: false,
    },
    Spec {
        name: "time.activity.list",
        resource: "time",
        summary: "Time entry activities",
        permission: "time.read",
        destructive: false,
    },
    Spec {
        name: "time.log",
        resource: "time",
        summary: "Log time on an issue or project (decimal hours, activity, date, comments)",
        permission: "time.write",
        destructive: false,
    },
    Spec {
        name: "time.update",
        resource: "time",
        summary: "Update a time entry; only supplied fields are sent",
        permission: "time.write",
        destructive: false,
    },
    Spec {
        name: "time.delete",
        resource: "time",
        summary: "Delete a time entry",
        permission: "time.delete",
        destructive: true,
    },
    Spec {
        name: "version.list",
        resource: "version",
        summary: "Versions of a project (including shared ones)",
        permission: "projects.read",
        destructive: false,
    },
    Spec {
        name: "version.get",
        resource: "version",
        summary: "One version by id, or by exact name with --project",
        permission: "projects.read",
        destructive: false,
    },
    Spec {
        name: "version.create",
        resource: "version",
        summary: "Create a version in a project",
        permission: "projects.write",
        destructive: false,
    },
    Spec {
        name: "version.update",
        resource: "version",
        summary: "Update a version; only supplied fields are sent",
        permission: "projects.write",
        destructive: false,
    },
    Spec {
        name: "version.delete",
        resource: "version",
        summary: "Delete a version (the Server refuses while issues use it)",
        permission: "projects.write",
        destructive: true,
    },
    Spec {
        name: "category.list",
        resource: "category",
        summary: "Issue categories of a project",
        permission: "projects.read",
        destructive: false,
    },
    Spec {
        name: "category.get",
        resource: "category",
        summary: "One issue category by id, or by exact name with --project",
        permission: "projects.read",
        destructive: false,
    },
    Spec {
        name: "category.create",
        resource: "category",
        summary: "Create an issue category in a project",
        permission: "projects.write",
        destructive: false,
    },
    Spec {
        name: "category.update",
        resource: "category",
        summary: "Update an issue category; only supplied fields are sent",
        permission: "projects.write",
        destructive: false,
    },
    Spec {
        name: "category.delete",
        resource: "category",
        summary: "Delete an issue category, optionally reassigning its issues",
        permission: "projects.write",
        destructive: true,
    },
    Spec {
        name: "wiki.list",
        resource: "wiki",
        summary: "Wiki pages of a project (title, parent, version)",
        permission: "wiki.read",
        destructive: false,
    },
    Spec {
        name: "wiki.get",
        resource: "wiki",
        summary: "One wiki page with its raw source text; --version reads an older version",
        permission: "wiki.read",
        destructive: false,
    },
    Spec {
        name: "wiki.update",
        resource: "wiki",
        summary: "Create or update a page from raw text; guarded by --version, --create or --overwrite",
        permission: "wiki.write",
        destructive: false,
    },
    Spec {
        name: "wiki.delete",
        resource: "wiki",
        summary: "Delete a wiki page (its child pages become top-level pages)",
        permission: "wiki.write",
        destructive: true,
    },
    Spec {
        name: "attachment.get",
        resource: "attachment",
        summary: "Attachment metadata by id",
        permission: "attachments.read",
        destructive: false,
    },
    Spec {
        name: "attachment.download",
        resource: "attachment",
        summary: "Download an attachment into a directory under a sanitized name",
        permission: "attachments.read",
        destructive: false,
    },
    Spec {
        name: "attachment.upload",
        resource: "attachment",
        summary: "Upload a local file to get a token; with --issue also attach it and verify",
        permission: "attachments.write",
        destructive: false,
    },
    Spec {
        name: "attachment.attach",
        resource: "attachment",
        summary: "Attach an uploaded token to an issue and verify the attachment is there",
        permission: "attachments.write",
        destructive: false,
    },
    Spec {
        name: "attachment.delete",
        resource: "attachment",
        summary: "Delete an attachment",
        permission: "attachments.write",
        destructive: true,
    },
    Spec {
        name: "membership.list",
        resource: "membership",
        summary: "Members of a project (users and groups) with their roles",
        permission: "projects.read",
        destructive: false,
    },
    Spec {
        name: "membership.get",
        resource: "membership",
        summary: "One membership by id, or by exact member name with --project",
        permission: "projects.read",
        destructive: false,
    },
    Spec {
        name: "membership.add",
        resource: "membership",
        summary: "Add a user or group to a project with one or more roles",
        permission: "memberships.write",
        destructive: false,
    },
    Spec {
        name: "membership.update",
        resource: "membership",
        summary: "Change a member's roles: --role replaces the whole set, --add-role/--remove-role change it",
        permission: "memberships.write",
        destructive: false,
    },
    Spec {
        name: "membership.remove",
        resource: "membership",
        summary: "Remove a member from a project",
        permission: "memberships.write",
        destructive: true,
    },
    Spec {
        name: "role.list",
        resource: "role",
        summary: "Roles that can be given to members (id, name)",
        permission: "projects.read",
        destructive: false,
    },
    Spec {
        name: "role.get",
        resource: "role",
        summary: "One role by id or exact name, with its permissions",
        permission: "projects.read",
        destructive: false,
    },
    Spec {
        name: "batch.run",
        resource: "batch",
        summary: "Run many READ operations from a JSON file in one call: per-item results in input order, exit 11 when any item failed, writes refused",
        permission: "batch.read",
        destructive: false,
    },
    Spec {
        name: "ext.register",
        resource: "ext",
        summary: "Register an extension executable by absolute path (runs it once to read its commands, records its content hash)",
        permission: "extensions.manage",
        destructive: false,
    },
    Spec {
        name: "ext.list",
        resource: "ext",
        summary: "List registered extension executables and whether each still matches its recorded hash",
        permission: "discovery",
        destructive: false,
    },
    Spec {
        name: "ext.remove",
        resource: "ext",
        summary: "Forget a registered extension executable (the file is not touched)",
        permission: "extensions.manage",
        destructive: false,
    },
    Spec {
        name: "ext.run",
        resource: "ext",
        summary: "Run a command declared by a registered extension; the extension's own permission and access decide the profile needed",
        permission: "extensions.run",
        destructive: false,
    },
];

pub fn execute(req: &Request) -> Result<Value, Error> {
    match req {
        Request::Commands { resource } => {
            if let Some(r) = resource
                && !REGISTRY.iter().any(|s| s.resource == r)
            {
                let known: Vec<&str> = REGISTRY.iter().map(|s| s.resource).collect();
                let mut e =
                    Error::validation("unknown_resource", &format!("unknown resource '{r}'"));
                e.details = json!({"allowed": known});
                return Err(e);
            }
            Ok(Value::Array(
                REGISTRY
                    .iter()
                    .filter(|s| resource.as_deref().is_none_or(|r| s.resource == r))
                    .map(|s| json!({"name": s.name, "resource": s.resource, "summary": s.summary, "permission": s.permission, "destructive": s.destructive}))
                    .collect(),
            ))
        }
        Request::Schema { op } => crate::discovery::schema(op),
        Request::Capabilities => Ok(crate::discovery::capabilities()),
        _ => Err(Error::new(
            "internal",
            "operation needs a session; use session::run_paged",
            1,
            false,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_lists_commands_operation() {
        let all = execute(&Request::Commands { resource: None }).unwrap();
        let names: Vec<&str> = all
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"commands"));
    }

    #[test]
    fn registry_entry_declares_contract() {
        let all = execute(&Request::Commands { resource: None }).unwrap();
        let e = &all.as_array().unwrap()[0];
        for k in ["name", "resource", "summary", "permission", "destructive"] {
            assert!(e.get(k).is_some(), "missing {k}");
        }
    }

    #[test]
    fn filter_by_resource() {
        let v = execute(&Request::Commands {
            resource: Some("meta".into()),
        })
        .unwrap();
        assert!(!v.as_array().unwrap().is_empty());
        let e = execute(&Request::Commands {
            resource: Some("nope".into()),
        })
        .unwrap_err();
        assert_eq!(e.exit_code(), 2);
        assert_eq!(e.code, "unknown_resource");
    }

    #[test]
    fn schema_and_capabilities_are_operations() {
        let s = execute(&Request::Schema {
            op: "commands".into(),
        })
        .unwrap();
        assert_eq!(s["name"], "commands");
        let c = execute(&Request::Capabilities).unwrap();
        assert!(
            c["operations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["name"] == "schema")
        );
        assert_eq!(Request::Capabilities.name(), "capabilities");
    }

    #[test]
    fn operations_layer_has_no_tui_dependency() {
        let src = include_str!("ops.rs").split("#[cfg(test)]").next().unwrap();
        assert!(
            !src.contains("ratatui") && !src.contains("crate::ui") && !src.contains("crate::app")
        );
    }

    #[test]
    fn error_json_shape() {
        let j = Error::validation("x", "bad").to_json();
        assert_eq!(j["error"]["code"], "x");
        assert_eq!(j["error"]["retryable"], false);
    }
}
