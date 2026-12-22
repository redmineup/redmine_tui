//! CLI adapter: argument routing and presentation over `ops`. No Ratatui here.
use crate::discovery;
use crate::ops::{self, IssueFilter, Paging, Request, SearchArgs};
use crate::output::{self, Format, Options, View};
use clap::{Args, Parser, Subcommand};
use std::io::IsTerminal;

#[derive(Parser, Debug)]
#[command(
    name = "redmine_tui",
    about = "Redmine CLI and Herdr TUI (no arguments opens the TUI)"
)]
pub struct Global {
    #[arg(long, global = true)]
    pub connection: Option<String>,
    #[arg(long, global = true)]
    pub profile: Option<String>,
    #[arg(long, global = true, value_enum)]
    pub format: Option<Format>,
    /// Report what a write would do without sending it (not a guarantee: state may change)
    #[arg(long, global = true)]
    pub dry_run: bool,
    /// Dot-path projection, comma separated (unknown fields are an error)
    #[arg(long, global = true, value_delimiter = ',')]
    pub fields: Option<Vec<String>>,
    /// Field set: minimal, standard or full (default: minimal for `issue list`, standard elsewhere)
    #[arg(long, global = true, value_enum)]
    pub view: Option<View>,
    /// Page size for lists
    #[arg(long, global = true, default_value_t = 25)]
    pub limit: usize,
    #[arg(long, global = true, default_value_t = 0)]
    pub offset: usize,
    /// Filter the normalized result locally with a jq program
    #[arg(long, global = true)]
    pub jq: Option<String>,
    /// Fail (exit 13) instead of returning incomplete output
    #[arg(long, global = true)]
    pub strict: bool,
    /// Output budget in characters; whole rows are dropped, never mid-string
    #[arg(long, global = true)]
    pub max_output_chars: Option<usize>,
    /// Accepted for compatibility: machine output never contains ANSI
    #[arg(long, global = true)]
    pub no_color: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

impl Global {
    pub fn options(&self, format: Format) -> Options {
        Options {
            format,
            fields: self.fields.clone(),
            view: self.view.unwrap_or(View::Standard),
            limit: self.limit,
            offset: self.offset,
            jq: self.jq.clone(),
            strict: self.strict,
            max_chars: self.max_output_chars,
        }
    }
}

#[derive(Subcommand, Debug)]
#[allow(clippy::large_enum_variant)]
enum Cmd {
    /// List the available operations
    Commands {
        #[arg(long)]
        resource: Option<String>,
    },
    /// Describe one operation: inputs, permissions, output schema
    Schema { operation: String },
    /// Report what the CLI implements and what is still unknown
    Capabilities,
    /// Saved Connections
    Connection {
        #[command(subcommand)]
        op: ConnOp,
    },
    /// Credential state
    Auth {
        #[command(subcommand)]
        op: AuthOp,
    },
    /// Redmine users
    User {
        #[command(subcommand)]
        op: UserOp,
    },
    /// Issues: list, get, search, statuses, writes
    Issue {
        #[command(subcommand)]
        op: IssueOp,
    },
    /// Projects visible to the user
    Project {
        #[command(subcommand)]
        op: ProjectOp,
    },
    /// Issue statuses
    Status {
        #[command(subcommand)]
        op: MetaOp,
    },
    /// Trackers
    Tracker {
        #[command(subcommand)]
        op: MetaOp,
    },
    /// Issue priorities
    Priority {
        #[command(subcommand)]
        op: MetaOp,
    },
    /// Custom fields (Redmine administrators only)
    Field {
        #[command(subcommand)]
        op: MetaOp,
    },
    /// Search across resource types
    Search {
        #[command(subcommand)]
        op: SearchOp,
    },
    /// Saved issue queries
    Query {
        #[command(subcommand)]
        op: QueryOp,
    },
    /// Time entries: list, summary, log, update, delete
    Time {
        #[command(subcommand)]
        op: TimeOp,
    },
    /// Project versions (roadmap milestones)
    Version {
        #[command(subcommand)]
        op: VersionOp,
    },
    /// Issue categories of a project
    Category {
        #[command(subcommand)]
        op: CategoryOp,
    },
    /// Wiki pages: raw source text, version-guarded updates
    Wiki {
        #[command(subcommand)]
        op: WikiOp,
    },
    /// Attachments: metadata, download, upload and attach, delete
    Attachment {
        #[command(subcommand)]
        op: AttachmentOp,
    },
    /// Project members (users and groups) and their roles
    Membership {
        #[command(subcommand)]
        op: MembershipOp,
    },
    /// Roles that can be given to members
    Role {
        #[command(subcommand)]
        op: RoleOp,
    },
    /// Context of an issue for an agent: deterministic, size-budgeted, no LLM
    Context {
        #[command(subcommand)]
        op: ContextOp,
    },
    /// Read-only batch: many read operations from a JSON file, one result each, in input order
    Batch {
        /// JSON file of operations ([{"id":"a","args":["issue","get","42"]}, ...]), or `-` for stdin
        #[arg(long)]
        input: String,
        /// Operations in flight at once (1-8); OAuth Connections always run one at a time
        #[arg(long, default_value_t = crate::batch::DEFAULT_CONCURRENCY)]
        concurrency: usize,
        /// Server requests the whole batch may make; operations beyond it fail with request_limit_reached
        #[arg(long, default_value_t = crate::batch::DEFAULT_MAX_REQUESTS)]
        max_requests: usize,
    },
    /// External extension executables: registered by absolute path, never run from PATH
    Ext {
        #[command(subcommand)]
        op: ExtOp,
    },
}

#[derive(Subcommand, Debug)]
enum ExtOp {
    /// Register an executable (runs it once to read its commands; records its content hash). Needs operator
    Register {
        name: String,
        /// Absolute path of the executable
        path: String,
        /// Whole-run deadline per call in milliseconds (default 10000, at most 120000)
        #[arg(long)]
        timeout_ms: Option<u64>,
    },
    /// Registered executables and whether each still matches its hash
    List,
    /// Forget a registration (the file is not touched). Needs operator
    Remove { name: String },
    /// Run a command declared by a registered extension (see `commands`)
    Run {
        command: String,
        /// JSON object with the command's inputs
        #[arg(long)]
        args: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
enum ContextOp {
    /// The Context of one issue; --max-output-chars (default 8000) bounds the document in data.text
    Issue {
        id: u64,
        /// minimal (description), coding (+ newest 5 notes, relations), review (+ attachments, 10 notes), full (all notes)
        #[arg(long, default_value = "coding", value_parser = ["minimal", "coding", "review", "full"])]
        preset: String,
        /// Sections instead of the preset's: metadata, description, notes, relations, attachments (comma separated)
        #[arg(long, value_delimiter = ',')]
        include: Vec<String>,
        /// Newest notes to include (overrides the preset)
        #[arg(long)]
        max_notes: Option<usize>,
        /// Keep e-mail addresses and phone numbers (redacted by default)
        #[arg(long)]
        no_redact: bool,
    },
}

#[derive(Subcommand, Debug)]
enum MembershipOp {
    /// Members of a project with their roles
    List {
        #[arg(long)]
        project: String,
    },
    /// By membership id, or by exact member name with --project
    Get {
        member: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Add a user or group (operator profile). The user is an id, @me, or a name (names need Redmine admin rights)
    Add {
        #[arg(long)]
        project: String,
        #[arg(long)]
        user: String,
        /// Role id or exact name; repeat or comma separate
        #[arg(long = "role", value_delimiter = ',', required = true)]
        roles: Vec<String>,
    },
    /// Change roles (operator profile). --role REPLACES the whole set; --add-role/--remove-role change the current set
    Update {
        /// Membership id (not the user id), or an exact member name with --project
        member: String,
        #[arg(long)]
        project: Option<String>,
        /// The complete new role set (replaces, never merges); repeat or comma separate
        #[arg(long = "role", value_delimiter = ',')]
        replace: Vec<String>,
        /// Add this role to the current ones
        #[arg(long = "add-role", value_delimiter = ',')]
        add: Vec<String>,
        /// Remove this directly held role
        #[arg(long = "remove-role", value_delimiter = ',')]
        remove: Vec<String>,
    },
    /// Remove a member from a project (operator profile)
    Remove {
        /// Membership id (not the user id), or an exact member name with --project
        member: String,
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
enum RoleOp {
    /// Roles that can be given to members
    List,
    /// One role by id or exact name, with its permissions
    Get { role: String },
}

#[derive(Subcommand, Debug)]
enum WikiOp {
    /// Pages of a project (title, parent, version)
    List {
        #[arg(long)]
        project: String,
    },
    /// One page with its raw markup; --version reads an older version
    Get {
        title: String,
        #[arg(long)]
        project: String,
        #[arg(long)]
        version: Option<u64>,
        /// Also list the page's attachments
        #[arg(long)]
        attachments: bool,
    },
    /// Create or update a page. Needs exactly one guard: --version N, --create or --overwrite
    Update {
        title: String,
        #[arg(long)]
        project: String,
        /// The new source text (unchanged: no Textile/Markdown conversion)
        #[arg(long)]
        text: Option<String>,
        /// Read the new text from this file, or `-` for stdin
        #[arg(long)]
        file: Option<String>,
        /// Edit summary shown in the page history
        #[arg(long)]
        comments: Option<String>,
        /// The page version your edit is based on (from `wiki get`); a newer page is refused (exit 7)
        #[arg(long)]
        version: Option<u64>,
        /// The page must not exist yet
        #[arg(long)]
        create: bool,
        /// Replace whatever is there, even someone else's newer edit
        #[arg(long)]
        overwrite: bool,
    },
    /// Delete a page (operator profile; child pages become top-level pages)
    Delete {
        title: String,
        #[arg(long)]
        project: String,
    },
}

#[derive(Subcommand, Debug)]
enum AttachmentOp {
    /// Metadata by id (list an issue's with `issue get ID --section attachments`)
    Get { id: u64 },
    /// Download into --dir (default: the working directory) under a sanitized name; never overwrites
    Download {
        id: u64,
        #[arg(long)]
        dir: Option<String>,
        /// Save under this name instead of the Server's
        #[arg(long)]
        name: Option<String>,
    },
    /// Upload a local file (operator profile). With --issue also attach it and verify; without it, prints a token
    Upload {
        file: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        content_type: Option<String>,
        #[arg(long)]
        description: Option<String>,
        /// Attach the upload to this issue
        #[arg(long)]
        issue: Option<u64>,
    },
    /// Attach an upload token (from `attachment upload`) to an issue
    Attach {
        issue: u64,
        #[arg(long)]
        token: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        content_type: Option<String>,
    },
    /// Delete an attachment (operator profile)
    Delete { id: u64 },
}

#[derive(Args, Debug, Default)]
struct TimeFilterArgs {
    /// Id, identifier or exact name (that project only, not its subprojects)
    #[arg(long)]
    project: Option<String>,
    /// @me, a user id, or an exact name/login
    #[arg(long)]
    user: Option<String>,
    #[arg(long)]
    issue: Option<String>,
    /// Activity id or exact name (see `time activity list`)
    #[arg(long)]
    activity: Option<String>,
    /// First day, YYYY-MM-DD
    #[arg(long)]
    from: Option<String>,
    /// Last day, YYYY-MM-DD
    #[arg(long)]
    to: Option<String>,
}

impl TimeFilterArgs {
    fn filter(&self) -> ops::TimeFilter {
        ops::TimeFilter {
            project: self.project.clone(),
            user: self.user.clone(),
            issue: self.issue.clone(),
            activity: self.activity.clone(),
            from: self.from.clone(),
            to: self.to.clone(),
        }
    }
}

/// Time-entry fields shared by log and update; only supplied fields are sent.
#[derive(Args, Debug)]
struct TimeFields {
    /// Issue id (log needs this or --project)
    #[arg(long)]
    issue: Option<String>,
    #[arg(long)]
    project: Option<String>,
    /// Decimal hours such as 1.5 (log needs it)
    #[arg(long, allow_hyphen_values = true)]
    hours: Option<String>,
    /// Activity id or exact name
    #[arg(long)]
    activity: Option<String>,
    /// Day worked, YYYY-MM-DD (default: today on the Server)
    #[arg(long)]
    date: Option<String>,
    /// At most 1024 characters; empty clears it on update
    #[arg(long)]
    comments: Option<String>,
    /// Another user: @me, id or exact name (needs Redmine permission)
    #[arg(long)]
    user: Option<String>,
}

impl TimeFields {
    fn write(&self) -> ops::TimeWrite {
        ops::TimeWrite {
            issue: self.issue.clone(),
            project: self.project.clone(),
            hours: self.hours.clone(),
            activity: self.activity.clone(),
            date: self.date.clone(),
            comments: self.comments.clone(),
            user: self.user.clone(),
        }
    }
}

#[derive(Subcommand, Debug)]
enum TimeOp {
    /// Time entries with explicit filters, server paging, newest first
    List(TimeFilterArgs),
    /// One time entry by id
    Get { id: u64 },
    /// Totals over every matching entry; meta.complete=false when --max-entries cut it short
    Summary {
        #[command(flatten)]
        filter: TimeFilterArgs,
        /// user, project, activity, issue or date
        #[arg(long)]
        by: Option<String>,
        /// Most entries to fetch (100 per request)
        #[arg(long, default_value_t = 5000)]
        max_entries: usize,
    },
    /// Time entry activities
    Activity {
        #[command(subcommand)]
        op: MetaOp,
    },
    /// Log time on an issue or project
    Log(TimeFields),
    /// Update a time entry; only supplied fields are sent
    Update {
        id: u64,
        #[command(flatten)]
        fields: TimeFields,
    },
    /// Delete a time entry (operator profile)
    Delete { id: u64 },
}

#[derive(Args, Debug)]
struct VersionFields {
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    description: Option<String>,
    /// open, locked or closed
    #[arg(long)]
    status: Option<String>,
    /// none, descendants, hierarchy, tree or system
    #[arg(long)]
    sharing: Option<String>,
    /// YYYY-MM-DD, or none to clear
    #[arg(long, allow_hyphen_values = true)]
    due: Option<String>,
}

impl VersionFields {
    fn write(&self) -> ops::VersionWrite {
        ops::VersionWrite {
            name: self.name.clone(),
            description: self.description.clone(),
            status: self.status.clone(),
            sharing: self.sharing.clone(),
            due: self.due.clone(),
        }
    }
}

#[derive(Subcommand, Debug)]
enum VersionOp {
    /// Versions of a project (including shared ones)
    List {
        #[arg(long)]
        project: String,
    },
    /// By id, or by exact name with --project
    Get {
        version: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Create a version in a project
    Create {
        #[arg(long)]
        project: String,
        #[command(flatten)]
        fields: VersionFields,
    },
    /// Update a version; only supplied fields are sent
    Update {
        version: String,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        fields: VersionFields,
    },
    /// Delete a version (operator profile; the Server refuses while issues use it)
    Delete {
        version: String,
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Args, Debug)]
struct CategoryFields {
    #[arg(long)]
    name: Option<String>,
    /// Default assignee: @me, id, exact project member name, or none
    #[arg(long)]
    assignee: Option<String>,
}

impl CategoryFields {
    fn write(&self) -> ops::CategoryWrite {
        ops::CategoryWrite {
            name: self.name.clone(),
            assignee: self.assignee.clone(),
        }
    }
}

#[derive(Subcommand, Debug)]
enum CategoryOp {
    /// Issue categories of a project
    List {
        #[arg(long)]
        project: String,
    },
    /// By id, or by exact name with --project
    Get {
        category: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Create a category in a project
    Create {
        #[arg(long)]
        project: String,
        #[command(flatten)]
        fields: CategoryFields,
    },
    /// Update a category; only supplied fields are sent
    Update {
        category: String,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        fields: CategoryFields,
    },
    /// Delete a category (operator profile)
    Delete {
        category: String,
        #[arg(long)]
        project: Option<String>,
        /// Move its issues to this category (id or exact name) instead of leaving them uncategorised
        #[arg(long)]
        reassign_to: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
enum MetaOp {
    List,
}
#[derive(Subcommand, Debug)]
enum ProjectOp {
    List,
    /// One project by id, identifier or exact name
    Get {
        project: String,
    },
}
#[derive(Subcommand, Debug)]
enum QueryOp {
    List,
    /// One saved query by id or exact name (run it with `issue list --query`)
    Get {
        query: String,
    },
}
#[derive(Subcommand, Debug)]
enum SearchOp {
    /// /search.json over the chosen resource types (default: all)
    All {
        q: String,
        /// issues, news, documents, changesets, wiki_pages, messages, projects (repeat or comma separate)
        #[arg(long = "type", value_delimiter = ',')]
        types: Vec<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        open_issues: bool,
        #[arg(long)]
        titles_only: bool,
    },
}

#[derive(Args, Debug)]
struct IssueListArgs {
    /// Id, identifier or exact name
    #[arg(long)]
    project: Option<String>,
    /// open (default), closed, all, or status names/ids separated by commas
    #[arg(long)]
    status: Option<String>,
    #[arg(long)]
    tracker: Option<String>,
    /// @me, none, a user id or an exact name/login
    #[arg(long)]
    assignee: Option<String>,
    #[arg(long)]
    priority: Option<String>,
    #[arg(long)]
    parent: Option<String>,
    /// YYYY-MM-DD, >=D, <=D, D1..D2, >t-N, today, yesterday, week, month, year, none, any
    #[arg(long, allow_hyphen_values = true)]
    created: Option<String>,
    #[arg(long, allow_hyphen_values = true)]
    updated: Option<String>,
    /// Issues updated at or after this instant (2026-11-10T12:00:00Z, or a date = 00:00 UTC); lists closed ones too unless --status is given
    #[arg(long)]
    updated_since: Option<String>,
    #[arg(long, allow_hyphen_values = true)]
    start: Option<String>,
    #[arg(long, allow_hyphen_values = true)]
    due: Option<String>,
    /// Custom field filter ID=VALUE (repeatable)
    #[arg(long, alias = "custom-field")]
    cf: Vec<String>,
    /// column[:desc], comma separated
    #[arg(long)]
    sort: Option<String>,
    /// Run a saved query (id or exact name); cannot be combined with other filters
    #[arg(long)]
    query: Option<String>,
}

impl IssueListArgs {
    fn filter(&self) -> IssueFilter {
        IssueFilter {
            project: self.project.clone(),
            status: self.status.clone(),
            tracker: self.tracker.clone(),
            assignee: self.assignee.clone(),
            priority: self.priority.clone(),
            parent: self.parent.clone(),
            created: self.created.clone(),
            updated: self.updated.clone(),
            updated_since: self.updated_since.clone(),
            start: self.start.clone(),
            due: self.due.clone(),
            cf: self.cf.clone(),
            sort: self.sort.clone(),
            query: self.query.clone(),
        }
    }
}

#[derive(Subcommand, Debug)]
enum ConnOp {
    List,
    Current,
    Use {
        name: String,
    },
    /// Save a new OAuth Connection and log in (Redmine 6.1+); the client secret comes from stdin or a variable, never argv
    Add {
        name: String,
        /// Address of the Redmine, e.g. https://redmine.example.com
        #[arg(long)]
        url: String,
        /// The application's UID (Administration -> Applications)
        #[arg(long)]
        client_id: String,
        /// Read the client secret from the first line of stdin and store it (omit for a non-confidential application)
        #[arg(long)]
        secret_stdin: bool,
        /// Loopback port of the redirect (default 53682)
        #[arg(long)]
        port: Option<u16>,
        /// Only save the Connection; log in later with `auth login`
        #[arg(long)]
        no_login: bool,
        #[command(flatten)]
        login: LoginArgs,
    },
}
#[derive(clap::Args, Debug, Clone)]
struct LoginArgs {
    /// Do not try to open a browser (headless host); open the printed URL anywhere that can reach this machine's loopback port
    #[arg(long)]
    no_browser: bool,
    /// Paste the code Redmine shows instead of waiting for a redirect; the application needs the redirect URI urn:ietf:wg:oauth:2.0:oob (`connection add` remembers it)
    #[arg(long)]
    oob: bool,
    /// Ask for exactly these scopes (separated by spaces) and remember them; `auto` returns to the automatic choice
    #[arg(long)]
    scopes: Option<String>,
    /// Log in from the application page (administrators): press Authorize there; it grants every scope of the application
    #[arg(long, conflicts_with = "scopes")]
    app_page: bool,
}
impl LoginArgs {
    fn opts(&self) -> crate::ops::LoginOpts {
        crate::ops::LoginOpts {
            no_browser: self.no_browser,
            oob: self.oob,
            scopes: self.scopes.clone(),
            app_page: self.app_page,
        }
    }
}
#[derive(Subcommand, Debug)]
enum AuthOp {
    Status,
    /// OAuth login without the TUI: prints the authorization URL, waits for the redirect on the loopback port
    Login {
        #[command(flatten)]
        login: LoginArgs,
    },
    /// Remove the stored OAuth tokens (the client secret stays)
    Logout,
}
#[derive(Subcommand, Debug)]
enum UserOp {
    Me,
    /// Redmine administrators only
    List {
        #[arg(long)]
        name: Option<String>,
        /// active, registered or locked
        #[arg(long)]
        status: Option<String>,
    },
    /// By id, @me or an exact name/login
    Get {
        user: String,
    },
}
#[derive(Subcommand, Debug)]
#[allow(clippy::large_enum_variant)]
enum IssueOp {
    List(IssueListArgs),
    /// One issue; associations only with --section
    Get {
        id: u64,
        /// description, custom_fields, notes, journals, relations, attachments, children, allowed_statuses
        #[arg(long, value_delimiter = ',')]
        section: Vec<String>,
        /// With notes/journals: the newest N
        #[arg(long)]
        last: Option<usize>,
    },
    /// Full-text search over issues
    Search {
        q: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        open_issues: bool,
        #[arg(long)]
        titles_only: bool,
    },
    /// Statuses this issue may move to
    AllowedStatuses {
        id: u64,
    },
    /// Journals after a cursor: --since TIME (inclusive) or --after-journal ID (exclusive); returns the next cursor
    Changes {
        id: u64,
        /// 2026-11-10T12:00:00Z (or with an offset), or a date = 00:00 UTC; journals created or edited at or after it
        #[arg(long)]
        since: Option<String>,
        /// Journals with a greater id (exactly once, oldest first)
        #[arg(long)]
        after_journal: Option<u64>,
    },
    /// Create an issue; only the supplied fields are sent
    Create(IssueFields),
    /// Update an issue; only the supplied fields are sent
    Update {
        id: u64,
        #[command(flatten)]
        fields: IssueFields,
    },
    Delete {
        id: u64,
    },
    /// Issue notes
    Note {
        #[command(subcommand)]
        op: NoteOp,
    },
    /// Issue relations
    Relation {
        #[command(subcommand)]
        op: RelationOp,
    },
}

/// Issue fields shared by create and update. Names are resolved against the Server; `none` clears assignee, parent, category, version, dates.
#[derive(Args, Debug)]
struct IssueFields {
    /// Id, identifier or exact name (required for create; on update moves the issue)
    #[arg(long)]
    project: Option<String>,
    #[arg(long)]
    subject: Option<String>,
    /// Read the description from this file, or `-` for stdin
    #[arg(long)]
    description_file: Option<String>,
    #[arg(long)]
    tracker: Option<String>,
    /// Id or exact name; on update checked against the issue's allowed statuses
    #[arg(long)]
    status: Option<String>,
    #[arg(long)]
    priority: Option<String>,
    /// @me, none, id or exact project member name
    #[arg(long)]
    assignee: Option<String>,
    #[arg(long)]
    category: Option<String>,
    /// Fixed version: id, exact name or none
    #[arg(long = "fixed-version", visible_alias = "version")]
    version: Option<String>,
    /// Parent issue id or none
    #[arg(long)]
    parent: Option<String>,
    #[arg(long, allow_hyphen_values = true)]
    start: Option<String>,
    #[arg(long, allow_hyphen_values = true)]
    due: Option<String>,
    #[arg(long)]
    estimated_hours: Option<String>,
    #[arg(long)]
    done_ratio: Option<String>,
    /// Issue privacy: `--private` or `--private false`
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    private: Option<bool>,
    /// Custom field ID=VALUE (repeatable)
    #[arg(long, alias = "custom-field")]
    cf: Vec<String>,
}

impl IssueFields {
    fn write(&self) -> Result<ops::IssueWrite, String> {
        Ok(ops::IssueWrite {
            project: self.project.clone(),
            tracker: self.tracker.clone(),
            subject: self.subject.clone(),
            description: self
                .description_file
                .as_deref()
                .map(read_text)
                .transpose()?,
            status: self.status.clone(),
            priority: self.priority.clone(),
            assignee: self.assignee.clone(),
            category: self.category.clone(),
            version: self.version.clone(),
            parent: self.parent.clone(),
            start: self.start.clone(),
            due: self.due.clone(),
            estimated_hours: self.estimated_hours.clone(),
            done_ratio: self.done_ratio.clone(),
            private: self.private,
            cf: self.cf.clone(),
        })
    }
}

/// A file path, or `-` for stdin.
fn read_text(path: &str) -> Result<String, String> {
    use std::io::Read;
    if path == "-" {
        let mut s = String::new();
        return std::io::stdin()
            .read_to_string(&mut s)
            .map(|_| s)
            .map_err(|e| format!("cannot read stdin: {e}"));
    }
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{path} is a symbolic link: give the real path"));
    }
    if !meta.is_file() {
        return Err(format!("{path} is not a regular file"));
    }
    if meta.len() > MAX_TEXT_FILE as u64 {
        return Err(format!(
            "{path} is too large for --file (max {MAX_TEXT_FILE} bytes)"
        ));
    }
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))
}

/// Largest text file `--file` / `--description-file` will read.
const MAX_TEXT_FILE: usize = 1 << 20;

#[derive(Subcommand, Debug)]
enum NoteOp {
    /// Notes (journals with text); newest N with --last
    List {
        id: u64,
        #[arg(long)]
        last: Option<usize>,
    },
    /// Add a note: text argument, or --file PATH (`-` for stdin)
    Add {
        id: u64,
        text: Option<String>,
        #[arg(long)]
        file: Option<String>,
        /// Private note (never implied)
        #[arg(long)]
        private: bool,
    },
}

#[derive(Subcommand, Debug)]
enum RelationOp {
    List {
        id: u64,
    },
    Add {
        id: u64,
        /// The other issue id
        #[arg(long)]
        target: u64,
        /// relates, duplicates, duplicated, blocks, blocked, precedes, follows, copied_to, copied_from
        #[arg(long = "type", default_value = "relates")]
        kind: String,
        /// Days; only for precedes and follows
        #[arg(long)]
        delay: Option<u32>,
    },
    /// By relation id (from `relation list`), not an issue id
    Remove {
        relation_id: u64,
    },
}

#[allow(clippy::large_enum_variant)]
pub enum Route {
    Tui,
    Action(String),
    StoreSecret(String, String),
    Run(Global, Request),
    Usage(clap::Error),
}

/// Global flags whose value an agent may glue to the flag in one word (`"--profile developer"`, a shell variable that zsh does not split).
const SPLIT_FLAGS: &[&str] = &[
    "--profile",
    "--connection",
    "--format",
    "--view",
    "--limit",
    "--offset",
];

/// Forgives two slips agents make often: `issue note ID` for `issue note add ID`, and a flag with its value in one argument.
fn normalize_args(args: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(args.len() + 1);
    for (i, a) in args.iter().enumerate() {
        // The word before may be a text flag (`--text "--profile x"`): then this is its value, not a flag.
        let after_text_flag = i > 0
            && args[i - 1].starts_with("--")
            && !args[i - 1].contains('=')
            && !SPLIT_FLAGS.contains(&args[i - 1].as_str());
        match a.split_once(' ') {
            Some((flag, value))
                if i > 0
                    && !after_text_flag
                    && SPLIT_FLAGS.contains(&flag)
                    && !value.trim().is_empty()
                    && !value.trim().contains(' ') =>
            {
                out.push(flag.to_string());
                out.push(value.trim().to_string());
            }
            _ => out.push(a.clone()),
        }
    }
    if let Some(i) = out.windows(3).position(|w| {
        w[0] == "issue"
            && w[1] == "note"
            && !w[2].is_empty()
            && w[2].bytes().all(|b| b.is_ascii_digit())
    }) {
        out.insert(i + 2, "add".to_string());
    }
    out
}

pub fn route(args: &[String]) -> Route {
    match args.get(1).map(String::as_str) {
        None => return Route::Tui,
        Some("--action") => {
            return Route::Action(args.get(2).cloned().unwrap_or_else(|| "open".into()));
        }
        Some("--store-secret") if args.len() == 4 => {
            return Route::StoreSecret(args[2].clone(), args[3].clone());
        }
        _ => {}
    }
    let args = &normalize_args(args);
    match Global::try_parse_from(args) {
        Ok(g) => {
            let page = Paging {
                offset: g.offset,
                limit: g.limit,
            };
            let req = match &g.cmd {
                Cmd::Ext { op } => match op {
                    ExtOp::Register {
                        name,
                        path,
                        timeout_ms,
                    } => Request::ExtRegister {
                        name: name.clone(),
                        path: path.clone(),
                        timeout_ms: *timeout_ms,
                    },
                    ExtOp::List => Request::ExtList,
                    ExtOp::Remove { name } => Request::ExtRemove { name: name.clone() },
                    ExtOp::Run { command, args } => Request::ExtRun {
                        command: command.clone(),
                        args: args.clone(),
                    },
                },
                Cmd::Batch {
                    input,
                    concurrency,
                    max_requests,
                } => match read_text(input) {
                    Ok(text) => Request::Batch {
                        input: text,
                        concurrency: *concurrency,
                        max_requests: *max_requests,
                    },
                    Err(m) => {
                        return Route::Usage(clap::Error::raw(
                            clap::error::ErrorKind::Io,
                            m + "\n",
                        ));
                    }
                },
                Cmd::Issue {
                    op:
                        IssueOp::Changes {
                            id,
                            since,
                            after_journal,
                        },
                } => Request::IssueChanges {
                    id: *id,
                    since: since.clone(),
                    after_journal: *after_journal,
                    limit: g.limit,
                },
                Cmd::Issue {
                    op: IssueOp::Create(f),
                } => match f.write() {
                    Ok(w) => Request::IssueCreate(w),
                    Err(m) => {
                        return Route::Usage(clap::Error::raw(
                            clap::error::ErrorKind::Io,
                            m + "\n",
                        ));
                    }
                },
                Cmd::Issue {
                    op: IssueOp::Update { id, fields },
                } => match fields.write() {
                    Ok(w) => Request::IssueUpdate { id: *id, w },
                    Err(m) => {
                        return Route::Usage(clap::Error::raw(
                            clap::error::ErrorKind::Io,
                            m + "\n",
                        ));
                    }
                },
                Cmd::Issue {
                    op:
                        IssueOp::Note {
                            op: NoteOp::List { id, last },
                        },
                } => Request::IssueNoteList {
                    id: *id,
                    last: *last,
                },
                Cmd::Issue {
                    op:
                        IssueOp::Note {
                            op:
                                NoteOp::Add {
                                    id,
                                    text,
                                    file,
                                    private,
                                },
                        },
                } => {
                    let body = match (text, file) {
                        (Some(t), None) => Ok(t.clone()),
                        (None, Some(f)) => read_text(f),
                        _ => Err(
                            "give the note as text or with --file, not both and not neither"
                                .to_string(),
                        ),
                    };
                    match body {
                        Ok(text) => Request::IssueNoteAdd {
                            id: *id,
                            text,
                            private: *private,
                        },
                        Err(m) => {
                            return Route::Usage(clap::Error::raw(
                                clap::error::ErrorKind::Io,
                                m + "\n",
                            ));
                        }
                    }
                }
                Cmd::Issue {
                    op:
                        IssueOp::Relation {
                            op: RelationOp::List { id },
                        },
                } => Request::IssueRelationList { id: *id },
                Cmd::Issue {
                    op:
                        IssueOp::Relation {
                            op:
                                RelationOp::Add {
                                    id,
                                    target,
                                    kind,
                                    delay,
                                },
                        },
                } => Request::IssueRelationAdd {
                    id: *id,
                    target: *target,
                    kind: kind.clone(),
                    delay: *delay,
                },
                Cmd::Issue {
                    op:
                        IssueOp::Relation {
                            op: RelationOp::Remove { relation_id },
                        },
                } => Request::IssueRelationRemove {
                    relation_id: *relation_id,
                },
                Cmd::Commands { resource } => Request::Commands {
                    resource: resource.clone(),
                },
                Cmd::Schema { operation } => Request::Schema {
                    op: operation.clone(),
                },
                Cmd::Capabilities => Request::Capabilities,
                Cmd::Connection { op: ConnOp::List } => Request::ConnectionList,
                Cmd::Connection {
                    op: ConnOp::Current,
                } => Request::ConnectionCurrent,
                Cmd::Connection {
                    op: ConnOp::Use { name },
                } => Request::ConnectionUse { name: name.clone() },
                Cmd::Connection {
                    op:
                        ConnOp::Add {
                            name,
                            url,
                            client_id,
                            secret_stdin,
                            port,
                            no_login,
                            login,
                        },
                } => Request::ConnectionAdd(crate::ops::NewConnection {
                    name: name.clone(),
                    url: url.clone(),
                    client_id: client_id.clone(),
                    secret_stdin: *secret_stdin,
                    port: port.unwrap_or(0),
                    no_login: *no_login,
                    login: login.opts(),
                }),
                Cmd::Auth { op: AuthOp::Status } => Request::AuthStatus,
                Cmd::Auth {
                    op: AuthOp::Login { login },
                } => Request::AuthLogin(login.opts()),
                Cmd::Auth { op: AuthOp::Logout } => Request::AuthLogout,
                Cmd::User { op: UserOp::Me } => Request::UserMe,
                Cmd::Project {
                    op: ProjectOp::List,
                } => Request::ProjectList { page },
                Cmd::Project {
                    op: ProjectOp::Get { project },
                } => Request::ProjectGet {
                    project: project.clone(),
                },
                Cmd::User {
                    op: UserOp::List { name, status },
                } => Request::UserList {
                    name: name.clone(),
                    status: status.clone(),
                    page,
                },
                Cmd::User {
                    op: UserOp::Get { user },
                } => Request::UserGet { user: user.clone() },
                Cmd::Status { .. } => Request::StatusList,
                Cmd::Tracker { .. } => Request::TrackerList,
                Cmd::Priority { .. } => Request::PriorityList,
                Cmd::Field { .. } => Request::FieldList,
                Cmd::Query { op: QueryOp::List } => Request::QueryList { page },
                Cmd::Query {
                    op: QueryOp::Get { query },
                } => Request::QueryGet {
                    query: query.clone(),
                },
                Cmd::Search {
                    op:
                        SearchOp::All {
                            q,
                            types,
                            project,
                            open_issues,
                            titles_only,
                        },
                } => Request::SearchAll(SearchArgs {
                    q: q.clone(),
                    types: types.clone(),
                    project: project.clone(),
                    titles_only: *titles_only,
                    open_issues: *open_issues,
                    page: Some(page),
                }),
                Cmd::Issue {
                    op: IssueOp::List(a),
                } => Request::IssueList {
                    filter: a.filter(),
                    page,
                },
                Cmd::Issue {
                    op: IssueOp::Get { id, section, last },
                } => Request::IssueGet {
                    id: *id,
                    sections: section.clone(),
                    last: *last,
                },
                Cmd::Issue {
                    op:
                        IssueOp::Search {
                            q,
                            project,
                            open_issues,
                            titles_only,
                        },
                } => Request::IssueSearch(SearchArgs {
                    q: q.clone(),
                    types: vec![],
                    project: project.clone(),
                    titles_only: *titles_only,
                    open_issues: *open_issues,
                    page: Some(page),
                }),
                Cmd::Issue {
                    op: IssueOp::AllowedStatuses { id },
                } => Request::IssueAllowedStatuses { id: *id },
                Cmd::Issue {
                    op: IssueOp::Delete { id },
                } => Request::IssueDelete { id: *id },
                Cmd::Time { op } => match op {
                    TimeOp::List(f) => Request::TimeList {
                        filter: f.filter(),
                        page,
                    },
                    TimeOp::Get { id } => Request::TimeGet { id: *id },
                    TimeOp::Summary {
                        filter,
                        by,
                        max_entries,
                    } => Request::TimeSummary {
                        filter: filter.filter(),
                        by: by.clone(),
                        max_entries: *max_entries,
                    },
                    TimeOp::Activity { .. } => Request::TimeActivityList,
                    TimeOp::Log(f) => Request::TimeLog(f.write()),
                    TimeOp::Update { id, fields } => Request::TimeUpdate {
                        id: *id,
                        w: fields.write(),
                    },
                    TimeOp::Delete { id } => Request::TimeDelete { id: *id },
                },
                Cmd::Version { op } => match op {
                    VersionOp::List { project } => Request::VersionList {
                        project: project.clone(),
                        page,
                    },
                    VersionOp::Get { version, project } => Request::VersionGet {
                        version: version.clone(),
                        project: project.clone(),
                    },
                    VersionOp::Create { project, fields } => Request::VersionCreate {
                        project: project.clone(),
                        w: fields.write(),
                    },
                    VersionOp::Update {
                        version,
                        project,
                        fields,
                    } => Request::VersionUpdate {
                        version: version.clone(),
                        project: project.clone(),
                        w: fields.write(),
                    },
                    VersionOp::Delete { version, project } => Request::VersionDelete {
                        version: version.clone(),
                        project: project.clone(),
                    },
                },
                Cmd::Category { op } => match op {
                    CategoryOp::List { project } => Request::CategoryList {
                        project: project.clone(),
                        page,
                    },
                    CategoryOp::Get { category, project } => Request::CategoryGet {
                        category: category.clone(),
                        project: project.clone(),
                    },
                    CategoryOp::Create { project, fields } => Request::CategoryCreate {
                        project: project.clone(),
                        w: fields.write(),
                    },
                    CategoryOp::Update {
                        category,
                        project,
                        fields,
                    } => Request::CategoryUpdate {
                        category: category.clone(),
                        project: project.clone(),
                        w: fields.write(),
                    },
                    CategoryOp::Delete {
                        category,
                        project,
                        reassign_to,
                    } => Request::CategoryDelete {
                        category: category.clone(),
                        project: project.clone(),
                        reassign_to: reassign_to.clone(),
                    },
                },
                Cmd::Wiki { op } => match op {
                    WikiOp::List { project } => Request::WikiList {
                        project: project.clone(),
                        page,
                    },
                    WikiOp::Get {
                        title,
                        project,
                        version,
                        attachments,
                    } => Request::WikiGet {
                        project: project.clone(),
                        title: title.clone(),
                        version: *version,
                        attachments: *attachments,
                    },
                    WikiOp::Update {
                        title,
                        project,
                        text,
                        file,
                        comments,
                        version,
                        create,
                        overwrite,
                    } => {
                        let text = match (text, file) {
                            (Some(t), None) => Ok(Some(t.clone())),
                            (None, Some(f)) => read_text(f).map(Some),
                            (None, None) => Ok(None),
                            _ => Err("give the text with --text or --file, not both".to_string()),
                        };
                        match text {
                            Ok(text) => Request::WikiUpdate {
                                project: project.clone(),
                                title: title.clone(),
                                w: ops::WikiWrite {
                                    text,
                                    comments: comments.clone(),
                                    version: *version,
                                    create: *create,
                                    overwrite: *overwrite,
                                },
                            },
                            Err(m) => {
                                return Route::Usage(clap::Error::raw(
                                    clap::error::ErrorKind::Io,
                                    m + "\n",
                                ));
                            }
                        }
                    }
                    WikiOp::Delete { title, project } => Request::WikiDelete {
                        project: project.clone(),
                        title: title.clone(),
                    },
                },
                Cmd::Attachment { op } => match op {
                    AttachmentOp::Get { id } => Request::AttachmentGet { id: *id },
                    AttachmentOp::Download { id, dir, name } => Request::AttachmentDownload {
                        id: *id,
                        dir: dir.clone(),
                        name: name.clone(),
                    },
                    AttachmentOp::Upload {
                        file,
                        name,
                        content_type,
                        description,
                        issue,
                    } => Request::AttachmentUpload(ops::UploadArgs {
                        file: file.clone(),
                        name: name.clone(),
                        content_type: content_type.clone(),
                        description: description.clone(),
                        issue: *issue,
                    }),
                    AttachmentOp::Attach {
                        issue,
                        token,
                        name,
                        description,
                        content_type,
                    } => Request::AttachmentAttach {
                        issue: *issue,
                        token: token.clone(),
                        name: name.clone(),
                        description: description.clone(),
                        content_type: content_type.clone(),
                    },
                    AttachmentOp::Delete { id } => Request::AttachmentDelete { id: *id },
                },
                Cmd::Membership { op } => match op {
                    MembershipOp::List { project } => Request::MembershipList {
                        project: project.clone(),
                        page,
                    },
                    MembershipOp::Get { member, project } => Request::MembershipGet {
                        member: member.clone(),
                        project: project.clone(),
                    },
                    MembershipOp::Add {
                        project,
                        user,
                        roles,
                    } => Request::MembershipAdd {
                        project: project.clone(),
                        user: user.clone(),
                        roles: roles.clone(),
                    },
                    MembershipOp::Update {
                        member,
                        project,
                        replace,
                        add,
                        remove,
                    } => Request::MembershipUpdate {
                        member: member.clone(),
                        project: project.clone(),
                        change: ops::RoleChange {
                            replace: replace.clone(),
                            add: add.clone(),
                            remove: remove.clone(),
                        },
                    },
                    MembershipOp::Remove { member, project } => Request::MembershipRemove {
                        member: member.clone(),
                        project: project.clone(),
                    },
                },
                Cmd::Context {
                    op:
                        ContextOp::Issue {
                            id,
                            preset,
                            include,
                            max_notes,
                            no_redact,
                        },
                } => Request::ContextIssue {
                    id: *id,
                    opts: crate::ctxread::Opts {
                        preset: preset.clone(),
                        include: include.clone(),
                        max_notes: *max_notes,
                        budget: g.max_output_chars.unwrap_or(crate::ctxread::DEFAULT_BUDGET),
                        redact: !*no_redact,
                    },
                },
                Cmd::Role { op } => match op {
                    RoleOp::List => Request::RoleList { page },
                    RoleOp::Get { role } => Request::RoleGet { role: role.clone() },
                },
            };
            Route::Run(g, req)
        }
        Err(e) => Route::Usage(e),
    }
}

/// Renders an operation result with the global output options.
#[cfg(test)]
pub fn finish(
    g: &Global,
    req: &Request,
    result: Result<serde_json::Value, ops::Error>,
    fmt: Format,
) -> Result<String, ops::Error> {
    finish_paged(g, req, result.map(|v| (v, None)), fmt)
}

/// `total` is the Server's count for server-paged lists (the rows are already the requested window).
pub fn finish_paged(
    g: &Global,
    req: &Request,
    result: Result<(serde_json::Value, Option<usize>), ops::Error>,
    fmt: Format,
) -> Result<String, ops::Error> {
    let (data, total) = result?;
    let mut o = g.options(fmt);
    if g.view.is_none() && matches!(req, Request::IssueList { .. }) {
        o.view = View::Minimal;
    }
    if matches!(req, Request::ContextIssue { .. }) {
        o.max_chars = None; // the budget already bounded the document inside data.text
        if matches!(fmt, Format::Text | Format::Table) && o.jq.is_none() && o.fields.is_none() {
            let cut = data["sections"]
                .as_object()
                .is_some_and(|m| m.values().any(|s| s["complete"] == false));
            if cut && o.strict {
                return Err(ops::Error::new(
                    "incomplete_output",
                    "output is incomplete (--strict)",
                    13,
                    false,
                ));
            }
            return Ok(data["text"].as_str().unwrap_or_default().trim_end().into());
        }
    }
    output::render_paged(&data, total, &discovery::shape_for(req), &o)
}

/// A batch prints its whole result object even when items failed, then exits 11 (partial failure) with one
/// error document on stderr. `--strict` is not applied to the envelope: exit 11 already reports incompleteness, and
/// failing with exit 13 would throw away the items that did succeed.
fn run_batch(g: &Global, req: &Request, ctx: &crate::session::Ctx, fmt: Format) -> i32 {
    let shown = crate::session::run_paged(req, ctx).and_then(|(data, _)| {
        let mut o = g.options(fmt);
        o.strict = false;
        output::render_paged(&data, None, &discovery::shape_for(req), &o).map(|s| (data, s))
    });
    match shown {
        Ok((data, out)) => {
            println!("{out}");
            let s = &data["summary"];
            let failed = s["failed"].as_u64().unwrap_or(0);
            if failed == 0 {
                return 0;
            }
            let idx: Vec<u64> = data["results"]
                .as_array()
                .map(|r| {
                    r.iter()
                        .filter(|x| x["ok"] == false)
                        .filter_map(|x| x["index"].as_u64())
                        .collect()
                })
                .unwrap_or_default();
            let mut e = ops::Error::new(
                "partial_failure",
                &format!(
                    "{failed} of {} operations failed; the results are on stdout",
                    s["total"]
                ),
                11,
                false,
            );
            e.details =
                serde_json::json!({"failed": failed, "total": s["total"], "failed_indexes": idx});
            eprintln!("{}", e.to_json());
            e.exit_code()
        }
        Err(e) => {
            eprintln!("{}", e.to_json());
            e.exit_code()
        }
    }
}

/// Runs one operation and prints it. Success data goes to stdout, errors to stderr (JSON). Returns the exit code.
pub fn run(g: &Global, req: &Request) -> i32 {
    // `context issue` is a document for an agent: the text alone, without the JSON envelope, unless a format is asked for.
    let fmt = g.format.unwrap_or(
        if std::io::stdout().is_terminal() || matches!(req, Request::ContextIssue { .. }) {
            Format::Text
        } else {
            Format::Json
        },
    );
    let ctx = crate::session::Ctx {
        profile: g.profile.clone(),
        connection: g.connection.clone(),
        dry_run: g.dry_run,
    };
    if matches!(req, Request::Batch { .. }) {
        return run_batch(g, req, &ctx, fmt);
    }
    match finish_paged(g, req, crate::session::run_paged(req, &ctx), fmt) {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err(e) => {
            eprintln!("{}", e.to_json());
            e.exit_code()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn a_normalized(v: &[&str]) -> Vec<String> {
        normalize_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn note_without_add_and_glued_flags_are_forgiven() {
        assert_eq!(
            a_normalized(&["redmine_tui", "issue", "note", "5", "--file", "n.md"]),
            ["redmine_tui", "issue", "note", "add", "5", "--file", "n.md"]
        );
        assert_eq!(
            a_normalized(&[
                "redmine_tui",
                "--dry-run",
                "--profile developer",
                "issue",
                "get",
                "5"
            ]),
            [
                "redmine_tui",
                "--dry-run",
                "--profile developer",
                "issue",
                "get",
                "5"
            ],
            "after a flag that may take text the word is left alone"
        );
        assert_eq!(
            a_normalized(&["redmine_tui", "issue", "note", "list", "5"]),
            ["redmine_tui", "issue", "note", "list", "5"]
        );
        assert_eq!(
            a_normalized(&["redmine_tui", "--profile developer", "issue", "get", "5"]),
            ["redmine_tui", "--profile", "developer", "issue", "get", "5"]
        );
        assert_eq!(
            a_normalized(&[
                "redmine_tui",
                "issue",
                "note",
                "add",
                "5",
                "--text",
                "--profile x"
            ]),
            [
                "redmine_tui",
                "issue",
                "note",
                "add",
                "5",
                "--text",
                "--profile x"
            ]
        );
    }

    fn a(v: &[&str]) -> Vec<String> {
        std::iter::once("redmine_tui")
            .chain(v.iter().copied())
            .map(String::from)
            .collect()
    }

    #[test]
    fn no_args_opens_tui() {
        assert!(matches!(route(&a(&[])), Route::Tui));
    }

    #[test]
    fn legacy_action_preserved() {
        assert!(matches!(route(&a(&["--action", "open"])), Route::Action(n) if n == "open"));
        assert!(matches!(route(&a(&["--action"])), Route::Action(n) if n == "open"));
    }

    #[test]
    fn legacy_store_secret_preserved() {
        assert!(
            matches!(route(&a(&["--store-secret", "c", "api_key"])), Route::StoreSecret(c, k) if c == "c" && k == "api_key")
        );
    }

    #[test]
    fn commands_routes_to_operation() {
        match route(&a(&["--format", "json", "commands", "--resource", "meta"])) {
            Route::Run(g, Request::Commands { resource }) => {
                assert_eq!(g.format, Some(Format::Json));
                assert_eq!(resource.as_deref(), Some("meta"));
            }
            _ => panic!("not a run"),
        }
    }

    #[test]
    fn global_options_accepted() {
        match route(&a(&[
            "--connection",
            "x",
            "--profile",
            "readonly",
            "commands",
        ])) {
            Route::Run(g, _) => {
                assert_eq!(g.connection.as_deref(), Some("x"));
                assert_eq!(g.profile.as_deref(), Some("readonly"));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn unknown_command_is_usage_error() {
        assert!(matches!(route(&a(&["bogus"])), Route::Usage(..)));
    }

    fn global(v: &[&str]) -> (Global, Request) {
        match route(&a(v)) {
            Route::Run(g, r) => (g, r),
            _ => panic!("not a run"),
        }
    }
    fn local(v: &[&str], fmt: Format) -> Result<String, ops::Error> {
        let (g, r) = global(v);
        finish(&g, &r, ops::execute(&r), fmt)
    }

    #[test]
    fn output_options_parse_anywhere() {
        let (g, _) = global(&[
            "commands",
            "--fields",
            "name,summary",
            "--view",
            "minimal",
            "--limit",
            "2",
            "--offset",
            "1",
            "--strict",
            "--max-output-chars",
            "500",
            "--jq",
            ".[0]",
            "--no-color",
        ]);
        let o = g.options(Format::Json);
        assert_eq!(
            o.fields,
            Some(vec!["name".to_string(), "summary".to_string()])
        );
        assert_eq!(
            (o.view, o.limit, o.offset, o.strict, o.max_chars),
            (View::Minimal, 2, 1, true, Some(500))
        );
        assert_eq!(o.jq.as_deref(), Some(".[0]"));
        let (g, _) = global(&["commands"]);
        let o = g.options(Format::Json);
        assert_eq!(
            (o.view, o.limit, o.offset, o.strict),
            (View::Standard, 25, 0, false)
        );
    }

    #[test]
    fn discovery_commands_route() {
        assert!(
            matches!(global(&["schema", "commands"]).1, Request::Schema { op } if op == "commands")
        );
        assert!(matches!(global(&["capabilities"]).1, Request::Capabilities));
    }

    #[test]
    fn json_envelope_with_page() {
        let v: serde_json::Value = serde_json::from_str(
            &local(
                &["commands", "--limit", "2", "--view", "minimal"],
                Format::Json,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(v["data"].as_array().unwrap().len(), 2);
        assert_eq!(
            v["data"][0],
            serde_json::json!({"name": "commands", "resource": "meta", "summary": "List the available operations"})
        );
        assert_eq!(v["page"]["has_more"], true);
        assert_eq!(v["meta"]["complete"], true);
    }

    #[test]
    fn invalid_field_and_strict_exit_codes() {
        let e = local(&["commands", "--fields", "bogus"], Format::Json).unwrap_err();
        assert_eq!((e.code.as_str(), e.exit_code()), ("unknown_field", 2));
        let e = local(
            &["commands", "--strict", "--max-output-chars", "50"],
            Format::Json,
        )
        .unwrap_err();
        assert_eq!(e.exit_code(), 13);
    }

    #[test]
    fn read_commands_route_with_filters_and_paging() {
        match global(&[
            "--limit",
            "10",
            "--offset",
            "20",
            "issue",
            "list",
            "--project",
            "development",
            "--status",
            "open",
            "--assignee",
            "@me",
            "--updated",
            ">=2026-01-01",
            "--cf",
            "3=x",
            "--cf",
            "4=y",
            "--sort",
            "id:desc",
        ])
        .1
        {
            Request::IssueList { filter, page } => {
                assert_eq!((page.offset, page.limit), (20, 10));
                assert_eq!(filter.project.as_deref(), Some("development"));
                assert_eq!(filter.assignee.as_deref(), Some("@me"));
                assert_eq!(filter.updated.as_deref(), Some(">=2026-01-01"));
                assert_eq!(filter.cf, vec!["3=x", "4=y"]);
                assert_eq!(filter.sort.as_deref(), Some("id:desc"));
            }
            r => panic!("{r:?}"),
        }
        assert!(
            matches!(global(&["issue", "get", "45997", "--section", "notes,relations", "--last", "5"]).1,
            Request::IssueGet { id: 45997, sections, last: Some(5) } if sections == vec!["notes", "relations"])
        );
        assert!(matches!(
            global(&["issue", "allowed-statuses", "7"]).1,
            Request::IssueAllowedStatuses { id: 7 }
        ));
        assert!(
            matches!(global(&["search", "all", "x", "--type", "issues,wiki_pages"]).1, Request::SearchAll(a) if a.types == vec!["issues", "wiki_pages"])
        );
        assert!(
            matches!(global(&["project", "get", "alpha"]).1, Request::ProjectGet { project } if project == "alpha")
        );
        assert!(matches!(global(&["status", "list"]).1, Request::StatusList));
        assert!(matches!(
            global(&["query", "get", "7"]).1,
            Request::QueryGet { .. }
        ));
    }

    #[test]
    fn server_total_reaches_the_page() {
        let (g, r) = global(&["--offset", "50", "--limit", "2", "issue", "list"]);
        let rows = serde_json::json!([{"id": 51}, {"id": 52}]);
        let out = finish_paged(&g, &r, Ok((rows, Some(300))), Format::Json).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v["page"],
            serde_json::json!({"offset": 50, "limit": 2, "returned": 2, "total": 300, "has_more": true})
        );
    }

    #[test]
    fn schema_object_projects_fields() {
        let v: serde_json::Value = serde_json::from_str(
            &local(
                &["schema", "commands", "--fields", "name,permission"],
                Format::Json,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            v["data"],
            serde_json::json!({"name": "commands", "permission": "discovery"})
        );
    }

    fn tmp(name: &str, body: &str) -> String {
        let d = std::env::temp_dir().join(format!("redmine-tui-cli-{}-{name}", std::process::id()));
        std::fs::write(&d, body).unwrap();
        d.to_string_lossy().into_owned()
    }

    #[test]
    fn issue_create_routes_every_field() {
        let f = tmp("desc.md", "line1\nline2\n");
        let r = global(&[
            "issue",
            "create",
            "--project",
            "development",
            "--subject",
            "Example",
            "--description-file",
            &f,
            "--tracker",
            "Bug",
            "--status",
            "New",
            "--priority",
            "High",
            "--assignee",
            "@me",
            "--category",
            "UI",
            "--version",
            "1.0",
            "--parent",
            "12",
            "--start",
            "2026-01-02",
            "--due",
            "2026-02-03",
            "--estimated-hours",
            "1.5",
            "--done-ratio",
            "30",
            "--private",
            "--cf",
            "3=ACME",
            "--cf",
            "4=y",
        ])
        .1;
        let Request::IssueCreate(w) = r else {
            panic!("{r:?}")
        };
        assert_eq!(w.project.as_deref(), Some("development"));
        assert_eq!(w.description.as_deref(), Some("line1\nline2\n"));
        assert_eq!(
            (
                w.tracker.as_deref(),
                w.status.as_deref(),
                w.priority.as_deref(),
                w.assignee.as_deref()
            ),
            (Some("Bug"), Some("New"), Some("High"), Some("@me"))
        );
        assert_eq!(
            (
                w.category.as_deref(),
                w.version.as_deref(),
                w.parent.as_deref()
            ),
            (Some("UI"), Some("1.0"), Some("12"))
        );
        assert_eq!(
            (
                w.start.as_deref(),
                w.due.as_deref(),
                w.estimated_hours.as_deref(),
                w.done_ratio.as_deref()
            ),
            (
                Some("2026-01-02"),
                Some("2026-02-03"),
                Some("1.5"),
                Some("30")
            )
        );
        assert_eq!(
            (w.private, w.cf),
            (Some(true), vec!["3=ACME".to_string(), "4=y".to_string()])
        );
    }

    #[test]
    fn issue_update_carries_only_supplied_fields() {
        match global(&[
            "issue",
            "update",
            "45997",
            "--status",
            "Resolved",
            "--assignee",
            "@me",
        ])
        .1
        {
            Request::IssueUpdate { id: 45997, w } => assert_eq!(
                w,
                ops::IssueWrite {
                    status: Some("Resolved".into()),
                    assignee: Some("@me".into()),
                    ..Default::default()
                }
            ),
            r => panic!("{r:?}"),
        }
        assert!(
            matches!(global(&["issue", "update", "1", "--private", "false"]).1, Request::IssueUpdate { w, .. } if w.private == Some(false))
        );
    }

    #[test]
    fn unreadable_description_file_is_a_usage_error() {
        assert!(matches!(
            route(&a(&[
                "issue",
                "create",
                "--project",
                "p",
                "--subject",
                "s",
                "--description-file",
                "/nonexistent/x.md"
            ])),
            Route::Usage(..)
        ));
    }

    #[test]
    fn read_text_refuses_symlinks_special_files_and_huge_files() {
        let real = tmp("rt-real.md", "x");
        let link = format!("{real}.lnk");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(read_text(&link).unwrap_err().contains("symbolic link"));
        assert!(read_text("/dev/null").unwrap_err().contains("regular file"));
        let big = tmp("rt-big.md", &"a".repeat(MAX_TEXT_FILE + 1));
        assert!(read_text(&big).unwrap_err().contains("too large"));
        assert_eq!(read_text(&real).unwrap(), "x");
    }

    #[test]
    fn note_commands_route_text_file_private_and_last() {
        assert!(
            matches!(global(&["issue", "note", "add", "5", "hello"]).1, Request::IssueNoteAdd { id: 5, text, private: false } if text == "hello")
        );
        let f = tmp("note.md", "from file");
        assert!(
            matches!(global(&["issue", "note", "add", "5", "--file", &f, "--private"]).1, Request::IssueNoteAdd { id: 5, text, private: true } if text == "from file")
        );
        assert!(
            matches!(route(&a(&["issue", "note", "add", "5"])), Route::Usage(..)),
            "no text at all"
        );
        assert!(
            matches!(
                route(&a(&["issue", "note", "add", "5", "x", "--file", &f])),
                Route::Usage(..)
            ),
            "text and file together"
        );
        assert!(matches!(
            global(&["issue", "note", "list", "5", "--last", "3"]).1,
            Request::IssueNoteList {
                id: 5,
                last: Some(3)
            }
        ));
    }

    #[test]
    fn relation_commands_route() {
        assert!(matches!(
            global(&["issue", "relation", "list", "5"]).1,
            Request::IssueRelationList { id: 5 }
        ));
        assert!(
            matches!(global(&["issue", "relation", "add", "5", "--target", "6", "--type", "precedes", "--delay", "2"]).1,
            Request::IssueRelationAdd { id: 5, target: 6, kind, delay: Some(2) } if kind == "precedes")
        );
        assert!(
            matches!(global(&["issue", "relation", "add", "5", "--target", "6"]).1, Request::IssueRelationAdd { kind, delay: None, .. } if kind == "relates")
        );
        assert!(matches!(
            global(&["issue", "relation", "remove", "31"]).1,
            Request::IssueRelationRemove { relation_id: 31 }
        ));
    }

    #[test]
    fn time_commands_route() {
        match global(&[
            "time",
            "list",
            "--project",
            "alpha",
            "--user",
            "@me",
            "--issue",
            "7",
            "--activity",
            "Dev",
            "--from",
            "2026-03-01",
            "--to",
            "2026-03-31",
            "--limit",
            "10",
        ])
        .1
        {
            Request::TimeList { filter, page } => {
                assert_eq!(
                    filter,
                    ops::TimeFilter {
                        project: Some("alpha".into()),
                        user: Some("@me".into()),
                        issue: Some("7".into()),
                        activity: Some("Dev".into()),
                        from: Some("2026-03-01".into()),
                        to: Some("2026-03-31".into()),
                    }
                );
                assert_eq!((page.offset, page.limit), (0, 10));
            }
            r => panic!("{r:?}"),
        }
        assert!(matches!(
            global(&["time", "get", "5"]).1,
            Request::TimeGet { id: 5 }
        ));
        assert!(matches!(
            global(&["time", "activity", "list"]).1,
            Request::TimeActivityList
        ));
        assert!(
            matches!(global(&["time", "summary", "--by", "user", "--max-entries", "100", "--from", "2026-03-01"]).1,
            Request::TimeSummary { by: Some(b), max_entries: 100, filter } if b == "user" && filter.from.as_deref() == Some("2026-03-01"))
        );
        assert!(matches!(
            global(&["time", "summary"]).1,
            Request::TimeSummary {
                by: None,
                max_entries: 5000,
                ..
            }
        ));
        match global(&[
            "time",
            "log",
            "--issue",
            "7",
            "--hours",
            "1.5",
            "--activity",
            "Dev",
            "--date",
            "2026-03-02",
            "--comments",
            "fix",
        ])
        .1
        {
            Request::TimeLog(w) => assert_eq!(
                w,
                ops::TimeWrite {
                    issue: Some("7".into()),
                    hours: Some("1.5".into()),
                    activity: Some("Dev".into()),
                    date: Some("2026-03-02".into()),
                    comments: Some("fix".into()),
                    ..Default::default()
                }
            ),
            r => panic!("{r:?}"),
        }
        assert!(
            matches!(global(&["time", "update", "5", "--hours", "-1", "--comments", ""]).1,
            Request::TimeUpdate { id: 5, w } if w.hours.as_deref() == Some("-1") && w.comments.as_deref() == Some(""))
        );
        assert!(matches!(
            global(&["time", "delete", "5"]).1,
            Request::TimeDelete { id: 5 }
        ));
    }

    #[test]
    fn version_commands_route() {
        assert!(
            matches!(global(&["version", "list", "--project", "alpha", "--offset", "2"]).1,
            Request::VersionList { project, page } if project == "alpha" && page.offset == 2)
        );
        assert!(
            matches!(global(&["version", "get", "1.0", "--project", "alpha"]).1,
            Request::VersionGet { version, project: Some(p) } if version == "1.0" && p == "alpha")
        );
        match global(&[
            "version",
            "create",
            "--project",
            "alpha",
            "--name",
            "2.0",
            "--status",
            "locked",
            "--sharing",
            "system",
            "--due",
            "2026-09-01",
            "--description",
            "d",
        ])
        .1
        {
            Request::VersionCreate { project, w } => {
                assert_eq!(project, "alpha");
                assert_eq!(
                    w,
                    ops::VersionWrite {
                        name: Some("2.0".into()),
                        description: Some("d".into()),
                        status: Some("locked".into()),
                        sharing: Some("system".into()),
                        due: Some("2026-09-01".into()),
                    }
                );
            }
            r => panic!("{r:?}"),
        }
        assert!(
            matches!(global(&["version", "update", "9", "--due", "none"]).1,
            Request::VersionUpdate { version, project: None, w } if version == "9" && w.due.as_deref() == Some("none"))
        );
        assert!(
            matches!(global(&["version", "delete", "1.0", "--project", "alpha"]).1,
            Request::VersionDelete { version, project: Some(_) } if version == "1.0")
        );
    }

    #[test]
    fn category_commands_route() {
        assert!(
            matches!(global(&["category", "list", "--project", "alpha"]).1,
            Request::CategoryList { project, .. } if project == "alpha")
        );
        assert!(
            matches!(global(&["category", "get", "UI", "--project", "alpha"]).1,
            Request::CategoryGet { category, project: Some(_) } if category == "UI")
        );
        assert!(
            matches!(global(&["category", "create", "--project", "alpha", "--name", "UI", "--assignee", "Ann Lee"]).1,
            Request::CategoryCreate { project, w } if project == "alpha" && w.name.as_deref() == Some("UI") && w.assignee.as_deref() == Some("Ann Lee"))
        );
        assert!(
            matches!(global(&["category", "update", "4", "--assignee", "none"]).1,
            Request::CategoryUpdate { category, project: None, w } if category == "4" && w.assignee.as_deref() == Some("none") && w.name.is_none())
        );
        assert!(
            matches!(global(&["category", "delete", "4", "--reassign-to", "5"]).1,
            Request::CategoryDelete { category, reassign_to: Some(r), .. } if category == "4" && r == "5")
        );
        assert!(matches!(route(&a(&["category", "list"])), Route::Usage(..)));
    }

    #[test]
    fn wiki_commands_route() {
        assert!(
            matches!(global(&["wiki", "list", "--project", "alpha", "--limit", "5"]).1,
            Request::WikiList { project, page } if project == "alpha" && page.limit == 5)
        );
        assert!(
            matches!(global(&["wiki", "get", "Home", "--project", "alpha", "--version", "2", "--attachments"]).1,
            Request::WikiGet { title, version: Some(2), attachments: true, .. } if title == "Home")
        );
        match global(&[
            "wiki",
            "update",
            "Home",
            "--project",
            "alpha",
            "--text",
            "h1. x",
            "--comments",
            "why",
            "--version",
            "3",
        ])
        .1
        {
            Request::WikiUpdate { title, w, .. } => {
                assert_eq!(title, "Home");
                assert_eq!(
                    w,
                    ops::WikiWrite {
                        text: Some("h1. x".into()),
                        comments: Some("why".into()),
                        version: Some(3),
                        create: false,
                        overwrite: false,
                    }
                );
            }
            r => panic!("{r:?}"),
        }
        assert!(
            matches!(global(&["wiki", "update", "New", "--project", "a", "--text", "t", "--create"]).1,
            Request::WikiUpdate { w, .. } if w.create && w.version.is_none())
        );
        assert!(
            matches!(global(&["wiki", "delete", "Old", "--project", "a"]).1,
            Request::WikiDelete { title, .. } if title == "Old")
        );
        assert!(matches!(
            route(&a(&[
                "wiki",
                "update",
                "Home",
                "--project",
                "a",
                "--text",
                "t",
                "--file",
                "f"
            ])),
            Route::Usage(..)
        ));
        assert!(matches!(
            route(&a(&["wiki", "get", "Home"])),
            Route::Usage(..)
        ));
    }

    #[test]
    fn attachment_commands_route() {
        assert!(matches!(
            global(&["attachment", "get", "9"]).1,
            Request::AttachmentGet { id: 9 }
        ));
        assert!(
            matches!(global(&["attachment", "download", "9", "--dir", "out", "--name", "a.txt"]).1,
            Request::AttachmentDownload { id: 9, dir: Some(d), name: Some(n) } if d == "out" && n == "a.txt")
        );
        match global(&[
            "attachment",
            "upload",
            "f.txt",
            "--issue",
            "5",
            "--description",
            "log",
            "--content-type",
            "text/plain",
        ])
        .1
        {
            Request::AttachmentUpload(u) => assert_eq!(
                u,
                ops::UploadArgs {
                    file: "f.txt".into(),
                    name: None,
                    content_type: Some("text/plain".into()),
                    description: Some("log".into()),
                    issue: Some(5),
                }
            ),
            r => panic!("{r:?}"),
        }
        assert!(
            matches!(global(&["attachment", "attach", "5", "--token", "41.ab"]).1,
            Request::AttachmentAttach { issue: 5, token, .. } if token == "41.ab")
        );
        assert!(matches!(
            global(&["attachment", "delete", "9"]).1,
            Request::AttachmentDelete { id: 9 }
        ));
    }

    #[test]
    fn membership_and_role_commands_route() {
        assert!(
            matches!(global(&["membership", "list", "--project", "alpha", "--limit", "5"]).1,
            Request::MembershipList { project, page } if project == "alpha" && page.limit == 5)
        );
        assert!(matches!(global(&["membership", "get", "7"]).1,
            Request::MembershipGet { member, project: None } if member == "7"));
        assert!(
            matches!(global(&["membership", "get", "Ann Lee", "--project", "alpha"]).1,
            Request::MembershipGet { member, project: Some(p) } if member == "Ann Lee" && p == "alpha")
        );
        assert!(
            matches!(global(&["membership", "add", "--project", "alpha", "--user", "@me", "--role", "Developer", "--role", "Reporter,Manager"]).1,
            Request::MembershipAdd { project, user, roles } if project == "alpha" && user == "@me" && roles == vec!["Developer", "Reporter", "Manager"])
        );
        match global(&[
            "membership",
            "update",
            "7",
            "--add-role",
            "Manager",
            "--remove-role",
            "Reporter",
        ])
        .1
        {
            Request::MembershipUpdate {
                member,
                project: None,
                change,
            } => {
                assert_eq!(member, "7");
                assert_eq!(
                    change,
                    ops::RoleChange {
                        replace: vec![],
                        add: vec!["Manager".into()],
                        remove: vec!["Reporter".into()],
                    }
                );
            }
            r => panic!("{r:?}"),
        }
        assert!(
            matches!(global(&["membership", "update", "7", "--role", "Manager"]).1,
            Request::MembershipUpdate { change, .. } if change.replace == vec!["Manager"])
        );
        assert!(
            matches!(global(&["membership", "remove", "7", "--project", "alpha"]).1,
            Request::MembershipRemove { member, project: Some(_) } if member == "7")
        );
        assert!(matches!(global(&["role", "list", "--offset", "2"]).1,
            Request::RoleList { page } if page.offset == 2));
        assert!(matches!(global(&["role", "get", "Manager"]).1,
            Request::RoleGet { role } if role == "Manager"));
        for bad in [
            &["membership", "add", "--project", "a", "--role", "X"][..],
            &["membership", "add", "--user", "5", "--role", "X"],
            &["membership", "list"],
            &["role", "get"],
        ] {
            assert!(matches!(route(&a(bad)), Route::Usage(..)), "{bad:?}");
        }
    }
}
