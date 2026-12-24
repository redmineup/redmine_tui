use crate::agent::{self, Live};
use crate::auth::{self, Tokens};
use crate::cfg::{self, Cfg, Conn};
use crate::context::{self, CtxItem, Note};
use crate::rich::{self, Fmt};
use crate::screens::{self, Data, MoveReq, ScopeDecl, ScopeSel, ScreenDecl};
use crate::attachments::{self, safe_name};
use crate::conns::{self, Checker, Row};
use crate::jobs::{Jobs, Slot};
use crate::rm::{s, Client, Err};
use crate::select::{self, Sel};
use crate::store::{Assoc, Store};
use crate::tree::Tree;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::DefaultTerminal;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq)]
pub enum View {
    Issues,
    Detail,
    Agents,
    /// A Screen an extension declared (ADR-0016).
    Screens,
}

#[derive(Clone)]
pub struct Filters {
    pub project: Option<(i64, String)>,
    pub query: Option<(i64, String, Option<i64>)>,
    pub search: Option<String>,
    pub status: String, // open | closed | * | <id>
    pub mine: bool,
    pub sort: Option<(String, bool)>, // (field, descending)
    pub group: Option<String>,
    /// A Scope an extension declared and the user picked (ADR-0016); narrows the list through its Server filter.
    pub scope: Option<ScopeSel>,
}

impl Default for Filters {
    fn default() -> Self {
        Filters { project: None, query: None, search: None, status: "open".into(), mine: true, sort: None, group: None, scope: None }
    }
}

impl Filters {
    /// Whether anything narrows, sorts or groups the list, so that a reset would change it.
    pub fn any(&self) -> bool {
        self.mine || self.status != "open" || self.project.is_some() || self.query.is_some() || self.search.is_some() || self.sort.is_some() || self.group.is_some() || self.scope.is_some()
    }
}

pub const SORT_FIELDS: [(&str, &str); 13] = [
    ("id", "#"),
    ("subject", "Subject"),
    ("status", "Status"),
    ("priority", "Priority"),
    ("tracker", "Tracker"),
    ("project", "Project"),
    ("assigned_to", "Assignee"),
    ("author", "Author"),
    ("updated_on", "Updated"),
    ("created_on", "Created"),
    ("due_date", "Due date"),
    ("start_date", "Start date"),
    ("done_ratio", "% done"),
];
pub const GROUP_FIELDS: [(&str, &str); 8] = [("status", "Status"), ("project", "Project"), ("tracker", "Tracker"), ("priority", "Priority"), ("assigned_to", "Assignee"), ("author", "Author"), ("fixed_version", "Target version"), ("category", "Category")];

pub fn field_label(list: &[(&str, &str)], k: &str) -> String {
    list.iter().find(|x| x.0 == k).map(|x| x.1.to_string()).unwrap_or_else(|| k.to_string())
}

fn group_label(key: &str, i: &Value) -> String {
    let v = s(&i[key]["name"]);
    if v.is_empty() { "(none)".into() } else { v }
}

#[derive(Clone)]
pub enum RowKind {
    Group(String, usize, bool), // label, issues on this page, collapsed
    Issue(usize),
}

pub struct Issues {
    pub items: Vec<Value>,
    pub rows: Vec<RowKind>,
    pub collapsed: HashSet<String>,
    pub total: usize,
    pub offset: usize,
    pub sel: usize,
    pub stale: bool,
    pub top: Cell<usize>,
}

pub struct Field {
    pub label: String,
    pub val: String,
    pub secret: bool,
    /// Non-empty: the value is one of these, chosen with ←→ and never typed.
    pub choices: &'static [&'static str],
}

impl Field {
    pub fn text(label: &str, val: &str) -> Field {
        Field { label: label.into(), val: val.into(), secret: false, choices: &[] }
    }
    fn secret(label: &str) -> Field {
        Field { secret: true, ..Field::text(label, "") }
    }
    fn choice(label: &str, choices: &'static [&'static str]) -> Field {
        Field { choices, ..Field::text(label, choices[0]) }
    }
    /// The next or previous choice, going round.
    fn turn(&mut self, d: isize) {
        let n = self.choices.len() as isize;
        if let Some(i) = self.choices.iter().position(|c| *c == self.val) {
            self.val = self.choices[(i as isize + d).rem_euclid(n) as usize].into();
        }
    }
}

const AUTH_OAUTH: &str = "OAuth 2.0";
const AUTH_KEY: &str = "API key";
const LOOPBACK: &str = "Loopback (automatic callback)";
const OOB: &str = "OOB (paste authorization code)";
const APP_PAGE: &str = "Yes (Authorize on the application page)";
pub enum FormKind {
    /// `advanced` also shows the rarely needed OAuth fields.
    /// `edit` is the name of the saved Connection being changed.
    NewConn { advanced: bool, edit: Option<String> },
    Search,
    Download { name: String, id: u64, size: Option<u64> },
    OobCode,
    Scopes(Conn),
    /// The client secret the Server asked for; then the login runs again.
    Secret(Conn),
}
pub struct Form {
    pub title: String,
    pub help: String,
    pub fields: Vec<Field>,
    pub sel: usize,
    pub kind: FormKind,
}

impl Form {
    /// Fields on screen: a new Connection shows only those of the chosen auth.
    pub fn shown(&self, i: usize) -> bool {
        let FormKind::NewConn { advanced, .. } = self.kind else { return true };
        let key = self.fields[2].val == AUTH_KEY;
        match i {
            0..=2 => true,
            3 => key,
            4..=6 => !key,
            8 => !key && advanced && self.fields[6].val == LOOPBACK, // the port of the callback
            _ => !key && advanced,
        }
    }
    /// The redirect URI the application on the Server needs, for the chosen redirect method.
    pub fn redirect_uri(&self) -> Option<String> {
        if !matches!(self.kind, FormKind::NewConn { .. }) || self.fields[2].val != AUTH_OAUTH {
            return None;
        }
        let port = self.fields[8].val.trim().parse().unwrap_or(cfg::DEFAULT_PORT);
        Some(cfg::redirect_uri(&Conn { oob: self.fields[6].val == OOB, port, ..Default::default() }))
    }
    /// The next (`d` 1) or previous (-1) shown field, wrapping.
    fn step(&self, d: isize) -> usize {
        let n = self.fields.len() as isize;
        (1..=n).map(|k| (self.sel as isize + d * k).rem_euclid(n) as usize).find(|&i| self.shown(i)).unwrap_or(0)
    }
}

/// The authorization address without its query: with automatic scopes the whole of it fills the screen.
fn short_url(u: &str) -> String {
    format!("{}?…", u.split('?').next().unwrap_or(u))
}

#[derive(Clone)]
pub enum PickKind {
    Query,
    StatusFilter,
    Sort,
    Group,
    Status,
    Priority,
    Assignee,
    Agent,
    Relink(i64),
    DeleteConn(String),
    /// How to log in when the Server does not tell the application's scopes.
    ScopeSource(Conn),
    Attachment,
    Scope,
    Screen,
    MoveColumn(i64),
    MoveScope(i64),
    CardAssignee(i64),
}

/// A column as last drawn: where it is and which card is the first one shown, from screen row `y` on.
#[derive(Clone, Copy)]
pub struct Drawn {
    pub col: usize,
    pub x: u16,
    pub width: u16,
    pub y: u16,
    pub first: usize,
}

/// The menu a right click opens on a card.
pub struct CardMenu {
    pub id: i64,
    pub at: (u16, u16),
    pub sel: usize,
    /// (label, the key that does the same on the board)
    pub items: Vec<(&'static str, KeyCode)>,
}

/// A card held with the left button. It is found again by `id`: a reload may move it.
#[derive(Clone, Copy)]
pub struct CardDrag {
    pub id: i64,
    pub from: (u16, u16),
    pub at: (u16, u16),
    /// The pointer's offset inside the card.
    pub grab: (u16, u16),
    pub width: u16,
    pub moved: bool,
}
pub struct Pick {
    pub title: String,
    pub items: Vec<(String, String)>,
    pub sel: usize, // index into visible
    pub kind: PickKind,
    pub filter: String,
    pub filtering: bool,
    pub top: Cell<usize>,
}

impl Pick {
    pub fn new(title: impl Into<String>, items: Vec<(String, String)>, kind: PickKind) -> Pick {
        Pick { title: title.into(), items, sel: 0, kind, filter: String::new(), filtering: false, top: Cell::new(0) }
    }
    pub fn visible(&self) -> Vec<usize> {
        let f = self.filter.to_lowercase();
        (0..self.items.len()).filter(|&i| f.is_empty() || self.items[i].0.to_lowercase().contains(&f)).collect()
    }
}

pub enum EdKind {
    Note,
}
pub struct Editor {
    pub title: String,
    pub buf: String,
    pub kind: EdKind,
    /// Lines scrolled up from the end, where the text is typed; drawing clamps it.
    pub up: Cell<usize>,
}

#[derive(Clone)]
pub enum Target {
    New(String),
    Existing(Live),
}
pub struct Ctx {
    pub items: Vec<CtxItem>,
    pub sel: usize,
    pub redact: bool,
    pub budget: usize,
    pub target: Target,
    pub scroll: Cell<usize>,
    pub att_dir: String,
}

impl Editor {
    /// Down is positive, as for every other scroll.
    fn scroll_by(&self, d: i32) {
        self.up.set(self.up.get().saturating_add_signed(-d as isize));
    }
}
impl Ctx {
    fn scroll_by(&self, d: i32) {
        self.scroll.set(self.scroll.get().saturating_add_signed(d as isize));
    }
}

pub enum Modal {
    None,
    Form(Form),
    Pick(Pick),
    Tree(Tree),
    Editor(Editor),
    Ctx(Ctx),
    Wait(String),
    Scopes(conns::Scopes),
    Help(crate::help::Help),
    CardMenu(CardMenu),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Chip {
    Project,
    Query,
    Search,
    Status,
    Mine,
    Sort,
    Group,
    Scope,
}

/// Click targets registered while drawing (last registered wins).
#[derive(Clone, Debug)]
pub enum Hit {
    None,
    ListArea,
    DetailArea,
    Row(usize),
    Header(String),
    Chip(Chip, bool), // bool: the ✕
    Tab(usize),
    PickArea,
    PickRow(usize),
    TreeArea,
    TreeRow(usize),
    TreeArrow(usize),
    ConnRow(usize),
    AgentRow(usize),
    MenuRow(usize),
    ColHead(usize),
    Fold(usize),
    ColBorder(usize, usize),
    Key(KeyCode),
    Page(i32),
    Divider,
    IssueLink(i64),
    Card(usize, usize),
    Column(usize),
    ScreenTab(usize),
}

#[derive(Clone)]
pub struct Detail {
    pub id: i64,
    pub issue: Value,
    pub notes: Vec<Note>,
    pub tab: usize,
    pub scroll: u16,
    pub updated: String,
    pub link_sel: Option<usize>,
    /// Only what the issue list carries: the full Issue is still on its way, or did not arrive.
    pub partial: bool,
}

/// What a finished background read does to the App.
type Apply = Box<dyn FnOnce(&mut App) + Send>;

/// A download in progress.
pub struct Download {
    pub name: String,
    path: std::path::PathBuf,
    size: Option<u64>,
}

/// A Screen being shown: loaded on a background thread (dropping `rx` abandons the answer), selection on a Board.
pub struct ScreenState {
    pub decl: ScreenDecl,
    pub idx: usize,
    pub project: (i64, String),
    /// None when no registered extension declares a Scope: the Screen then takes the Project alone.
    pub scope: Option<ScopeSel>,
    pub data: Option<Data>,
    pub err: Option<String>,
    pub rx: Option<Receiver<Result<Data, String>>>,
    pub started: Instant,
    pub col: usize,
    pub row: usize,
    pub top: Cell<usize>,
    pub left: Cell<usize>,
    /// Columns the user folded (true) or unfolded (false), by value.
    pub folded: std::collections::HashMap<String, bool>,
    /// The column a double click on its title widened, by value.
    pub wide: Option<String>,
    /// Where the columns were last drawn: (column, x, width).
    pub drawn: std::cell::RefCell<Vec<Drawn>>,
}

impl ScreenState {
    pub fn is_folded(&self, c: &screens::Column) -> bool {
        self.folded.get(&c.value).copied().unwrap_or(c.collapsed)
    }
}

enum OMsg {
    /// The Server does not tell the application's scopes.
    AskScopes,
    Url(String),
    Done(Result<Tokens, String>),
}
struct Oauth {
    code_tx: std::sync::mpsc::Sender<String>,
    rx: Receiver<OMsg>,
    cancel: Arc<AtomicBool>,
    conn: Conn,
    /// The address shown to the user, for Ctrl+Y.
    url: String,
}

pub struct App {
    pub cfg: Cfg,
    pub store: Option<Store>,
    pub client: Option<Arc<Client>>,
    pub user: String,
    pub view: View,
    pub modal: Modal,
    pub conn_sel: usize,
    /// The Connections popup, when open.
    pub conns: Option<conns::List>,
    pub checker: Checker,
    pub filters: Filters,
    pub issues: Issues,
    pub detail: Option<Detail>,
    pub statuses: Vec<(i64, String)>,
    pub priorities: Vec<(i64, String)>,
    /// What registered extensions declared (ADR-0016); empty hides every Screen and Scope feature.
    pub ui_screens: Vec<ScreenDecl>,
    pub ui_scopes: Vec<ScopeDecl>,
    pub scr: Option<ScreenState>,
    pub card_drag: Option<CardDrag>,
    /// The two columns whose border is held.
    col_drag: Option<(usize, usize)>,
    pub msg: (String, bool),
    pub busy: Option<String>,
    jobs: Jobs<Apply>,
    /// The issue whose full copy is being waited for (debouncing or in flight).
    wanted: Option<i64>,
    /// Which list the pane should step into once the next page arrives.
    step_after: Option<i32>,
    /// Y on an issue that is not loaded yet: copy its Context when it arrives.
    copy_after: Option<i64>,
    picking: String,
    connecting: String,
    pub download: Option<Download>,
    pub expanded: Option<bool>,
    /// Running inside a Herdr pane (see herdr_env); gates every agent feature.
    pub herdr: bool,
    pub live: Vec<Live>,
    pub arow_sel: usize,
    pub workspace: String,
    pub draft_note: String,
    /// Issues visited through links, so Back can return.
    pub nav: Vec<i64>,
    /// Selection the linked issue was opened from; while it stays selected the pane keeps showing the linked issue.
    pinned_for: Option<i64>,
    /// Why the selected issue could not be loaded (shown in the pane, e.g. permission denied).
    pub detail_err: Option<(i64, String)>,
    /// `#123` links in the detail pane as last drawn: (issue id, first line).
    pub links: RefCell<Vec<(i64, usize)>>,
    pub detail_h: Cell<usize>,
    pub max_scroll: Cell<usize>,
    pub sel: Option<Sel>,
    sel_click: Option<(Instant, usize, usize, u8)>,
    /// Detail pane as last drawn: wrapped line texts, content rect, effective scroll.
    pub dtext: RefCell<Vec<String>>,
    pub dinner: Cell<Rect>,
    pub dscroll: Cell<usize>,
    pub fmt: Fmt,
    pub split: u16,
    dragging: bool,
    pub split_area: Cell<(u16, u16)>,
    pub page_rows: Cell<usize>,
    loaded_ps: usize,
    pub hits: RefCell<Vec<(Rect, Hit)>>,
    rcache: RefCell<HashMap<u64, Vec<Line<'static>>>>,
    projects: Option<(String, Vec<ProjectRow>)>,
    last_click: Option<(Instant, u16, u16)>,
    pending: Option<(Instant, i64)>,
    dcache: HashMap<i64, Detail>,
    dirty: bool,
    creds: HashMap<String, bool>,
    /// The scopes granted to each logged-in OAuth Connection, cached with `creds`.
    pub scopes: HashMap<String, Vec<String>>,
    term: Option<DefaultTerminal>,
    oauth: Option<Oauth>,
    quit: bool,
}

type ProjectRow = (i64, String, String, Option<i64>);

fn search_number(t: &str) -> Option<i64> {
    t.trim().trim_start_matches('#').parse().ok()
}

/// Query for `/issues.json`; `f[]` filters replace the short params, so a text search or a Scope restates status and "mine" in that form.
fn issue_params(f: &Filters, sort: String) -> Vec<(String, String)> {
    let mut q: Vec<(String, String)> = vec![];
    let mut add = |k: &str, v: String| q.push((k.to_string(), v));
    if let Some(n) = f.search.as_deref().and_then(search_number) {
        add("issue_id", n.to_string());
        add("status_id", "*".into());
    } else if let (Some((id, _, qp)), None) = (&f.query, &f.search) {
        add("query_id", id.to_string());
        if let Some(p) = qp.or(f.project.as_ref().map(|p| p.0)) {
            add("project_id", p.to_string());
        }
    } else {
        if f.search.is_some() || f.scope.is_some() {
            let (op, v) = match f.status.as_str() {
                "open" => ("o", None),
                "closed" => ("c", None),
                "*" => ("*", None),
                id => ("=", Some(id.to_string())),
            };
            add("f[]", "status_id".into());
            add("op[status_id]", op.into());
            if let Some(v) = v {
                add("v[status_id][]", v);
            }
            if f.mine {
                add("f[]", "assigned_to_id".into());
                add("op[assigned_to_id]", "=".into());
                add("v[assigned_to_id][]", "me".into());
            }
            if let Some(t) = &f.search {
                add("f[]", "subject".into());
                add("op[subject]", "~".into());
                add("v[subject][]", t.clone());
            }
            if let Some(sc) = &f.scope {
                add("f[]", sc.decl.filter.clone());
                add(&format!("op[{}]", sc.decl.filter), "=".into());
                add(&format!("v[{}][]", sc.decl.filter), sc.value.clone());
            }
        } else {
            add("status_id", f.status.clone());
            if f.mine {
                add("assigned_to_id", "me".into());
            }
        }
        if let Some(p) = &f.project {
            add("project_id", p.0.to_string());
        }
    }
    add("sort", sort);
    q
}

fn enums(c: &Client, path: &str, key: &str) -> Vec<(i64, String)> {
    c.get(path, &[]).ok().map(|v| v[key].as_array().cloned().unwrap_or_default().iter().map(|x| (x["id"].as_i64().unwrap_or(0), s(&x["name"]))).collect()).unwrap_or_default()
}

/// Every row of a paged list, up to a generous ceiling.
fn all_pages(c: &Client, path: &str, key: &str) -> Result<Vec<Value>, String> {
    let mut all = vec![];
    while all.len() < 20000 {
        let (rows, total) = c.list(path, key, &[], all.len(), 100).map_err(|e| e.to_string())?;
        let done = rows.is_empty();
        all.extend(rows);
        if done || all.len() >= total {
            break;
        }
    }
    Ok(all)
}

fn get_detail(c: &Client, id: i64) -> Result<Value, String> {
    let v = c.get(&format!("/issues/{id}.json"), &[("include", "journals,relations,children,attachments,allowed_statuses".into())]).map_err(|e| e.to_string())?;
    Ok(v["issue"].clone())
}

fn make_detail(id: i64, issue: Value) -> Detail {
    let notes = context::notes(&issue);
    let updated = s(&issue["updated_on"]);
    Detail { id, issue, notes, tab: 0, scroll: 0, updated, link_sel: None, partial: false }
}

/// Scheme, host and port: where a Credential goes.
fn same_origin(a: &str, b: &str) -> bool {
    let origin = |u: &str| url::Url::parse(u).ok().map(|u| u.origin());
    origin(a).is_some() && origin(a) == origin(b)
}

fn contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

/// Section index for the 1/2/3 keys; the Agents section (3) exists only inside Herdr.
pub fn section_key(c: char, herdr: bool) -> Option<usize> {
    match c {
        '1' | '2' => Some(c as usize - '1' as usize),
        '3' if herdr => Some(2),
        _ => None,
    }
}

impl App {
    pub fn new(term: DefaultTerminal, herdr: bool) -> App {
        let cfg = Cfg::load();
        let (store, err) = match Store::open() {
            Ok(s) => (Some(s), String::new()),
            Err(e) => (None, format!("local state unavailable: {e}")),
        };
        let ws = agent::workspace();
        let fmt = Fmt::parse(&cfg.text_format);
        let split = cfg.split.clamp(20, 80);
        App {
            cfg,
            store,
            client: None,
            user: String::new(),
            view: View::Issues,
            modal: Modal::None,
            conn_sel: 0,
            conns: None,
            checker: Checker::default(),
            filters: Filters::default(),
            issues: Issues { items: vec![], rows: vec![], collapsed: HashSet::new(), total: 0, offset: 0, sel: 0, stale: false, top: Cell::new(0) },
            detail: None,
            statuses: vec![],
            priorities: vec![],
            ui_screens: screens::declared().0,
            ui_scopes: screens::declared().1,
            scr: None,
            card_drag: None,
            col_drag: None,
            msg: (err.clone(), !err.is_empty()),
            busy: None,
            jobs: Jobs::default(),
            wanted: None,
            step_after: None,
            copy_after: None,
            picking: String::new(),
            connecting: String::new(),
            download: None,
            expanded: None,
            herdr,
            live: vec![],
            arow_sel: 0,
            workspace: if ws.is_empty() { "local".into() } else { ws },
            draft_note: String::new(),
            nav: vec![],
            pinned_for: None,
            detail_err: None,
            links: RefCell::new(vec![]),
            detail_h: Cell::new(0),
            max_scroll: Cell::new(0),
            sel: None,
            sel_click: None,
            dtext: RefCell::new(vec![]),
            dinner: Cell::new(Rect::default()),
            dscroll: Cell::new(0),
            fmt,
            split,
            dragging: false,
            split_area: Cell::new((0, 0)),
            page_rows: Cell::new(0),
            loaded_ps: 0,
            hits: RefCell::new(vec![]),
            rcache: RefCell::new(HashMap::new()),
            projects: None,
            last_click: None,
            pending: None,
            dcache: HashMap::new(),
            dirty: true,
            creds: HashMap::new(),
            scopes: HashMap::new(),
            term: Some(term),
            oauth: None,
            quit: false,
        }
    }

    pub fn ok(&mut self, m: impl Into<String>) {
        self.msg = (m.into(), false);
    }
    pub fn fail(&mut self, m: impl Into<String>) {
        self.msg = (m.into(), true);
    }
    pub fn redraw(&mut self) {
        if let Some(mut t) = self.term.take() {
            let _ = t.draw(|f| crate::ui::draw(f, self));
            self.term = Some(t);
        }
        self.dirty = false;
    }
    fn busy(&mut self, m: &str) {
        self.busy = Some(m.to_string());
        self.redraw();
    }
    /// Rows that fit the list pane (unless `fixed_page_size` is set in the config).
    /// Whether there is a page before (-1) or after (1) this one.
    pub fn has_page(&self, d: i32) -> bool {
        if d < 0 { self.issues.offset > 0 } else { self.issues.offset + self.page_size() < self.issues.total }
    }

    pub fn page_size(&self) -> usize {
        if let Some(n) = self.cfg.fixed_page_size {
            return n.clamp(5, 500);
        }
        match self.page_rows.get() {
            0 => 25,
            n => n.clamp(5, 500),
        }
    }

    /// Rendered (or raw) text, cached by content + format + mode so the draw loop stays cheap.
    pub fn rendered(&self, text: &str, width: usize) -> Vec<Line<'static>> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (text, self.fmt.name(), width).hash(&mut h);
        let k = h.finish();
        if let Some(l) = self.rcache.borrow().get(&k) {
            return l.clone();
        }
        let l = rich::render(text, self.fmt, true, width);
        let mut c = self.rcache.borrow_mut();
        if c.len() > 300 {
            c.clear();
        }
        c.insert(k, l.clone());
        l
    }

    pub fn run(&mut self) {
        let _ = ratatui::crossterm::execute!(std::io::stdout(), event::EnableBracketedPaste, event::EnableMouseCapture);
        self.redraw();
        self.refresh_creds();
        if !self.cfg.active.is_empty() && self.cfg.conn(&self.cfg.active).is_some() {
            let n = self.cfg.active.clone();
            self.activate(&n);
        } else {
            self.open_conns();
        }
        self.dirty = true;
        while !self.quit {
            if self.dirty {
                self.redraw();
            }
            let ps = self.page_size();
            if self.client.is_some() && self.loaded_ps != 0 && ps != self.loaded_ps && matches!(self.view, View::Issues | View::Detail) && matches!(self.modal, Modal::None) {
                self.issues.offset = self.issues.offset / ps * ps; // window resized: refit the page
                self.load_issues();
                self.dirty = true;
            }
            if self.oauth.is_some() {
                self.poll_oauth();
                self.dirty = true;
            }
            if self.checker.poll() {
                self.dirty = true;
            }
            if self.poll_jobs() {
                self.dirty = true;
            }
            if self.poll_screen() {
                self.dirty = true;
            }
            if let Some((t, id)) = self.pending
                && t.elapsed() >= Duration::from_millis(250) {
                    self.pending = None;
                    if self.cur_id() == Some(id) && matches!(self.modal, Modal::None) {
                        self.load_detail(id, true, false);
                    } else if self.wanted == Some(id) {
                        self.wanted = None;
                    }
                    self.dirty = true;
                }
            if event::poll(Duration::from_millis(100)).unwrap_or(false) {
                match event::read() {
                    Ok(Event::Key(k)) if k.kind != KeyEventKind::Release => self.key(k),
                    Ok(Event::Mouse(m)) => self.mouse(m),
                    Ok(Event::Paste(t)) => self.paste(&t),
                    _ => {}
                }
                self.dirty = true; // after the handler: busy() redraws inside it and clears the flag
            }
        }
        if let Some(d) = self.download.take() {
            let _ = std::fs::remove_file(d.path); // quitting stops the transfer: no half file stays behind
        }
        let _ = ratatui::crossterm::execute!(std::io::stdout(), event::DisableBracketedPaste, event::DisableMouseCapture);
    }

    // ---------- background reads ----------

    /// Applies what arrived; true when the screen needs drawing.
    fn poll_jobs(&mut self) -> bool {
        let done = self.jobs.poll();
        let any = !done.is_empty();
        for apply in done {
            apply(self);
            self.follow();
        }
        any || self.download.is_some()
    }

    /// Runs `work` with the active Connection's client off the UI thread, then `done` back on it.
    fn read<T: Send + 'static>(&mut self, slot: Slot, work: impl FnOnce(&Client) -> T + Send + 'static, done: impl FnOnce(&mut App, T) + Send + 'static) {
        let Some(c) = self.client.clone() else { return };
        self.jobs.spawn(slot, move || {
            let r = work(&c);
            Box::new(move |app: &mut App| done(app, r)) as Apply
        });
    }

    /// Loads the choices of a picker; `open` shows it unless another dialog came up meanwhile.
    fn pick_later<T: Send + 'static>(&mut self, what: &str, work: impl FnOnce(&Client) -> T + Send + 'static, open: impl FnOnce(&mut App, T) + Send + 'static) {
        self.picking = what.to_string();
        self.read(Slot::Picker, work, |app, r| {
            if matches!(app.modal, Modal::None) {
                open(app, r);
            }
        });
    }

    /// What the header says about reads in progress.
    pub fn loading(&self) -> Option<String> {
        if let Some(d) = &self.download {
            let got = std::fs::metadata(&d.path).map(|m| m.len()).unwrap_or(0);
            let done = d.size.filter(|n| *n > 0).map_or_else(|| format!("{got} bytes"), |n| format!("{}%", got * 100 / n));
            return Some(format!("Downloading {} {done}", d.name));
        }
        if self.jobs.active(Slot::Connect) {
            return Some(format!("Connecting to {}…", self.connecting));
        }
        if self.jobs.active(Slot::Picker) {
            return Some(format!("{} (Esc cancels)", self.picking));
        }
        self.jobs.active(Slot::List).then(|| "Loading issues…".to_string())
    }

    // ---------- connections / auth ----------

    pub fn conn_ok(&self, c: &Conn) -> bool {
        self.creds.get(&c.name).copied().unwrap_or(false)
    }

    /// Credential presence is cached: the OS store is never queried from the draw path.
    fn refresh_creds(&mut self) {
        self.creds.clear();
        self.scopes.clear();
        for c in &self.cfg.connections {
            let v = cfg::secret_get(&c.name, if c.auth == "apikey" { "api_key" } else { "tokens" });
            if let Some(sc) = v.as_deref().filter(|_| c.auth == "oauth").and_then(auth::parse_tokens).and_then(|t| t.scopes()) {
                self.scopes.insert(c.name.clone(), sc);
            }
            self.creds.insert(c.name.clone(), v.is_some());
        }
    }

    fn activate(&mut self, name: &str) {
        self.activate_then(name, None);
    }

    /// Connects in the background. Until it works, and if it does not, the current Connection stays as it is.
    fn activate_then(&mut self, name: &str, warn: Option<String>) {
        let Some(conn) = self.cfg.conn(name).cloned() else { return };
        self.connecting = conn.name.clone();
        let name = name.to_string();
        self.jobs.spawn(Slot::Connect, move || {
            let r = Client::new(&conn).and_then(|c| {
                let u = c.get("/users/current.json", &[]).map_err(|e| e.to_string())?;
                let statuses = enums(&c, "/issue_statuses.json", "issue_statuses");
                let priorities = enums(&c, "/enumerations/issue_priorities.json", "issue_priorities");
                Ok((c, u, statuses, priorities))
            });
            Box::new(move |app: &mut App| match r {
                Ok((c, u, statuses, priorities)) => {
                    app.disconnect();
                    app.user = format!("{} {}", s(&u["user"]["firstname"]), s(&u["user"]["lastname"])).trim().to_string();
                    app.client = Some(Arc::new(c));
                    app.cfg.active = name.clone();
                    app.save_cfg();
                    app.statuses = statuses;
                    app.priorities = priorities;
                    app.filters = Filters::default();
                    app.issues.offset = 0;
                    app.view = View::Issues;
                    app.conns = None;
                    app.ok(format!("Connected to {} as {}", name, app.user));
                    if let Some(w) = warn {
                        app.fail(w);
                    }
                    app.load_issues();
                }
                Err(e) => {
                    if app.client.is_none() && app.conns.is_none() {
                        app.open_conns();
                    }
                    app.fail(format!("{name}: {e}"));
                }
            }) as Apply
        });
    }

    /// Forgets the current Server: its client and everything read through it.
    fn disconnect(&mut self) {
        for slot in [Slot::List, Slot::Detail, Slot::Picker] {
            self.jobs.cancel(slot);
        }
        self.client = None;
        self.detail = None;
        self.detail_err = None;
        self.projects = None;
        self.scr = None;
        (self.card_drag, self.col_drag) = (None, None);
        // Their ids belong to the Server being left.
        if matches!(&self.modal, Modal::CardMenu(_))
            || matches!(&self.modal, Modal::Pick(p) if matches!(p.kind, PickKind::CardAssignee(_) | PickKind::MoveColumn(_) | PickKind::MoveScope(_)))
        {
            self.modal = Modal::None;
        }
        self.dcache.clear();
        self.nav.clear();
        self.pending = None;
        self.wanted = None;
        self.step_after = None;
        self.copy_after = None;
        self.pinned_for = None;
        self.issues.items.clear();
        self.issues.rows.clear();
        self.issues.total = 0;
        self.issues.sel = 0;
        self.issues.stale = false;
    }

    fn start_login(&mut self, name: &str) {
        if let Some(c) = self.cfg.conn(name).cloned() {
            self.login_as(c);
        }
    }

    /// `l`: a fixed scope list may be out of date, so ask before using it again.
    fn relogin(&mut self, c: Conn) {
        if c.passive || auth::fixed_scopes(&c).is_none() {
            return self.login_as(c);
        }
        let items = vec![(format!("Use the saved scopes: {}", c.scopes), "saved".into()), ("Forget them and find the scopes out again".into(), "auto".into())];
        self.modal = Modal::Pick(Pick::new("Log in", items, PickKind::ScopeSource(c)));
    }

    /// `conn` is the saved Connection, or a copy with the answer to `OMsg::AskScopes`; a pasted list is saved once the login worked.
    fn login_as(&mut self, conn: Conn) {
        let secret = cfg::credential(&conn.name, "client_secret").map(|(s, _)| s);
        let login = conn.clone();
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        let (code_tx, code_rx) = channel::<String>();
        std::thread::spawn(move || {
            let read_code = |cancel: &AtomicBool| {
                let end = std::time::Instant::now() + std::time::Duration::from_secs(180);
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        return Err("cancelled".to_string());
                    }
                    if std::time::Instant::now() > end {
                        return Err("timed out waiting for the authorization code".to_string());
                    }
                    if let Ok(c) = code_rx.recv_timeout(std::time::Duration::from_millis(100)) {
                        return Ok(c);
                    }
                }
            };
            let grant = match auth::grant(&login) {
                Ok(Some(g)) => g,
                Ok(None) => {
                    let m = match auth::server_supports_oauth(&login) {
                        Ok(true) => OMsg::AskScopes,
                        Ok(false) => OMsg::Done(Err("the Server has no OAuth endpoints (Redmine older than 6.1): use an API key".into())),
                        Err(e) => OMsg::Done(Err(e)),
                    };
                    return drop(tx.send(m));
                }
                Err(e) => return drop(tx.send(OMsg::Done(Err(e)))),
            };
            let r = auth::login(&login, &grant, secret.as_deref(), c2, |u, _| {
                let _ = tx.send(OMsg::Url(u));
            }, true, &read_code);
            let _ = tx.send(OMsg::Done(r));
        });
        self.oauth = Some(Oauth { code_tx, rx, cancel, conn, url: String::new() });
        self.modal = Modal::Wait("Opening browser for authorization…".into());
    }

    fn poll_oauth(&mut self) {
        let (mut done, mut ask) = (None, None);
        if let Some(o) = &mut self.oauth {
            while let Ok(m) = o.rx.try_recv() {
                if let OMsg::Url(u) = &m {
                    o.url = u.clone();
                }
                match m {
                    OMsg::Url(u) if o.conn.oob => {
                        self.modal = Modal::Form(Form {
                            title: "Authorization code".into(),
                            help: if o.conn.passive {
                                format!("Open the application page and press Authorize:\n{u}\n\nThen paste the Authorization code it shows. Enter = submit, Esc = cancel.")
                            } else {
                                format!("The browser was opened (if not, Ctrl+Y copies the address):\n{}\n\nApprove the application, then paste the code shown by Redmine. Enter = submit, Esc = cancel.", short_url(&u))
                            },
                            fields: vec![Field::text("Code", "")],
                            sel: 0,
                            kind: FormKind::OobCode,
                        });
                    }
                    OMsg::Url(u) if o.conn.passive => {
                        self.modal = Modal::Wait(format!("Waiting for Authorize. Open the application page and press Authorize:\n\n{u}\n\nEsc cancels."))
                    }
                    OMsg::Url(u) => self.modal = Modal::Wait(format!("Authorize in the browser (opened automatically). If it did not open, Ctrl+Y copies the address:\n\n{}\n\n{}Esc cancels.", short_url(&u), if auth::fixed_scopes(&o.conn).is_some() { "If Redmine calls the scope invalid, the application lacks one of the listed scopes.\n" } else { "" })),
                    OMsg::AskScopes => ask = Some(o.conn.clone()),
                    OMsg::Done(r) => done = Some((o.conn.clone(), r)),
                }
            }
        }
        if let Some(c) = ask {
            self.oauth = None;
            let items = vec![
                ("Administrator: press Authorize on its page (grants all its scopes)".into(), "page".into()),
                ("I have the list of scopes from the administrator: paste it".into(), "list".into()),
            ];
            self.modal = Modal::Pick(Pick::new("This Redmine does not tell the application's scopes", items, PickKind::ScopeSource(c)));
        }
        if let Some((conn, r)) = done {
            self.oauth = None;
            self.modal = Modal::None;
            let name = conn.name.clone();
            match r {
                Ok(t) => match auth::save_tokens(&name, &t) {
                    Ok(_) => {
                        let saved = self.cfg.sync().and_then(|_| {
                            if let Some(c) = self.cfg.connections.iter_mut().find(|c| c.name == name) {
                                c.scopes = conn.scopes;
                            }
                            self.cfg.save()
                        });
                        self.refresh_creds();
                        self.recheck(&name);
                        self.activate_then(&name, t.admin_warning().map(String::from));
                        if let Err(e) = saved {
                            self.fail(e);
                        }
                    }
                    Err(e) => self.fail(format!("cannot store token in OS credential store: {e}")),
                },
                Err(e) => {
                    if e == auth::BAD_CLIENT {
                        self.modal = Modal::Form(Form {
                            title: "Client secret".into(),
                            help: "The Server wants a client secret for this application, and it is missing or wrong. Paste it (Redmine shows it only once, when the application is created), or have the application made non-confidential on the Server (oauth_applications.confidential = false) and log in again. Enter = save and log in again, Esc = cancel.".into(),
                            fields: vec![Field::secret("Client secret")],
                            sel: 0,
                            kind: FormKind::Secret(conn),
                        });
                    }
                    self.fail(format!("login failed: {e}"))
                }
            }
        }
    }

    // ---------- issue list ----------

    fn sort_param(&self) -> String {
        let mut p = vec![];
        if let Some(g) = &self.filters.group {
            p.push(g.clone());
        }
        match &self.filters.sort {
            Some((f, desc)) => p.push(format!("{f}{}", if *desc { ":desc" } else { "" })),
            None => p.push("updated_on:desc".into()),
        }
        p.join(",")
    }

    /// A linked issue is open and the list selection that it was opened from has not moved.
    pub fn pinned(&self) -> bool {
        self.pinned_for.is_some() && self.pinned_for == self.cur_id()
    }

    pub fn cur_id(&self) -> Option<i64> {
        match self.issues.rows.get(self.issues.sel)? {
            RowKind::Issue(i) => self.issues.items.get(*i)?["id"].as_i64(),
            _ => None,
        }
    }
    pub fn cur_issue(&self) -> Option<&Value> {
        match self.issues.rows.get(self.issues.sel)? {
            RowKind::Issue(i) => self.issues.items.get(*i),
            _ => None,
        }
    }

    fn rebuild_rows(&mut self) {
        let is = &mut self.issues;
        let g = self.filters.group.clone();
        let mut rows = vec![];
        match g {
            None => rows.extend((0..is.items.len()).map(RowKind::Issue)),
            Some(key) => {
                let mut groups: Vec<(String, Vec<usize>)> = vec![];
                for (i, it) in is.items.iter().enumerate() {
                    let l = group_label(&key, it);
                    match groups.last_mut() {
                        Some((gl, v)) if *gl == l => v.push(i),
                        _ => groups.push((l, vec![i])),
                    }
                }
                for (l, v) in groups {
                    let col = is.collapsed.contains(&l);
                    rows.push(RowKind::Group(l, v.len(), col));
                    if !col {
                        rows.extend(v.into_iter().map(RowKind::Issue));
                    }
                }
            }
        }
        is.rows = rows;
        is.sel = is.sel.min(is.rows.len().saturating_sub(1));
    }

    pub fn load_issues(&mut self) {
        if self.client.is_none() {
            return;
        }
        let (off, lim) = (self.issues.offset, self.page_size());
        self.loaded_ps = lim;
        self.step_after = None;
        let q = issue_params(&self.filters, self.sort_param());
        self.read(
            Slot::List,
            move |c| {
                let q: Vec<(&str, String)> = q.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                c.list("/issues.json", "issues", &q, off, lim)
            },
            |app, r| app.show_issues(r),
        );
    }

    fn show_issues(&mut self, r: Result<(Vec<Value>, usize), Err>) {
        let step = self.step_after.take();
        match r {
            Ok((items, total)) => {
                let keep = self.cur_id();
                self.issues.items = items;
                self.issues.total = total;
                self.issues.stale = false;
                self.issues.sel = 0;
                self.rebuild_rows();
                if let Some(id) = keep
                    && let Some(p) = self.issues.rows.iter().position(|r| matches!(r, RowKind::Issue(i) if self.issues.items[*i]["id"].as_i64() == Some(id))) {
                        self.issues.sel = p;
                    }
                self.detail_err = None;
                if self.msg.0.starts_with("Refresh failed") {
                    self.msg = (String::new(), false);
                }
                if let Some(dir) = step {
                    let is_issue = |r: &RowKind| matches!(r, RowKind::Issue(_));
                    let p = if dir > 0 { self.issues.rows.iter().position(is_issue) } else { self.issues.rows.iter().rposition(is_issue) };
                    self.issues.sel = p.unwrap_or(0);
                    self.show_selected();
                }
            }
            Err(e) => {
                self.issues.stale = true;
                self.fail(format!("Refresh failed, showing previous data (r retries): {e}"));
            }
        }
    }

    /// Filters changed: back to page one and reload.
    fn refilter(&mut self) {
        self.issues.offset = 0;
        self.issues.sel = 0;
        self.view = View::Issues;
        self.load_issues();
    }

    fn goto_page(&mut self, delta: i32) {
        let ps = self.page_size() as i64;
        let new = (self.issues.offset as i64 + delta as i64 * ps).clamp(0, (self.issues.total as i64 - 1).max(0) / ps * ps);
        if new as usize != self.issues.offset {
            self.issues.offset = new as usize;
            self.issues.sel = 0;
            self.load_issues();
        }
    }

    fn toggle_sort(&mut self, field: &str) {
        let first_desc = matches!(field, "updated_on" | "created_on" | "id" | "done_ratio");
        let cur = self.filters.sort.clone();
        self.filters.sort = match cur {
            Some((f, d)) if f == field => Some((f, !d)),
            _ => Some((field.to_string(), first_desc)),
        };
        self.refilter();
    }

    fn toggle_group_row(&mut self) {
        if let Some(RowKind::Group(l, _, col)) = self.issues.rows.get(self.issues.sel).cloned() {
            if col { self.issues.collapsed.remove(&l) } else { self.issues.collapsed.insert(l) };
            self.rebuild_rows();
        }
    }

    fn save_cfg(&mut self) {
        if let Err(e) = self.cfg.sync().and_then(|_| self.cfg.save()) {
            self.fail(e);
        }
    }

    fn resize_split(&mut self, d: i32) {
        self.split = (self.split as i32 + d).clamp(20, 80) as u16;
        self.cfg.split = self.split;
        self.save_cfg();
    }

    /// Previous/next issue from the detail pane; crosses page edges.
    fn step_issue(&mut self, dir: i32) {
        let n = self.issues.rows.len() as i32;
        let mut i = self.issues.sel as i32 + dir;
        while i >= 0 && i < n && !matches!(self.issues.rows[i as usize], RowKind::Issue(_)) {
            i += dir;
        }
        if i >= 0 && i < n {
            self.issues.sel = i as usize;
            self.show_selected();
        } else if !self.jobs.active(Slot::List) {
            let before = self.issues.offset;
            self.goto_page(dir);
            if self.issues.offset == before {
                return self.ok(if dir > 0 { "Last issue" } else { "First issue" });
            }
            self.step_after = Some(dir);
        }
    }

    /// The pane moved to another row of the list: cache first, else the list's summary and a load.
    fn show_selected(&mut self) {
        self.pending = None;
        let Some(id) = self.cur_id() else { return };
        match self.cached(id) {
            Some(d) => self.show_cached(d),
            None => self.load_detail(id, true, false),
        }
    }

    /// The cached Issue, unless the list shows it has changed since.
    fn cached(&self, id: i64) -> Option<Detail> {
        let upd = self.cur_issue().map(|i| s(&i["updated_on"])).unwrap_or_default();
        self.dcache.get(&id).filter(|d| d.updated == upd).cloned()
    }

    fn show_cached(&mut self, d: Detail) {
        let tab = self.detail.as_ref().map(|x| x.tab).unwrap_or(0);
        self.detail = Some(Detail { tab, scroll: 0, link_sel: None, ..d });
        self.wanted = None;
        self.pending = None;
        self.jobs.cancel(Slot::Detail);
    }

    /// Puts `id` in the pane at once, from the cache or from its list row; false when neither knows it.
    fn show_known(&mut self, id: i64, keep_tab: bool) -> bool {
        if self.detail.as_ref().is_some_and(|d| d.id == id) {
            return true;
        }
        let row = self.issues.items.iter().find(|i| i["id"].as_i64() == Some(id)).cloned();
        let Some(d) = self.dcache.get(&id).cloned().or_else(|| row.map(|issue| Detail { id, issue, notes: vec![], tab: 0, scroll: 0, updated: String::new(), link_sel: None, partial: true })) else {
            return false;
        };
        let tab = self.detail.as_ref().filter(|_| keep_tab).map(|x| x.tab).unwrap_or(0);
        self.detail = Some(Detail { tab, scroll: 0, link_sel: None, ..d });
        true
    }

    fn clear_chip(&mut self, c: &Chip) {
        match c {
            Chip::Project => {
                self.filters.project = None;
                self.filters.scope = None;
            }
            Chip::Query => self.filters.query = None,
            Chip::Search => self.filters.search = None,
            Chip::Status => self.filters.status = "open".into(),
            Chip::Mine => self.filters.mine = false,
            Chip::Sort => self.filters.sort = None,
            Chip::Group => self.filters.group = None,
            Chip::Scope => self.filters.scope = None,
        }
        self.refilter();
    }

    fn open_chip(&mut self, c: &Chip) {
        match c {
            Chip::Project => self.pick_project(),
            Chip::Query => self.pick_queries(),
            Chip::Search => self.search_form(),
            Chip::Status => self.pick_status_filter(),
            Chip::Mine => {
                self.filters.mine = !self.filters.mine;
                self.refilter();
            }
            Chip::Sort => self.pick_sort(),
            Chip::Group => self.pick_group(),
            Chip::Scope => self.pick_scope(),
        }
    }

    fn search_form(&mut self) {
        let v = self.filters.search.clone().unwrap_or_default();
        self.modal = Modal::Form(Form { title: "Search".into(), help: "Issue number, or text in the subject. Empty clears the search.".into(), fields: vec![Field::text("Search", &v)], sel: 0, kind: FormKind::Search });
    }

    fn pick_status_filter(&mut self) {
        let mut items = vec![("open".to_string(), "open".to_string()), ("closed".into(), "closed".into()), ("all".into(), "*".into())];
        items.extend(self.statuses.iter().map(|(i, n)| (n.clone(), i.to_string())));
        self.modal = Modal::Pick(Pick::new("Status filter (ignored with a saved query)", items, PickKind::StatusFilter));
    }

    fn pick_sort(&mut self) {
        let mut items = vec![("Default (Updated ↓)".to_string(), String::new())];
        for (k, l) in SORT_FIELDS {
            items.push((format!("{l} ↑"), format!("{k}:asc")));
            items.push((format!("{l} ↓"), format!("{k}:desc")));
        }
        self.modal = Modal::Pick(Pick::new("Sort by", items, PickKind::Sort));
    }

    fn pick_group(&mut self) {
        let mut items = vec![("(no grouping)".to_string(), String::new())];
        items.extend(GROUP_FIELDS.iter().map(|(k, l)| (l.to_string(), k.to_string())));
        self.modal = Modal::Pick(Pick::new("Group by", items, PickKind::Group));
    }

    fn pick_queries(&mut self) {
        self.pick_later("Loading queries…", |c| all_pages(c, "/queries.json", "queries"), |app, r| match r {
            Err(e) => app.fail(format!("Cannot load queries: {e}")),
            Ok(all) if all.is_empty() => app.fail("No saved queries visible to you"),
            Ok(all) => {
                let items = all.iter().map(|x| (format!("{}{}", s(&x["name"]), if x["is_public"].as_bool() == Some(false) { "  (private)" } else { "" }), format!("{}|{}", x["id"], x["project_id"].as_i64().map(|p| p.to_string()).unwrap_or_default()))).collect();
                app.modal = Modal::Pick(Pick::new("Saved queries", items, PickKind::Query));
            }
        });
    }

    fn pick_project(&mut self) {
        if self.projects.as_ref().is_some_and(|p| p.0 == self.cfg.active) {
            return self.show_tree();
        }
        let conn = self.cfg.active.clone();
        self.pick_later("Loading projects…", |c| all_pages(c, "/projects.json", "projects"), |app, r| match r {
            Err(e) => app.fail(format!("Cannot load projects: {e}")),
            Ok(all) => {
                app.projects = Some((conn, all.iter().map(|x| (x["id"].as_i64().unwrap_or(0), s(&x["name"]), s(&x["identifier"]), x["parent"]["id"].as_i64())).collect()));
                app.show_tree();
            }
        });
    }

    fn show_tree(&mut self) {
        let raw = self.projects.as_ref().map(|p| p.1.clone()).unwrap_or_default();
        let mut t = Tree::new(raw);
        if let Some((id, _)) = &self.filters.project {
            let mut cur = t.nodes.iter().find(|n| n.id == *id).and_then(|n| n.parent);
            while let Some(p) = cur {
                t.expanded.insert(p);
                cur = t.nodes.iter().find(|n| n.id == p).and_then(|n| n.parent);
            }
            if let Some(pos) = t.visible().iter().position(|&i| t.nodes[i].id == *id) {
                t.sel = pos;
            }
        }
        self.modal = Modal::Tree(t);
    }

    // ---------- issue detail ----------

    pub fn open_issue(&mut self, id: i64, keep_tab: bool) {
        self.load_detail(id, keep_tab, true);
    }

    /// Loads the full issue in the background. `focus` moves keyboard focus to the detail pane; without it the pane
    /// just follows the list (Jira style). The pane shows what is already known of the issue meanwhile.
    pub fn load_detail(&mut self, id: i64, keep_tab: bool, focus: bool) {
        self.fetch_detail(id, keep_tab, focus, None);
    }

    /// `from` is the issue a Link was followed from: it joins the Trail once the linked one can be shown.
    fn fetch_detail(&mut self, id: i64, keep_tab: bool, focus: bool, from: Option<i64>) {
        if self.client.is_none() {
            return;
        }
        if focus && self.cur_id() != Some(id) {
            self.pinned_for = self.cur_id(); // an issue that is not the selected row stays until the selection moves
        }
        self.wanted = Some(id);
        self.pending = None;
        self.detail_err = None;
        let tab = self.detail.as_ref().filter(|_| keep_tab).map(|d| d.tab);
        let known = self.show_known(id, keep_tab);
        if known {
            self.nav.extend(from);
            if focus {
                self.view = View::Detail;
            }
        }
        let view = self.view.clone();
        self.read(Slot::Detail, move |c| get_detail(c, id), move |app, r| {
            let wanted = app.wanted == Some(id);
            match r {
                Ok(issue) => {
                    let mut d = make_detail(id, issue);
                    app.cache(d.clone());
                    if !wanted {
                        return;
                    }
                    match &app.detail {
                        Some(x) if x.id == id => (d.tab, d.scroll) = (x.tab, x.scroll),
                        _ => d.tab = tab.unwrap_or(0),
                    }
                    app.wanted = None;
                    // Under a dialog the copy the user decided on stays, so that the Write finds the Conflict.
                    if matches!(app.modal, Modal::None) || !app.detail.as_ref().is_some_and(|x| x.id == id && !x.partial) {
                        app.detail = Some(d);
                    }
                    if !known {
                        app.nav.extend(from);
                        if focus && app.view == view && matches!(app.modal, Modal::None) {
                            app.view = View::Detail;
                        }
                    }
                    if app.copy_after.take() == Some(id) {
                        app.copy_ctx(id, None);
                    }
                }
                Err(e) if wanted => {
                    app.wanted = None;
                    app.copy_after = None;
                    if from.is_some() && !known {
                        app.pinned_for = None;
                    }
                    app.detail_err = Some((id, e.clone()));
                    app.fail(format!("Cannot open #{id}: {e}"));
                }
                Err(_) => {}
            }
        });
    }

    fn cache(&mut self, d: Detail) {
        if self.dcache.get(&d.id).is_some_and(|old| old.updated > d.updated) {
            return; // a write reloaded it while this read was on its way
        }
        if self.dcache.len() > 60 {
            self.dcache.clear();
        }
        self.dcache.insert(d.id, d);
    }

    /// The reload a Write waits for: blocking, so writes stay in order and are reported from the Server's copy.
    fn reload_now(&mut self, id: i64) {
        self.busy("Reloading from the server…");
        let r = self.client.as_ref().map(|c| get_detail(c, id));
        self.busy = None;
        self.wanted = None;
        match r {
            Some(Ok(issue)) => {
                let mut d = make_detail(id, issue);
                self.cache(d.clone());
                if let Some(x) = self.detail.as_ref().filter(|x| x.id == id) {
                    (d.tab, d.scroll) = (x.tab, x.scroll);
                    self.detail = Some(d);
                }
                self.detail_err = None;
            }
            Some(Err(e)) => {
                self.dcache.remove(&id);
                self.fail(format!("Cannot reload #{id}: {e}"));
            }
            None => {}
        }
    }

    /// True, with a message, while the pane shows only the list's summary of an issue: nothing may be changed from that.
    fn not_loaded(&mut self) -> bool {
        let Some(id) = self.detail.as_ref().filter(|d| d.partial).map(|d| d.id) else { return false };
        match &self.detail_err {
            Some((e, m)) if *e == id => self.fail(format!("#{id} is not loaded (r retries): {m}")),
            _ => self.ok(format!("Loading #{id}…")),
        }
        true
    }

    /// Jira-style: the detail pane follows the selected row (cache first, then a debounced load).
    fn follow(&mut self) {
        if !matches!(self.view, View::Issues | View::Detail) || !matches!(self.modal, Modal::None) || !crate::ui::is_expanded(self) {
            return;
        }
        let Some(id) = self.cur_id() else { return };
        if self.pinned_for == Some(id) && self.detail.is_some() {
            return; // a linked issue is open; moving the selection releases it
        }
        self.pinned_for = None;
        if self.wanted == Some(id) {
            return;
        }
        if self.detail.as_ref().is_some_and(|d| d.id == id && !d.partial) || self.detail_err.as_ref().map(|e| e.0) == Some(id) {
            self.wanted = None;
            self.pending = None;
            return;
        }
        match self.cached(id) {
            Some(d) => self.show_cached(d),
            None => {
                self.show_known(id, true);
                self.wanted = Some(id);
                self.pending = Some((Instant::now(), id));
            }
        }
    }

    /// Returns true when the issue changed on the server since it was loaded (and reloads it).
    fn stale(&mut self) -> bool {
        let Some(d) = &self.detail else { return false };
        let (id, loaded) = (d.id, d.updated.clone());
        self.busy("Checking for remote changes…");
        let r = self.client.as_ref().map(|c| c.get(&format!("/issues/{id}.json"), &[]));
        self.busy = None;
        match r {
            Some(Ok(v)) if s(&v["issue"]["updated_on"]) != loaded => {
                self.reload_now(id);
                self.fail("⚠ Issue changed on the server since you loaded it. Reloaded — review and repeat the change.");
                true
            }
            Some(Err(e)) => {
                self.fail(format!("Cannot verify issue state, change not applied: {e}"));
                true
            }
            _ => false,
        }
    }

    fn write_issue(&mut self, fields: Value, what: &str) -> bool {
        let Some(id) = self.detail.as_ref().map(|d| d.id) else { return false };
        if self.not_loaded() || self.stale() {
            return false;
        }
        self.busy(&format!("Saving {what}…"));
        let r = self.client.as_ref().map(|c| c.put(&format!("/issues/{id}.json"), json!({"issue": fields})));
        self.busy = None;
        match r {
            Some(Ok(_)) => {
                self.reload_now(id);
                self.ok(format!("✓ {what} saved and reloaded from server"));
                true
            }
            Some(Err(Err::Ambiguous(e))) => {
                self.reload_now(id);
                self.fail(format!("⚠ {what}: no answer ({e}). Issue reloaded — verify before repeating."));
                false
            }
            Some(Err(e)) => {
                self.fail(format!("{what} NOT saved: {e}"));
                false
            }
            None => false,
        }
    }

    fn browse(&mut self, id: i64) {
        if let Some(c) = &self.client {
            let url = format!("{}/issues/{id}", c.conn.url.trim_end_matches('/'));
            let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
            let _ = std::process::Command::new(opener).arg(url).spawn();
        }
    }

    // ---------- mouse ----------

    fn hit_at(&self, x: u16, y: u16) -> Option<Hit> {
        self.hits.borrow().iter().rev().find(|(r, _)| contains(*r, x, y)).map(|(_, h)| h.clone())
    }

    fn dpos(&self, x: u16, y: u16, clamp: bool) -> Option<(usize, usize)> {
        let r = self.dinner.get();
        let n = self.dtext.borrow().len();
        if n == 0 || r.width == 0 || r.height == 0 || (!clamp && !contains(r, x, y)) {
            return None;
        }
        let (row, col) = (y.clamp(r.y, r.y + r.height - 1) - r.y, x.clamp(r.x, r.x + r.width - 1) - r.x);
        Some(((self.dscroll.get() + row as usize).min(n - 1), col as usize))
    }

    fn copy_sel(&mut self) {
        let Some(s) = &self.sel else { return };
        let (lo, hi) = s.ordered();
        let t = select::text(&self.dtext.borrow(), lo, hi);
        if t.is_empty() {
            return;
        }
        match agent::copy(&t) {
            Ok(_) => self.ok(format!("Copied {} characters", t.chars().count())),
            Err(e) => self.fail(e),
        }
    }

    fn start_select(&mut self, x: u16, y: u16) {
        let (Some(p), Some((id, tab))) = (self.dpos(x, y, false), self.detail.as_ref().map(|d| (d.id, d.tab))) else { return };
        let n = match self.sel_click {
            Some((t, l, c, n)) if t.elapsed() < Duration::from_millis(450) && (l, c) == p => n % 3 + 1,
            _ => 1,
        };
        self.sel_click = Some((Instant::now(), p.0, p.1, n));
        let (anchor, extent) = {
            let lines = self.dtext.borrow();
            match n {
                1 => (p, p),
                2 => {
                    let (a, b) = select::word(&lines[p.0], p.1);
                    ((p.0, a), (p.0, b))
                }
                _ => ((p.0, 0), (p.0, unicode_width::UnicodeWidthStr::width(lines[p.0].as_str()).saturating_sub(1))),
            }
        };
        self.sel = Some(Sel { id, tab, anchor, extent, live: n == 1 });
        if n > 1 {
            self.copy_sel();
        }
    }

    fn mouse(&mut self, m: MouseEvent) {
        if self.sel.as_ref().is_some_and(|s| s.live) {
            match m.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    let (r, eff) = (self.dinner.get(), self.dscroll.get());
                    if let Some(d) = self.detail.as_mut() {
                        if m.row < r.y {
                            d.scroll = eff.saturating_sub(1) as u16;
                        } else if m.row >= r.y + r.height {
                            d.scroll = (eff + 1) as u16;
                        }
                    }
                    if let Some(p) = self.dpos(m.column, m.row, true) {
                        self.sel.as_mut().unwrap().extent = p;
                    }
                    return;
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    let s = self.sel.as_mut().unwrap();
                    s.live = false;
                    if s.anchor == s.extent {
                        self.sel = None;
                    } else {
                        self.copy_sel();
                    }
                    return;
                }
                _ => {}
            }
        }
        match m.kind {
            MouseEventKind::Drag(MouseButton::Left) if self.dragging => {
                let (x, w) = self.split_area.get();
                if w > 0 {
                    self.split = ((m.column.saturating_sub(x) as u32 * 100) / w as u32).clamp(20, 80) as u16;
                }
                return;
            }
            MouseEventKind::Up(MouseButton::Left) if self.dragging => {
                self.dragging = false;
                self.cfg.split = self.split;
                self.save_cfg();
                return;
            }
            _ => {}
        }
        if self.drag_board(&m) {
            return;
        }
        let Some(h) = self.hit_at(m.column, m.row) else { return };
        if m.kind == MouseEventKind::Down(MouseButton::Right) {
            if let (Hit::Card(c, r), Modal::None) = (&h, &self.modal) {
                self.open_card_menu(*c, *r, (m.column, m.row));
            }
            return;
        }
        if let (Hit::ColBorder(l, r), MouseEventKind::Down(MouseButton::Left)) = (&h, m.kind) {
            self.col_drag = Some((*l, *r));
            return;
        }
        if matches!(h, Hit::Divider) && m.kind == MouseEventKind::Down(MouseButton::Left) {
            self.dragging = true;
            return;
        }
        if m.kind == MouseEventKind::Down(MouseButton::Left) {
            self.sel = None;
            if matches!(h, Hit::DetailArea) && matches!(self.modal, Modal::None) {
                self.start_select(m.column, m.row);
            }
        }
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let dbl = self.last_click.map(|(t, x, y)| t.elapsed() < Duration::from_millis(450) && x == m.column && y == m.row).unwrap_or(false);
                self.last_click = Some((Instant::now(), m.column, m.row));
                self.click(h, dbl);
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let d: i32 = if m.kind == MouseEventKind::ScrollDown { 3 } else { -3 };
                self.wheel(h, d);
            }
            _ => {}
        }
        self.follow();
    }

    fn click(&mut self, h: Hit, dbl: bool) {
        // A click anywhere else only closes the card menu.
        if matches!(self.modal, Modal::CardMenu(_)) && !matches!(h, Hit::MenuRow(_)) {
            self.modal = Modal::None;
            return;
        }
        match h {
            Hit::Key(c) => self.key(KeyEvent::new(c, KeyModifiers::NONE)),
            Hit::Page(d) => self.goto_page(d),
            Hit::Chip(c, x) => {
                if x { self.clear_chip(&c) } else { self.open_chip(&c) }
            }
            Hit::Header(f) => self.toggle_sort(&f),
            Hit::Row(i) => {
                self.issues.sel = i.min(self.issues.rows.len().saturating_sub(1));
                self.view = if self.view == View::Detail { View::Issues } else { self.view.clone() };
                match self.issues.rows.get(self.issues.sel).cloned() {
                    Some(RowKind::Group(..)) => self.toggle_group_row(),
                    Some(RowKind::Issue(_)) if dbl => {
                        if let Some(id) = self.cur_id() {
                            let line = format!("#{id} {}", self.cur_issue().map(|i| s(&i["subject"])).unwrap_or_default());
                            self.open_issue(id, false);
                            match agent::copy(&line) {
                                Ok(()) => self.ok(format!("Copied {line}")),
                                Err(e) => self.fail(format!("Cannot copy #{id}: {e}")),
                            }
                        }
                    }
                    _ => {}
                }
            }
            Hit::ListArea => {
                if self.view == View::Detail {
                    self.view = View::Issues;
                }
            }
            Hit::DetailArea => {
                if self.view == View::Issues {
                    match (self.cur_id(), self.detail.as_ref().map(|d| d.id)) {
                        (Some(a), Some(b)) if a == b => self.view = View::Detail,
                        (Some(a), _) => self.open_issue(a, false),
                        _ => {}
                    }
                }
            }
            Hit::Tab(t) => {
                if let Some(d) = self.detail.as_mut() {
                    d.tab = t;
                    d.scroll = 0;
                }
                if t == 2 {
                    self.refresh_live();
                }
            }
            Hit::PickRow(i) if matches!(self.modal, Modal::Scopes(_)) => {
                if let Modal::Scopes(v) = &mut self.modal {
                    v.sel = i;
                }
                self.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            }
            Hit::PickRow(i) => {
                if let Modal::Pick(p) = &mut self.modal {
                    p.sel = i;
                }
                self.pick_choose();
            }
            Hit::TreeRow(i) => {
                if let Modal::Tree(t) = &mut self.modal {
                    t.sel = i;
                }
                if dbl {
                    self.tree_choose();
                }
            }
            Hit::TreeArrow(i) => {
                if let Modal::Tree(t) = &mut self.modal {
                    t.sel = i;
                    if let Some(id) = t.current().map(|n| n.id) {
                        t.toggle(id);
                    }
                }
            }
            Hit::ConnRow(i) if matches!(self.modal, Modal::None) => {
                self.conn_sel = i;
                if dbl {
                    self.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
            }
            Hit::AgentRow(i) => self.arow_sel = i,
            Hit::ConnRow(_) => {}
            Hit::Card(c, r) => {
                if let Some(s) = self.scr.as_mut() {
                    s.col = c;
                    s.row = r;
                }
                if dbl {
                    self.card_open();
                } else if let (Some((x, y)), Some(id)) = (self.last_click.map(|l| (l.1, l.2)), self.card().map(|c| c.0.id))
                    && let Some(at) = self.hits.borrow().iter().rev().find(|(a, h)| contains(*a, x, y) && matches!(h, Hit::Card(..))).map(|h| h.0)
                {
                    self.card_drag = Some(CardDrag { id, from: (x, y), at: (x, y), grab: (x - at.x, y - at.y), width: at.width, moved: false });
                }
            }
            Hit::ColHead(c) => {
                self.select_column(c);
                if dbl {
                    self.toggle_wide(c);
                }
            }
            Hit::Fold(c) => self.toggle_fold(c),
            Hit::MenuRow(i) => self.menu_choose(i),
            Hit::Column(c) => self.select_column(c),
            Hit::ScreenTab(i) => self.open_screen(i),
            Hit::IssueLink(id) => self.follow_link(id),
            Hit::PickArea | Hit::TreeArea | Hit::Divider | Hit::ColBorder(..) => {}
            Hit::None => {}
        }
    }

    fn wheel(&mut self, h: Hit, d: i32) {
        let mv = |sel: usize, n: usize| (sel as i32 + d).clamp(0, n.saturating_sub(1) as i32) as usize;
        match (&mut self.modal, h) {
            (Modal::Pick(p), _) => {
                let n = p.visible().len();
                p.sel = mv(p.sel, n);
            }
            (Modal::Tree(t), _) => {
                let n = t.visible().len();
                t.sel = mv(t.sel, n);
            }
            (Modal::Help(h), _) => h.scroll_by(d),
            (Modal::Scopes(v), _) => v.sel = mv(v.sel, v.rows().len()),
            (Modal::None, _) if self.conns.is_some() => {
                let vis = self.conns.as_ref().map(|c| c.visible(&self.cfg.connections)).unwrap_or_default();
                let at = vis.iter().position(|&i| i == self.conn_sel).unwrap_or(0);
                self.conn_sel = vis.get(mv(at, vis.len())).copied().unwrap_or(self.conn_sel);
            }
            (Modal::Editor(e), _) => e.scroll_by(d),
            (Modal::Ctx(c), Hit::PickArea) => c.sel = mv(c.sel, c.items.len()),
            (Modal::Ctx(c), _) => c.scroll_by(d),
            (Modal::None, Hit::DetailArea | Hit::Tab(_)) => {
                if let Some(dt) = self.detail.as_mut() {
                    dt.scroll = (dt.scroll as i32 + d).max(0) as u16;
                }
            }
            (Modal::None, Hit::ListArea | Hit::Row(_) | Hit::Header(_)) => self.issues.sel = mv(self.issues.sel, self.issues.rows.len()),
            (Modal::None, Hit::Card(c, _) | Hit::Column(c) | Hit::ColHead(c)) => {
                self.select_column(c);
                self.move_row(d.signum());
            }
            _ => {}
        }
    }

    // ---------- keys ----------

    fn paste(&mut self, t: &str) {
        match &mut self.modal {
            Modal::Form(f) => {
                // a pasted list may come as lines
                let c: String = t.trim_matches(['\n', '\r']).chars().map(|c| if matches!(c, '\n' | '\t') { ' ' } else { c }).filter(|c| !c.is_control()).collect();
                if f.fields[f.sel].choices.is_empty() {
                    f.fields[f.sel].val.push_str(&c);
                }
            }
            Modal::Scopes(v) if v.filtering => v.filter.push_str(&t.replace(['\n', '\r'], "")),
            Modal::Editor(e) => {
                e.buf.push_str(&t.replace('\r', ""));
                e.up.set(0);
            }
            Modal::Pick(p) if p.filtering => p.filter.push_str(&t.replace(['\n', '\r'], "")),
            Modal::Help(h) if h.filtering => h.type_text(&t.replace(['\n', '\r'], "")),
            Modal::Tree(tr) if tr.filtering => tr.filter.push_str(&t.replace(['\n', '\r'], "")),
            Modal::None => {
                if let Some(c) = self.conns.as_mut().filter(|c| c.filtering) {
                    c.filter.push_str(&t.replace(['\n', '\r'], ""));
                }
            }
            _ => {}
        }
    }

    fn key(&mut self, k: KeyEvent) {
        self.sel = None;
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if k.code == KeyCode::Esc && self.card_drag.take().is_some_and(|d| d.moved) {
            return self.ok("Drag cancelled");
        }
        if !matches!(self.modal, Modal::None) {
            return self.key_modal(k);
        }
        if self.conns.is_some() {
            return self.key_conns(k);
        }
        if k.code == KeyCode::Esc && self.jobs.active(Slot::Picker) {
            self.jobs.cancel(Slot::Picker);
            return self.ok("Cancelled");
        }
        if let KeyCode::Char('?') = k.code {
            self.modal = Modal::Help(Default::default());
            return;
        }
        match self.view {
            View::Issues => self.key_issues(k),
            View::Detail => self.key_detail(k),
            View::Agents => self.key_agents(k),
            View::Screens => self.key_screens(k),
        }
        self.follow();
    }

    fn global(&mut self, k: KeyEvent) -> bool {
        match k.code {
            KeyCode::Char('Q') => self.quit = true,
            KeyCode::Char('C') => self.open_conns(),
            KeyCode::Char('g') if self.herdr && self.client.is_some() => {
                self.refresh_live();
                self.arow_sel = 0;
                self.view = View::Agents;
            }
            KeyCode::Char('e') => self.expanded = Some(!crate::ui::is_expanded(self)),
            KeyCode::Char('F') => {
                self.fmt = self.fmt.next();
                self.cfg.text_format = self.fmt.name().into();
                self.save_cfg();
                self.ok(format!("Text format: {}", self.fmt.name()));
            }
            _ => return false,
        }
        true
    }

    /// `C`: the popup over whatever is on screen, the active Connection selected, every Connection checked.
    fn open_conns(&mut self) {
        (self.card_drag, self.col_drag) = (None, None);
        self.conns = Some(Default::default());
        self.msg = (String::new(), false); // the popup's status line is about Connections only
        self.conn_sel = self.cfg.connections.iter().position(|c| c.name == self.cfg.active).unwrap_or(0);
        for c in &self.cfg.connections {
            self.checker.check(c, false);
        }
    }

    /// Asks again about one Connection after its Credential changed.
    fn recheck(&mut self, name: &str) {
        if let Some(c) = self.cfg.conn(name) {
            self.checker.check(c, true);
        }
    }

    fn key_conns(&mut self, k: KeyEvent) {
        let Some(list) = self.conns.as_mut() else { return };
        let vis = list.visible(&self.cfg.connections);
        let at = vis.iter().position(|&i| i == self.conn_sel);
        let to = |d: isize| vis.get((at.unwrap_or(0) as isize + d).clamp(0, vis.len().saturating_sub(1) as isize) as usize).copied();
        let moved = match k.code {
            KeyCode::Down => to(1),
            KeyCode::Up => to(-1),
            KeyCode::Char('j') if !list.filtering => to(1),
            KeyCode::Char('k') if !list.filtering => to(-1),
            _ => None,
        };
        if let Some(i) = moved {
            self.conn_sel = i;
            return;
        }
        if list.filtering || (k.code == KeyCode::Esc && !list.filter.is_empty()) {
            match k.code {
                KeyCode::Esc => {
                    list.filtering = false;
                    list.filter.clear();
                }
                KeyCode::Enter => list.filtering = false,
                KeyCode::Backspace => {
                    list.filter.pop();
                }
                KeyCode::Char(c) => list.filter.push(c),
                _ => {}
            }
            let vis = list.visible(&self.cfg.connections);
            if !vis.contains(&self.conn_sel) {
                self.conn_sel = vis.first().copied().unwrap_or(0);
            }
            return;
        }
        if k.code == KeyCode::Char('/') {
            list.filtering = true;
            return;
        }
        let conn = self.cfg.connections.get(self.conn_sel).filter(|_| vis.contains(&self.conn_sel)).cloned();
        match (k.code, conn) {
            (KeyCode::Esc, _) if self.client.is_some() => self.conns = None,
            (KeyCode::Char('Q'), _) => self.quit = true,
            (KeyCode::Char('q'), _) if self.client.is_none() => self.quit = true,
            (KeyCode::Char('?'), _) => self.modal = Modal::Help(Default::default()),
            (KeyCode::Char('n'), _) => self.new_conn_form(),
            (KeyCode::Char('e'), Some(c)) => self.edit_conn_form(&c),
            (KeyCode::Char('r'), _) => {
                for c in &self.cfg.connections {
                    self.checker.check(c, true);
                }
            }
            (KeyCode::Enter, Some(c)) => {
                if self.conn_ok(&c) { self.activate(&c.name) } else if c.auth == "oauth" { self.start_login(&c.name) } else { self.fail("No API key stored") }
            }
            (KeyCode::Char('l'), Some(c)) => {
                if c.auth == "oauth" { self.relogin(c) } else { self.fail("API-key connection: delete and re-add to change the key") }
            }
            (KeyCode::Char('o'), Some(c)) => {
                if c.auth == "oauth" { self.relogin(Conn { oob: true, ..c }) } else { self.fail("API-key connection: there is no OAuth login") }
            }
            (KeyCode::Char('x'), Some(c)) => {
                cfg::secret_del(&c.name, "tokens");
                cfg::secret_del(&c.name, "api_key");
                if self.connecting == c.name {
                    self.jobs.cancel(Slot::Connect);
                }
                if self.cfg.active == c.name {
                    self.disconnect();
                }
                self.refresh_creds();
                self.recheck(&c.name);
                self.ok(format!("Logged out of {} (client secret kept; Enter to log in again)", c.name));
            }
            (KeyCode::Char('s'), Some(c)) => match self.scopes.get(&c.name) {
                _ if c.auth == "apikey" => self.ok("Permissions inherited from user role"),
                Some(sc) if sc.is_empty() => self.ok("The Server granted no scopes"),
                Some(sc) => self.modal = Modal::Scopes(conns::Scopes::new(&c.name, sc)),
                None => self.fail("Granted scopes are unknown: log in (l) to record them"),
            },
            (KeyCode::Char('D'), Some(c)) => {
                let mut p = Pick::new(format!("Delete connection '{}' and its stored credentials?", c.name), vec![("Yes, delete".into(), "y".into()), ("No".into(), "n".into())], PickKind::DeleteConn(c.name));
                p.sel = 1;
                self.modal = Modal::Pick(p);
            }
            _ => {}
        }
    }

    fn copy_scope(&mut self, name: &str) {
        match agent::copy(name) {
            Ok(()) => self.ok(format!("Copied {name}")),
            Err(e) => self.fail(e),
        }
    }

    fn new_conn_form(&mut self) {
        self.modal = Modal::Form(Form {
            title: "New Redmine connection".into(),
            help: "OAuth (Redmine 6.1+): the client ID and secret are in Administration → Applications; the secret may stay empty for an application made non-confidential. API key (older Redmine): My account → API access key.\n←→ change a choice, Ctrl+A advanced settings. Enter on the last field saves and connects.".into(),
            fields: vec![
                Field::text("Name", ""),
                Field::text("Server URL", "https://"),
                Field::choice("Authentication", &[AUTH_OAUTH, AUTH_KEY]),
                Field::secret("API key"),
                Field::text("OAuth client ID", ""),
                Field::secret("OAuth client secret"),
                Field::choice("Redirect method", &[LOOPBACK, OOB]),
                Field::text("Scopes (empty = auto)", ""),
                Field::text("Callback port", &cfg::DEFAULT_PORT.to_string()),
                Field::choice("Authorization only", &["No", APP_PAGE]),
            ],
            sel: 0,
            kind: FormKind::NewConn { advanced: false, edit: None },
        });
    }

    /// `e`: the same form, filled from the saved Connection. Secrets are never shown: empty keeps the stored one.
    fn edit_conn_form(&mut self, c: &Conn) {
        self.new_conn_form();
        let Modal::Form(f) = &mut self.modal else { return };
        f.title = format!("Edit connection '{}'", c.name);
        f.help = "An empty secret keeps the stored one. After a change of the Server address or of Authentication the stored secrets are not reused: type them again.\n←→ change a choice, Ctrl+A advanced settings. Enter on the last field saves and connects.".into();
        let scopes = auth::fixed_scopes(c).unwrap_or_default().to_string();
        let advanced = !scopes.is_empty() || c.port != cfg::DEFAULT_PORT || c.passive;
        for (i, val) in [
            (0, c.name.clone()),
            (1, c.url.clone()),
            (2, if c.auth == "apikey" { AUTH_KEY } else { AUTH_OAUTH }.to_string()),
            (4, c.client_id.clone()),
            (6, if c.oob { OOB } else { LOOPBACK }.to_string()),
            (7, scopes),
            (8, c.port.to_string()),
            (9, if c.passive { APP_PAGE } else { "No" }.to_string()),
        ] {
            f.fields[i].val = val;
        }
        f.kind = FormKind::NewConn { advanced, edit: Some(c.name.clone()) };
    }

    /// Saves the form, as a new Connection or over the edited one.
    fn submit_conn(&mut self, f: &Form) -> Result<String, String> {
        let v = |i: usize| f.fields[i].val.trim().to_string();
        let FormKind::NewConn { edit, .. } = &f.kind else { return Err("not a connection form".into()) };
        self.cfg.sync()?;
        let old = edit.as_ref().and_then(|n| self.cfg.conn(n)).cloned();
        let mut others = self.cfg.clone();
        others.connections.retain(|c| Some(&c.name) != edit.as_ref());
        let mut c = cfg::new_conn(&others, &v(0), &v(1))?;
        let name = c.name.clone();
        c.auth = if v(2) == AUTH_KEY { "apikey" } else { "oauth" }.into();
        // A stored secret belongs to one Server and Auth mode: it must never be sent to another.
        let moved = old.as_ref().is_some_and(|o| o.auth != c.auth || !same_origin(&o.url, &c.url));
        let stored = |kind: &str| old.as_ref().filter(|_| !moved).and_then(|o| cfg::secret_get(&o.name, kind));
        let mut keep: Vec<(&str, String)> = vec![];
        if c.auth == "apikey" {
            let key = if v(3).is_empty() { stored("api_key") } else { Some(v(3)) };
            keep.push(("api_key", key.ok_or(if moved { "the Server address or Authentication changed: type the API key again" } else { "API key required" })?));
        } else {
            c.auth = "oauth".into();
            if v(4).is_empty() {
                return Err("OAuth needs a client ID".into());
            }
            c.client_id = v(4);
            c.oob = v(6) == OOB;
            c.scopes = auth::parse_scopes(&v(7))?;
            c.port = if c.oob { cfg::DEFAULT_PORT } else { v(8).parse().map_err(|_| "bad callback port")? };
            c.passive = v(9) == APP_PAGE;
            let same_app = old.as_ref().is_some_and(|o| o.client_id == c.client_id);
            let secret = if v(5).is_empty() { stored("client_secret").filter(|_| same_app) } else { Some(v(5)) };
            keep.extend(secret.map(|s| ("client_secret", s)));
            // tokens were granted to one application for one scope list
            if same_app && old.as_ref().is_some_and(|o| auth::fixed_scopes(o).unwrap_or_default() == c.scopes) {
                keep.extend(stored("tokens").map(|t| ("tokens", t)));
            }
        }
        for (kind, secret) in &keep {
            cfg::secret_set(&name, kind, secret)?;
        }
        match old.as_ref().and_then(|o| self.cfg.connections.iter().position(|x| x.name == o.name)) {
            Some(i) => {
                self.cfg.connections[i] = c.clone();
                self.conn_sel = i;
            }
            None => {
                self.cfg.connections.push(c.clone());
                self.conn_sel = self.cfg.connections.len() - 1;
            }
        }
        if let Some(o) = &old {
            if self.cfg.active == o.name {
                self.disconnect(); // the client in use was built from the old settings
                self.cfg.active = name.clone();
            }
            for kind in ["api_key", "client_secret", "tokens"] {
                if o.name != name || !keep.iter().any(|k| k.0 == kind) {
                    cfg::secret_del(&o.name, kind);
                }
            }
            if o.name != name && let Some(st) = &self.store {
                st.rename_conn(&o.name, &name);
            }
            self.checker.forget(&o.name);
        }
        self.cfg.save()?;
        self.refresh_creds();
        self.checker.check(&c, true);
        Ok(name)
    }

    fn key_issues(&mut self, k: KeyEvent) {
        let n = self.issues.rows.len();
        match k.code {
            KeyCode::Down | KeyCode::Char('j') if n > 0 => self.issues.sel = (self.issues.sel + 1).min(n - 1),
            KeyCode::Up | KeyCode::Char('k') => self.issues.sel = self.issues.sel.saturating_sub(1),
            KeyCode::PageDown => self.issues.sel = (self.issues.sel + 10).min(n.saturating_sub(1)),
            KeyCode::PageUp => self.issues.sel = self.issues.sel.saturating_sub(10),
            KeyCode::Home => self.issues.sel = 0,
            KeyCode::End => self.issues.sel = n.saturating_sub(1),
            KeyCode::Left => self.goto_page(-1),
            KeyCode::Right => self.goto_page(1),
            KeyCode::Char('<') => self.resize_split(-5),
            KeyCode::Char('>') => self.resize_split(5),
            KeyCode::Char(' ') => self.toggle_group_row(),
            KeyCode::Tab | KeyCode::BackTab => match self.cur_id() {
                Some(id) if self.detail.as_ref().map(|d| d.id) == Some(id) => self.view = View::Detail,
                Some(id) => self.open_issue(id, false),
                None => {}
            },
            KeyCode::Char(c) if self.detail.is_some() && section_key(c, self.herdr).is_some() => self.set_section(c as usize - '1' as usize),
            KeyCode::Enter => match self.issues.rows.get(self.issues.sel) {
                Some(RowKind::Group(..)) => self.toggle_group_row(),
                Some(RowKind::Issue(_)) => {
                    if let Some(id) = self.cur_id() {
                        if self.detail.as_ref().map(|d| d.id) == Some(id) && crate::ui::is_expanded(self) {
                            self.view = View::Detail;
                        } else {
                            self.open_issue(id, false);
                        }
                    }
                }
                None => {}
            },
            KeyCode::Char('r') => self.load_issues(),
            KeyCode::Char('m') => self.open_chip(&Chip::Mine),
            KeyCode::Char('n') | KeyCode::Char(']') => self.goto_page(1),
            KeyCode::Char('N') | KeyCode::Char('[') => self.goto_page(-1),
            KeyCode::Char('/') => self.search_form(),
            KeyCode::Char('Y') => {
                if let Some(id) = self.cur_id() {
                    self.copy_ctx(id, None);
                }
            }
            KeyCode::Char('q') => self.pick_queries(),
            KeyCode::Char('P') => self.pick_project(),
            KeyCode::Char('f') => self.pick_status_filter(),
            KeyCode::Char('s') => self.pick_sort(),
            KeyCode::Char('G') => self.pick_group(),
            KeyCode::Char('S') if !self.ui_scopes.is_empty() => self.pick_scope(),
            KeyCode::Char('B') if self.screens_ready() => self.pick_screen(),
            KeyCode::Char('x') => {
                self.filters = Filters { mine: false, ..Filters::default() };
                self.refilter();
                self.ok("Filters cleared");
            }
            KeyCode::Esc if self.filters.search.is_some() => self.clear_chip(&Chip::Search),
            KeyCode::Char('z') => {
                let labels: Vec<String> = self.issues.rows.iter().filter_map(|r| if let RowKind::Group(l, ..) = r { Some(l.clone()) } else { None }).collect();
                if self.issues.collapsed.is_empty() { self.issues.collapsed.extend(labels) } else { self.issues.collapsed.clear() }
                self.rebuild_rows();
            }
            KeyCode::Char('o') => {
                if let Some(id) = self.cur_id() {
                    self.browse(id);
                }
            }
            _ => {
                self.global(k);
            }
        }
    }

    fn set_section(&mut self, t: usize) {
        if let Some(d) = self.detail.as_mut() {
            d.tab = t;
            d.scroll = 0;
            d.link_sel = None;
        }
        if t == 2 {
            self.refresh_live();
        }
    }

    fn scroll_by(&mut self, delta: i32) {
        let max = self.max_scroll.get() as i32;
        if let Some(d) = self.detail.as_mut() {
            d.scroll = (d.scroll as i32 + delta).clamp(0, max) as u16;
        }
    }

    /// Moves the link cursor (n / N) and scrolls so the chosen `#123` is on screen.
    fn step_link(&mut self, dir: i32) {
        let links = self.links.borrow().clone();
        if links.is_empty() {
            return self.ok("No issue links in this section");
        }
        let h = self.detail_h.get().max(1);
        let Some(d) = self.detail.as_mut() else { return };
        let n = links.len() as i32;
        let cur = d.link_sel.map(|x| x as i32).unwrap_or(if dir > 0 { -1 } else { 0 });
        let next = (cur + dir).rem_euclid(n) as usize;
        d.link_sel = Some(next);
        let line = links[next].1;
        if line < d.scroll as usize || line >= d.scroll as usize + h {
            d.scroll = line.saturating_sub(h / 3) as u16;
        }
    }

    /// Opens another issue from a link; Back (b) returns.
    pub fn follow_link(&mut self, id: i64) {
        let Some(cur) = self.detail.as_ref().map(|d| d.id) else { return };
        if cur == id {
            return;
        }
        self.pinned_for = self.cur_id();
        self.fetch_detail(id, false, true, Some(cur));
    }

    fn back(&mut self) {
        match self.nav.pop() {
            Some(id) => {
                self.pinned_for = self.cur_id();
                self.load_detail(id, false, true);
            }
            None => self.ok("No earlier issue in this trail"),
        }
    }

    fn key_detail(&mut self, k: KeyEvent) {
        let Some((id, tab, issue, link)) = self.detail.as_ref().map(|d| (d.id, d.tab, d.issue.clone(), d.link_sel)) else {
            return self.view = View::Issues;
        };
        match k.code {
            KeyCode::Esc => {
                self.nav.clear();
                self.view = View::Issues;
            }
            KeyCode::Tab | KeyCode::BackTab => self.view = View::Issues,
            KeyCode::Char(c) if section_key(c, self.herdr).is_some() => self.set_section(c as usize - '1' as usize),
            KeyCode::Down | KeyCode::Char('j') if tab != 2 => self.scroll_by(1),
            KeyCode::Up | KeyCode::Char('k') if tab != 2 => self.scroll_by(-1),
            KeyCode::PageDown => self.scroll_by(15),
            KeyCode::PageUp => self.scroll_by(-15),
            KeyCode::Char('G') => self.scroll_by(i32::MAX / 2),
            KeyCode::Home => self.scroll_by(-(i32::MAX / 2)),
            KeyCode::Left => self.step_issue(-1),
            KeyCode::Right => self.step_issue(1),
            KeyCode::Char('n') => self.step_link(1),
            KeyCode::Char('N') => self.step_link(-1),
            KeyCode::Enter => {
                if let Some(target) = link.and_then(|i| self.links.borrow().get(i).map(|l| l.0)) {
                    self.follow_link(target);
                }
            }
            KeyCode::Char('b') | KeyCode::Backspace => self.back(),
            KeyCode::Char('<') => self.resize_split(-5),
            KeyCode::Char('>') => self.resize_split(5),
            _ if tab == 2 && self.agents_key(k, Some(id)) => {}
            KeyCode::Char('r') => self.open_issue(id, true),
            KeyCode::Char('o') => self.browse(id),
            KeyCode::Char('Y') => self.copy_ctx(id, None),
            KeyCode::Char('s' | 'p' | 'u' | 'c' | 'a' | 'd') if self.not_loaded() => {}
            KeyCode::Char('c') => {
                self.modal = Modal::Editor(Editor { title: format!("Note on #{id}"), buf: self.draft_note.clone(), kind: EdKind::Note, up: Cell::new(0) });
            }
            KeyCode::Char('s') => {
                let allowed: Vec<(String, String)> = issue["allowed_statuses"].as_array().map(|a| a.iter().map(|x| (s(&x["name"]), x["id"].to_string())).collect()).unwrap_or_default();
                let items = if allowed.is_empty() { self.statuses.iter().map(|(i, n)| (n.clone(), i.to_string())).collect() } else { allowed };
                self.modal = Modal::Pick(Pick::new("Change status (server validates the workflow)", items, PickKind::Status));
            }
            KeyCode::Char('p') => {
                let items = self.priorities.iter().map(|(i, n)| (n.clone(), i.to_string())).collect();
                self.modal = Modal::Pick(Pick::new("Change priority", items, PickKind::Priority));
            }
            KeyCode::Char('u') => self.pick_assignee(),
            KeyCode::Char('a') if self.herdr => self.pick_agent(),
            KeyCode::Char('d') => {
                let atts: Vec<(String, String)> = issue["attachments"].as_array().map(|a| a.iter().map(|x| (format!("{} ({} bytes)", s(&x["filename"]), s(&x["filesize"])), format!("{}\n{}\n{}", x["id"], x["filesize"], s(&x["filename"])))).collect()).unwrap_or_default();
                if atts.is_empty() {
                    self.fail("No attachments");
                } else {
                    self.modal = Modal::Pick(Pick::new("Download attachment", atts, PickKind::Attachment));
                }
            }
            _ => {
                self.global(k);
            }
        }
    }

    fn pick_assignee(&mut self) {
        let Some((id, pid)) = self.detail.as_ref().and_then(|d| Some((d.id, d.issue["project"]["id"].as_i64()?))) else { return };
        self.pick_later("Loading assignable users…", move |c| all_pages(c, &format!("/projects/{pid}/memberships.json"), "memberships"), move |app, r| {
            if app.detail.as_ref().map(|d| d.id) != Some(id) {
                return; // the choice would be applied to another issue
            }
            let all = match r {
                Ok(all) => all,
                Err(e) => return app.fail(format!("Cannot load project members: {e}")),
            };
            let items = member_items(all);
            app.modal = Modal::Pick(Pick::new("Assign to", items, PickKind::Assignee));
        });
    }


    // ---------- agents ----------

    fn refresh_live(&mut self) {
        match agent::list() {
            Ok(l) => self.live = l,
            Err(e) => {
                self.live.clear();
                self.fail(format!("Agent list unavailable: {e}"));
            }
        }
        if let Some(st) = &self.store {
            for a in st.for_workspace(&self.workspace) {
                if let Some(l) = live_for(&a, &self.live)
                    && a.session_id.is_none()
                        && let Some(sid) = &l.session {
                            st.learn_session(a.id, sid);
                        }
            }
        }
    }

    pub fn arows(&self, issue: Option<i64>) -> Vec<(Assoc, Option<Live>)> {
        let Some(st) = &self.store else { return vec![] };
        let conn = self.cfg.active.clone();
        let rows = match issue {
            Some(i) => st.for_issue(&conn, i, &self.workspace),
            None => st.for_workspace(&self.workspace),
        };
        rows.into_iter().map(|a| { let l = live_for(&a, &self.live); (a, l) }).collect()
    }

    fn key_agents(&mut self, k: KeyEvent) {
        if k.code == KeyCode::Esc {
            self.view = View::Issues;
        } else if k.code == KeyCode::Enter {
            if let Some((a, _)) = self.arows(None).get(self.arow_sel).cloned() {
                if a.conn == self.cfg.active { self.open_issue(a.issue_id, false) } else { self.fail("Association belongs to another connection; switch connection first") }
            }
        } else if !self.agents_key(k, None) {
            self.global(k);
        }
    }

    fn agents_key(&mut self, k: KeyEvent, issue: Option<i64>) -> bool {
        let rows = self.arows(issue);
        let n = rows.len();
        match k.code {
            KeyCode::Down | KeyCode::Char('j') if n > 0 => self.arow_sel = (self.arow_sel + 1).min(n - 1),
            KeyCode::Up | KeyCode::Char('k') => self.arow_sel = self.arow_sel.saturating_sub(1),
            KeyCode::Char('f') => match rows.get(self.arow_sel) {
                Some((_, Some(l))) => match agent::focus(&l.pane) {
                    Ok(_) => self.ok("Focused agent pane"),
                    Err(e) => self.fail(e),
                },
                Some(_) => self.fail("Session unavailable; press l to relink"),
                None => {}
            },
            KeyCode::Char('d') => {
                if let (Some((a, _)), Some(st)) = (rows.get(self.arow_sel), &self.store) {
                    st.delete(a.id);
                    self.arow_sel = self.arow_sel.saturating_sub(1);
                    self.ok("Association removed");
                }
            }
            KeyCode::Char('p') => {
                if let (Some((a, _)), Some(st)) = (rows.get(self.arow_sel), &self.store) {
                    st.toggle_primary(a);
                }
            }
            KeyCode::Char('l') => {
                if let Some((a, _)) = rows.get(self.arow_sel) {
                    self.refresh_live();
                    let items = self.live.iter().filter(|l| l.workspace == self.workspace).map(|l| (live_label(l), l.pane.clone())).collect();
                    self.modal = Modal::Pick(Pick::new("Relink to which running agent?", items, PickKind::Relink(a.id)));
                }
            }
            _ => return false,
        }
        true
    }

    fn pick_agent(&mut self) {
        self.refresh_live();
        let mut items = vec![("New Claude Code session in a split".to_string(), "new:claude".to_string()), ("New Codex session in a split".into(), "new:codex".into())];
        for l in self.live.iter().filter(|l| l.workspace == self.workspace) {
            items.push((format!("Existing: {}", live_label(l)), format!("pane:{}", l.pane)));
        }
        self.modal = Modal::Pick(Pick::new("Work with agent", items, PickKind::Agent));
    }

    fn default_ctx_items(&self) -> Option<(Vec<CtxItem>, String)> {
        let d = self.detail.as_ref().filter(|d| !d.partial)?;
        let att_dir = cfg::dir().join("attachments").join(&self.cfg.active).join(d.id.to_string()).to_string_lossy().to_string();
        Some((context::ctx_items(&d.issue, &d.notes, self.cfg.recent_messages, &att_dir), att_dir))
    }

    fn open_ctx(&mut self, target: Target) {
        if self.not_loaded() {
            return;
        }
        let Some((items, att_dir)) = self.default_ctx_items() else { return };
        self.modal = Modal::Ctx(Ctx { items, sel: 0, redact: false, budget: self.cfg.context_budget, target, scroll: Cell::new(0), att_dir });
    }

    /// Y: the Context as the preview would show it (default selection), or exactly the preview's text when `shown` is given.
    fn copy_ctx(&mut self, id: i64, shown: Option<&Ctx>) {
        if !self.detail.as_ref().is_some_and(|d| d.id == id && !d.partial) || self.wanted == Some(id) {
            self.load_detail(id, false, false);
            self.copy_after = Some(id);
            return self.ok(format!("Loading #{id} to copy its context…"));
        }
        let Some(d) = self.detail.as_ref() else { return };
        let subject = s(&d.issue["subject"]);
        let def;
        let (items, redact, budget) = match shown {
            Some(c) => (&c.items, c.redact, c.budget),
            None => {
                let Some((items, _)) = self.default_ctx_items() else { return };
                def = items;
                (&def, false, self.cfg.context_budget)
            }
        };
        let text = context::render(&self.cfg.active, id, &subject, items, redact, budget);
        match agent::copy(&text) {
            Ok(_) => self.ok(context::copy_status(id, &text, items)),
            Err(e) => self.fail(format!("Cannot copy #{id} context: {e}")),
        }
    }

    fn send_ctx(&mut self, c: Ctx, associate_only: bool) {
        let Some(d) = &self.detail else { return };
        let (id, subject) = (d.id, s(&d.issue["subject"]));
        let conn = self.cfg.active.clone();
        let text = context::render(&conn, id, &subject, &c.items, c.redact, c.budget);
        let live = match &c.target {
            Target::Existing(l) => l.clone(),
            Target::New(_) if associate_only => return self.fail("Associate-only needs an existing session"),
            Target::New(kind) => {
                self.busy(&format!("Starting {kind}…"));
                let name = format!("rm-{id}-{}", cfg::now() % 10000);
                let r = agent::start(kind, &name);
                self.busy = None;
                match r {
                    Ok(l) => l,
                    Err(e) => return self.fail(format!("Cannot start agent: {e}")),
                }
            }
        };
        if let Some(st) = &self.store
            && let Err(e) = st.add(&conn, id, &subject, &self.workspace, &live.agent, live.session.as_deref(), &live.pane) {
                return self.fail(format!("Association not saved: {e}"));
            }
        if associate_only {
            return self.ok(format!("Associated #{id} with {}", live_label(&live)));
        }
        let mut dl_err = vec![];
        let _ = std::fs::create_dir_all(&c.att_dir);
        for i in c.items.iter().filter(|i| i.on) {
            if let (Some((name, id, size)), Some(cl)) = (&i.attach, &self.client) {
                let path = std::path::Path::new(&c.att_dir).join(name);
                let _ = std::fs::remove_file(&path); // our own directory: a copy from an earlier send is replaced
                if let Err(e) = attachments::save(cl.as_ref(), *id, &path, *size) {
                    dl_err.push(format!("{name}: {}", e.message));
                }
            }
        }
        self.busy("Sending context to agent…");
        let r = agent::prompt(&live.pane, &text);
        self.busy = None;
        self.refresh_live();
        match r {
            Ok(_) if dl_err.is_empty() => self.ok(format!("✓ Context sent to {} and #{id} associated", live_label(&live))),
            Ok(_) => self.fail(format!("Context sent, but attachments failed: {}", dl_err.join("; "))),
            Err(e) => self.fail(format!("Agent started and associated, but prompt failed: {e}")),
        }
        if let Some(d) = self.detail.as_mut() {
            d.tab = 2;
        }
    }

    // ---------- modals ----------

    fn key_modal(&mut self, k: KeyEvent) {
        if let (KeyCode::Char('y'), true, Some(o)) = (k.code, k.modifiers.contains(KeyModifiers::CONTROL), &self.oauth) {
            return match agent::copy(&o.url) {
                Ok(_) => self.ok("Address copied"),
                Err(e) => self.fail(e),
            };
        }
        if let (KeyCode::Char('y'), true, Modal::Form(f)) = (k.code, k.modifiers.contains(KeyModifiers::CONTROL), &self.modal)
            && let Some(uri) = f.redirect_uri()
        {
            return match agent::copy(&uri) {
                Ok(_) => self.ok("Redirect URI copied"),
                Err(e) => self.fail(e),
            };
        }
        let m = std::mem::replace(&mut self.modal, Modal::None);
        match m {
            Modal::None => {}
            Modal::CardMenu(mut menu) => {
                let n = menu.items.len();
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') => return,
                    KeyCode::Down | KeyCode::Char('j') => menu.sel = (menu.sel + 1) % n,
                    KeyCode::Up | KeyCode::Char('k') => menu.sel = (menu.sel + n - 1) % n,
                    code => {
                        let at = if code == KeyCode::Enter { Some(menu.sel) } else { menu.items.iter().position(|i| i.1 == code) };
                        if let Some(i) = at {
                            self.modal = Modal::CardMenu(menu);
                            return self.menu_choose(i);
                        }
                    }
                }
                self.modal = Modal::CardMenu(menu);
            }
            Modal::Scopes(mut v) => {
                let rows = v.rows();
                let last = rows.len().saturating_sub(1);
                let mut close = false;
                match k.code {
                    KeyCode::Down => v.sel = (v.sel + 1).min(last),
                    KeyCode::Up => v.sel = v.sel.saturating_sub(1),
                    KeyCode::PageDown => v.sel = (v.sel + 10).min(last),
                    KeyCode::PageUp => v.sel = v.sel.saturating_sub(10),
                    KeyCode::Esc if v.filtering || !v.filter.is_empty() => {
                        v.filtering = false;
                        v.filter.clear();
                        v.sel = 0;
                    }
                    KeyCode::Esc => close = true,
                    KeyCode::Enter if v.filtering => v.filtering = false,
                    KeyCode::Backspace if v.filtering => {
                        v.filter.pop();
                        v.sel = 0;
                    }
                    KeyCode::Char(c) if v.filtering => {
                        v.filter.push(c);
                        v.sel = 0;
                    }
                    KeyCode::Char('j') => v.sel = (v.sel + 1).min(last),
                    KeyCode::Char('k') => v.sel = v.sel.saturating_sub(1),
                    KeyCode::Char('/') => v.filtering = true,
                    KeyCode::Enter | KeyCode::Char(' ') => match rows.get(v.sel) {
                        Some(Row::Module { name, .. }) => v.toggle(name),
                        Some(Row::Scope(s)) => self.copy_scope(s),
                        None => {}
                    },
                    KeyCode::Char('y') => {
                        if let Some(Row::Scope(s)) = rows.get(v.sel) {
                            self.copy_scope(s);
                        }
                    }
                    _ => {}
                }
                if !close {
                    self.modal = Modal::Scopes(v);
                }
            }
            Modal::Help(mut h) => {
                if h.key(k) {
                    self.modal = Modal::Help(h);
                }
            }
            Modal::Wait(t) => {
                if k.code == KeyCode::Esc {
                    if let Some(o) = self.oauth.take() {
                        o.cancel.store(true, Ordering::Relaxed);
                    }
                    self.fail("Login cancelled");
                } else {
                    self.modal = Modal::Wait(t);
                }
            }
            Modal::Form(mut f) => match k.code {
                KeyCode::Esc => {
                    if matches!(f.kind, FormKind::OobCode) {
                        if let Some(o) = self.oauth.take() {
                            o.cancel.store(true, Ordering::Relaxed);
                        }
                        self.fail("Login cancelled");
                    }
                }
                KeyCode::Tab | KeyCode::Down => {
                    f.sel = f.step(1);
                    self.modal = Modal::Form(f);
                }
                KeyCode::BackTab | KeyCode::Up => {
                    f.sel = f.step(-1);
                    self.modal = Modal::Form(f);
                }
                KeyCode::Enter if f.step(1) > f.sel => {
                    f.sel = f.step(1);
                    self.modal = Modal::Form(f);
                }
                KeyCode::Enter => self.submit_form(f),
                KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if !f.fields[f.sel].choices.is_empty() => {
                    f.fields[f.sel].turn(if k.code == KeyCode::Left { -1 } else { 1 });
                    self.modal = Modal::Form(f);
                }
                KeyCode::Backspace | KeyCode::Char(_) if !f.fields[f.sel].choices.is_empty() && !k.modifiers.contains(KeyModifiers::CONTROL) => self.modal = Modal::Form(f),
                KeyCode::Backspace => {
                    f.fields[f.sel].val.pop();
                    self.modal = Modal::Form(f);
                }
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    if f.fields[f.sel].choices.is_empty() {
                        f.fields[f.sel].val.clear();
                    }
                    self.modal = Modal::Form(f);
                }
                KeyCode::Char('a') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    if let FormKind::NewConn { advanced, .. } = &mut f.kind {
                        *advanced = !*advanced;
                    }
                    if !f.shown(f.sel) {
                        f.sel = 0;
                    }
                    self.modal = Modal::Form(f);
                }
                KeyCode::Char(c) => {
                    f.fields[f.sel].val.push(c);
                    self.modal = Modal::Form(f);
                }
                _ => self.modal = Modal::Form(f),
            },
            Modal::Pick(mut p) => {
                if p.filtering {
                    match k.code {
                        KeyCode::Esc => {
                            p.filter.clear();
                            p.filtering = false;
                        }
                        KeyCode::Enter => p.filtering = false,
                        KeyCode::Backspace => {
                            if p.filter.pop().is_none() {
                                p.filtering = false;
                            }
                        }
                        KeyCode::Char(c) => p.filter.push(c),
                        KeyCode::Down => p.sel += 1,
                        KeyCode::Up => p.sel = p.sel.saturating_sub(1),
                        _ => {}
                    }
                    let n = p.visible().len();
                    p.sel = p.sel.min(n.saturating_sub(1));
                    return self.modal = Modal::Pick(p);
                }
                let n = p.visible().len();
                match k.code {
                    KeyCode::Esc if !p.filter.is_empty() => p.filter.clear(),
                    KeyCode::Esc => return,
                    KeyCode::Down | KeyCode::Char('j') => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
                    KeyCode::Up | KeyCode::Char('k') => p.sel = p.sel.saturating_sub(1),
                    KeyCode::PageDown => p.sel = (p.sel + 10).min(n.saturating_sub(1)),
                    KeyCode::PageUp => p.sel = p.sel.saturating_sub(10),
                    KeyCode::Char('/') => p.filtering = true,
                    KeyCode::Enter => {
                        self.modal = Modal::Pick(p);
                        return self.pick_choose();
                    }
                    _ => {}
                }
                self.modal = Modal::Pick(p);
            }
            Modal::Tree(t) => self.key_tree(t, k),
            Modal::Editor(mut e) => match (k.code, k.modifiers.contains(KeyModifiers::CONTROL)) {
                (KeyCode::Esc, _) => match e.kind {
                    EdKind::Note => self.draft_note = e.buf,
                },
                (KeyCode::Char('s'), true) => self.submit_editor(e),
                (KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown, _) => {
                    e.scroll_by(match k.code {
                        KeyCode::Up => -1,
                        KeyCode::Down => 1,
                        KeyCode::PageUp => -10,
                        _ => 10,
                    });
                    self.modal = Modal::Editor(e);
                }
                (KeyCode::Enter, _) => {
                    e.up.set(0);
                    e.buf.push('\n');
                    self.modal = Modal::Editor(e);
                }
                (KeyCode::Backspace, _) => {
                    e.up.set(0);
                    e.buf.pop();
                    self.modal = Modal::Editor(e);
                }
                (KeyCode::Char(c), false) => {
                    e.up.set(0);
                    e.buf.push(c);
                    self.modal = Modal::Editor(e);
                }
                _ => self.modal = Modal::Editor(e),
            },
            Modal::Ctx(mut c) => {
                let n = c.items.len();
                match k.code {
                    KeyCode::Esc => {}
                    KeyCode::Down | KeyCode::Char('j') => c.sel = (c.sel + 1).min(n.saturating_sub(1)),
                    KeyCode::Up | KeyCode::Char('k') => c.sel = c.sel.saturating_sub(1),
                    KeyCode::Char(' ') => {
                        if let Some(i) = c.items.get_mut(c.sel) {
                            i.on = !i.on;
                        }
                    }
                    KeyCode::Char('x') => c.redact = !c.redact,
                    KeyCode::Char('m') => c.budget += c.budget / 2,
                    KeyCode::PageDown => c.scroll_by(10),
                    KeyCode::PageUp => c.scroll_by(-10),
                    KeyCode::Enter => return self.send_ctx(c, false),
                    KeyCode::Char('A') => return self.send_ctx(c, true),
                    KeyCode::Char('Y') => {
                        if let Some(id) = self.detail.as_ref().map(|d| d.id) {
                            self.copy_ctx(id, Some(&c));
                        }
                    }
                    _ => {}
                }
                if k.code != KeyCode::Esc {
                    self.modal = Modal::Ctx(c);
                }
            }
        }
    }

    fn submit_form(&mut self, f: Form) {
        match &f.kind {
            FormKind::Search => {
                let q = f.fields[0].val.trim().to_string();
                self.filters.search = (!q.is_empty()).then_some(q);
                if self.filters.search.is_some() {
                    self.filters.query = None;
                }
                self.refilter();
                if let Some(n) = self.filters.search.as_deref().and_then(search_number) {
                    self.open_issue(n, false);
                }
            }
            FormKind::OobCode => {
                if let Some(o) = &self.oauth {
                    let _ = o.code_tx.send(f.fields[0].val.clone());
                }
                self.modal = Modal::Wait("Exchanging the authorization code…".into());
            }
            FormKind::Scopes(c) => match auth::parse_scopes(&f.fields[0].val) {
                Ok(s) if !s.is_empty() => self.login_as(Conn { scopes: s, ..c.clone() }),
                r => {
                    self.fail(r.err().unwrap_or("enter at least one scope".into()));
                    self.modal = Modal::Form(f);
                }
            },
            FormKind::Secret(c) => match f.fields[0].val.trim() {
                "" => {
                    self.fail("enter the client secret");
                    self.modal = Modal::Form(f);
                }
                v => match cfg::secret_set(&c.name, "client_secret", v) {
                    Ok(_) => self.login_as(c.clone()),
                    Err(e) => self.fail(format!("cannot store the client secret: {e}")),
                },
            },
            FormKind::NewConn { .. } => match self.submit_conn(&f) {
                Ok(name) => {
                    // an edit may have kept the tokens: then there is nothing to log in for
                    if self.cfg.conn(&name).is_some_and(|c| c.auth == "oauth" && !self.conn_ok(c)) { self.start_login(&name) } else { self.activate(&name) }
                }
                Err(e) => {
                    self.fail(e);
                    self.modal = Modal::Form(f);
                }
            },
            FormKind::Download { name, id, size } => {
                let path = std::path::PathBuf::from(f.fields[0].val.trim());
                if path.exists() {
                    self.fail(format!("{} already exists; choose another path", path.display()));
                    return self.modal = Modal::Form(f);
                }
                if self.download.is_some() {
                    return self.fail("A download is already running; wait for it to finish");
                }
                let (id, size) = (*id, *size);
                self.download = Some(Download { name: name.clone(), path: path.clone(), size });
                self.read(
                    Slot::Download,
                    move |c| attachments::save(c, id, &path, size).map(|n| (n, path)).map_err(|e| e.message),
                    |app, r| {
                        app.download = None;
                        match r {
                            Ok((n, path)) => app.ok(format!("✓ Saved {n} bytes to {}", path.display())),
                            Err(e) => app.fail(format!("Download failed: {e}")),
                        }
                    },
                );
            }
        }
    }

    fn pick_choose(&mut self) {
        let m = std::mem::replace(&mut self.modal, Modal::None);
        if let Modal::Pick(p) = m {
            match p.visible().get(p.sel).copied() {
                Some(i) => self.submit_pick(p, i),
                None => self.modal = Modal::Pick(p),
            }
        } else {
            self.modal = m;
        }
    }

    fn tree_choose(&mut self) {
        let m = std::mem::replace(&mut self.modal, Modal::None);
        if let Modal::Tree(t) = m {
            match t.current().map(|n| (n.id, n.name.clone())) {
                Some(p) => {
                    if self.filters.project.as_ref().map(|x| x.0) != Some(p.0) {
                        self.filters.scope = None;
                    }
                    self.filters.project = Some(p);
                    self.refilter();
                }
                None => self.modal = Modal::Tree(t),
            }
        } else {
            self.modal = m;
        }
    }

    fn key_tree(&mut self, mut t: Tree, k: KeyEvent) {
        let n = t.visible().len();
        if t.filtering {
            match k.code {
                KeyCode::Esc => {
                    t.filter.clear();
                    t.filtering = false;
                    t.sel = 0;
                }
                KeyCode::Enter => t.filtering = false,
                KeyCode::Backspace => {
                    if t.filter.pop().is_none() {
                        t.filtering = false;
                    }
                    t.sel = t.first_match();
                }
                KeyCode::Char(c) => {
                    t.filter.push(c);
                    t.sel = t.first_match();
                }
                KeyCode::Down => t.sel = (t.sel + 1).min(n.saturating_sub(1)),
                KeyCode::Up => t.sel = t.sel.saturating_sub(1),
                _ => {}
            }
            return self.modal = Modal::Tree(t);
        }
        let vis = t.visible();
        let cur = vis.get(t.sel).map(|&i| (t.nodes[i].id, t.nodes[i].parent));
        match k.code {
            KeyCode::Esc if !t.filter.is_empty() => t.filter.clear(),
            KeyCode::Esc => return,
            KeyCode::Down | KeyCode::Char('j') => t.sel = (t.sel + 1).min(n.saturating_sub(1)),
            KeyCode::Up | KeyCode::Char('k') => t.sel = t.sel.saturating_sub(1),
            KeyCode::PageDown => t.sel = (t.sel + 10).min(n.saturating_sub(1)),
            KeyCode::PageUp => t.sel = t.sel.saturating_sub(10),
            KeyCode::Home => t.sel = 0,
            KeyCode::End => t.sel = n.saturating_sub(1),
            KeyCode::Right | KeyCode::Char('l') => {
                if let Some((id, _)) = cur {
                    if t.has_kids(id) && !t.open(id) {
                        t.toggle(id);
                    } else if t.sel + 1 < n {
                        t.sel += 1;
                    }
                }
            }
            KeyCode::Left | KeyCode::Char('h') => {
                if let Some((id, parent)) = cur {
                    if t.has_kids(id) && t.open(id) && t.filter.is_empty() {
                        t.toggle(id);
                    } else if let Some(p) = parent.and_then(|p| vis.iter().position(|&i| t.nodes[i].id == p)) {
                        t.sel = p;
                    }
                }
            }
            KeyCode::Char(' ') => {
                if let Some((id, _)) = cur {
                    t.toggle(id);
                }
            }
            KeyCode::Char('*') => {
                let all = t.expanded.is_empty();
                t.expand_all(all);
            }
            KeyCode::Char('/') => t.filtering = true,
            KeyCode::Char('a') => {
                self.filters.project = None;
                return self.refilter();
            }
            KeyCode::Enter => {
                self.modal = Modal::Tree(t);
                return self.tree_choose();
            }
            _ => {}
        }
        let n = t.visible().len();
        t.sel = t.sel.min(n.saturating_sub(1));
        self.modal = Modal::Tree(t);
    }

    fn submit_pick(&mut self, p: Pick, idx: usize) {
        let Some((label, val)) = p.items.get(idx).cloned() else { return };
        match p.kind {
            PickKind::Query => {
                let mut it = val.split('|');
                let id = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                let proj = it.next().and_then(|x| x.parse().ok());
                self.filters.query = Some((id, label.split("  (").next().unwrap_or("").to_string(), proj));
                self.filters.search = None;
                self.refilter();
            }
            PickKind::StatusFilter => {
                self.filters.status = val;
                self.refilter();
            }
            PickKind::Sort => {
                self.filters.sort = val.split_once(':').map(|(f, d)| (f.to_string(), d == "desc"));
                self.refilter();
            }
            PickKind::Group => {
                self.filters.group = (!val.is_empty()).then_some(val);
                self.issues.collapsed.clear();
                self.refilter();
            }
            PickKind::Status => {
                self.write_issue(json!({"status_id": val.parse::<i64>().unwrap_or(0)}), &format!("status → {label}"));
            }
            PickKind::Priority => {
                self.write_issue(json!({"priority_id": val.parse::<i64>().unwrap_or(0)}), &format!("priority → {label}"));
            }
            PickKind::Assignee => {
                let v = val.parse::<i64>().map(Value::from).unwrap_or(Value::String(String::new()));
                self.write_issue(json!({"assigned_to_id": v}), &format!("assignee → {label}"));
            }
            PickKind::Agent => {
                if let Some(k) = val.strip_prefix("new:") {
                    self.open_ctx(Target::New(k.to_string()));
                } else if let Some(pane) = val.strip_prefix("pane:")
                    && let Some(l) = self.live.iter().find(|l| l.pane == pane).cloned() {
                        self.open_ctx(Target::Existing(l));
                    }
            }
            PickKind::Relink(id) => {
                if let (Some(l), Some(st)) = (self.live.iter().find(|l| l.pane == val).cloned(), &self.store) {
                    st.relink(id, &l.agent, l.session.as_deref(), &l.pane);
                    self.ok("Relinked");
                }
            }
            PickKind::ScopeSource(mut c) => {
                match val.as_str() {
                    "saved" => return self.login_as(c),
                    "auto" => {
                        c.scopes.clear();
                        return self.login_as(c);
                    }
                    "page" => {
                        c.passive = true;
                        return self.login_as(c);
                    }
                    _ => {}
                }
                self.modal = Modal::Form(Form {
                    title: "Scopes of the application".into(),
                    help: "Permission names ticked in the application, separated by spaces, e.g. view_issues edit_issues. All of them must be ticked there. Enter = log in, Esc = cancel.".into(),
                    fields: vec![Field::text("Scopes", "")],
                    sel: 0,
                    kind: FormKind::Scopes(c),
                });
            }
            PickKind::DeleteConn(name) => {
                if self.connecting == name {
                    self.jobs.cancel(Slot::Connect);
                }
                if val == "y" {
                    for k in ["tokens", "api_key", "client_secret"] {
                        cfg::secret_del(&name, k);
                    }
                    let synced = self.cfg.sync();
                    self.cfg.connections.retain(|c| c.name != name);
                    if self.cfg.active == name {
                        self.cfg.active.clear();
                        self.disconnect();
                    }
                    if let Err(e) = synced.and_then(|_| self.cfg.save()) {
                        return self.fail(e);
                    }
                    self.refresh_creds();
                    self.checker.forget(&name);
                    self.conn_sel = 0;
                    self.ok(format!("Deleted {name}"));
                }
            }
            PickKind::Scope => {
                if val == "-" {
                    self.filters.scope = None;
                } else {
                    let mut it = val.splitn(3, '\x1f');
                    let idx: usize = it.next().and_then(|x| x.parse().ok()).unwrap_or(usize::MAX);
                    let (value, label) = (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").to_string());
                    if let Some(decl) = self.ui_scopes.get(idx).cloned() {
                        self.filters.scope = Some(ScopeSel { decl, value, label });
                        self.filters.query = None;
                    }
                }
                if self.view == View::Screens {
                    self.issues.offset = 0;
                    self.issues.sel = 0;
                    self.load_issues();
                    if self.filters.scope.is_some() {
                        self.reload_screen();
                    } else {
                        self.scr = None;
                        self.view = View::Issues;
                    }
                } else {
                    self.refilter();
                }
            }
            PickKind::Screen => {
                if let Ok(i) = val.parse() {
                    self.open_screen(i);
                }
            }
            PickKind::MoveColumn(id) => {
                // A reload may have landed since the list opened: find both again.
                let card = self.board().and_then(|b| find_card(b, id));
                let to = self.board().and_then(|b| b.columns.iter().position(|c| c.value == val));
                let (Some((c, r)), Some(to)) = (card, to) else {
                    return self.fail(format!("The board changed, #{id} was not moved"));
                };
                if let Some(s) = self.scr.as_mut() {
                    (s.col, s.row) = (c, r);
                }
                if to != c {
                    self.begin_move_column(to);
                }
            }
            PickKind::MoveScope(id) => {
                let mut it = val.splitn(2, '\x1f');
                let (value, name) = (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").to_string());
                let command = self.scr.as_ref().and_then(|s| s.scope.as_ref().and_then(|x| x.decl.mv.clone()));
                if let Some(command) = command {
                    self.run_move(MoveReq { command, id, value, order: None, what: format!("#{id} → {name}") }, false);
                }
            }
            PickKind::CardAssignee(id) => self.assign_card(id, &val, &label),
            PickKind::Attachment => {
                let mut v = val.splitn(3, '\n');
                let id = v.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                let size = v.next().and_then(|x| x.parse().ok());
                let name = safe_name(v.next().unwrap_or(""), id);
                let home = std::env::var("HOME").unwrap_or_default();
                self.modal = Modal::Form(Form { title: "Download attachment".into(), help: "Choose where to save it. Existing files are never overwritten.".into(), fields: vec![Field::text("Save to", &format!("{home}/Downloads/{name}"))], sel: 0, kind: FormKind::Download { name, id, size } });
            }
        }
    }

    // ---------- extension screens, scopes and moves (ADR-0016) ----------

    fn pick_scope(&mut self) {
        if self.ui_scopes.is_empty() || self.client.is_none() {
            return;
        }
        let Some((pid, _)) = self.filters.project.clone() else {
            return self.fail("Pick a project first (P): a Scope belongs to a project");
        };
        let (conn, decls) = (self.cfg.active.clone(), self.ui_scopes.clone());
        self.pick_later(
            "Loading choices…",
            move |_| {
                let mut items = vec![("(no scope)".to_string(), "-".to_string())];
                let mut err = None;
                for (i, d) in decls.iter().enumerate() {
                    match screens::call(&d.list_command, json!({"project": pid.to_string()}), false, &conn) {
                        Ok(v) => {
                            for c in screens::parse_choices(&v) {
                                let hint = if c.hint.is_empty() { String::new() } else { format!("  ({})", c.hint) };
                                items.push((format!("{}: {}{hint}", d.title, c.label), format!("{i}\x1f{}\x1f{}", c.value, c.label)));
                            }
                        }
                        Err(e) => err = Some(e),
                    }
                }
                (items, err)
            },
            |app, (items, err)| {
                if let (1, Some(e)) = (items.len(), err) {
                    return app.fail(format!("Scope choices: {e}"));
                }
                app.modal = Modal::Pick(Pick::new("Scope", items, PickKind::Scope));
            },
        );
    }

    /// Screens are offered once there is a Project and, when extensions declare Scopes, a chosen Scope.
    pub fn screens_ready(&self) -> bool {
        !self.ui_screens.is_empty() && self.filters.project.is_some() && (self.ui_scopes.is_empty() || self.filters.scope.is_some())
    }

    fn pick_screen(&mut self) {
        if self.ui_screens.is_empty() || self.client.is_none() {
            return;
        }
        if self.filters.project.is_none() {
            return self.fail("Pick a project first (P)");
        }
        if self.filters.scope.is_none() && !self.ui_scopes.is_empty() {
            return self.fail("Pick a Scope first (S): a Screen shows one of its choices");
        }
        if self.ui_screens.len() == 1 {
            return self.open_screen(0);
        }
        let items = self.ui_screens.iter().enumerate().map(|(i, d)| (d.title.clone(), i.to_string())).collect();
        self.modal = Modal::Pick(Pick::new("Screens", items, PickKind::Screen));
    }

    fn open_screen(&mut self, idx: usize) {
        let Some(decl) = self.ui_screens.get(idx).cloned() else { return };
        let Some(project) = self.filters.project.clone() else { return };
        let scope = self.filters.scope.clone();
        let (folded, wide) = match self.scr.take() {
            Some(s) if s.decl == decl => (s.folded, s.wide),
            _ => Default::default(),
        };
        self.card_drag = None;
        self.scr = Some(ScreenState { decl, idx, project, scope, data: None, err: None, rx: None, started: Instant::now(), col: 0, row: 0, top: Cell::new(0), left: Cell::new(0), folded, wide, drawn: Default::default() });
        self.view = View::Screens;
        self.reload_screen();
    }

    fn reload_screen(&mut self) {
        let conn = self.cfg.active.clone();
        let scope = self.filters.scope.clone();
        if let Some(s) = self.scr.as_mut() {
            if scope.is_some() {
                s.scope = scope;
            }
            s.err = None;
            s.data = None; // never keep drawing the previous sprint's cards while the new ones load
            self.card_drag = None;
            s.started = Instant::now();
            s.rx = Some(screens::spawn_load(s.decl.clone(), s.project.0, s.scope.as_ref().map(|x| x.value.clone()).unwrap_or_default(), conn));
        }
    }

    /// Loads the same Screen again and keeps what is drawn until the answer arrives.
    fn refresh_screen(&mut self) {
        let conn = self.cfg.active.clone();
        if let Some(s) = self.scr.as_mut() {
            s.started = Instant::now();
            s.rx = Some(screens::spawn_load(s.decl.clone(), s.project.0, s.scope.as_ref().map(|x| x.value.clone()).unwrap_or_default(), conn));
        }
    }

    /// Applies a finished load; true when something changed on screen.
    fn poll_screen(&mut self) -> bool {
        let selected = self.card().map(|c| c.0.id);
        let Some(s) = self.scr.as_mut() else { return false };
        let Some(rx) = &s.rx else { return false };
        match rx.try_recv() {
            Ok(r) => {
                s.rx = None;
                match r {
                    Ok(d) => {
                        s.err = None;
                        if let Data::Board(b) = &d {
                            if let Some((c, r)) = selected.and_then(|id| find_card(b, id)) {
                                (s.col, s.row) = (c, r);
                            }
                            s.col = s.col.min(b.columns.len().saturating_sub(1));
                            if b.columns.get(s.col).is_none_or(|c| c.items.is_empty())
                                && let Some(first) = b.columns.iter().position(|c| !c.items.is_empty())
                            {
                                s.col = first;
                            }
                            s.row = s.row.min(b.columns.get(s.col).map_or(0, |c| c.items.len().saturating_sub(1)));
                        }
                        s.data = Some(d);
                    }
                    Err(e) => s.err = Some(e),
                }
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true, // keeps the elapsed seconds moving
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                s.rx = None;
                s.err = Some("the loader stopped without an answer".into());
                true
            }
        }
    }

    pub fn board(&self) -> Option<&screens::Board> {
        match self.scr.as_ref()?.data.as_ref()? {
            Data::Board(b) => Some(b),
            _ => None,
        }
    }

    pub fn card(&self) -> Option<(&screens::Item, usize)> {
        let s = self.scr.as_ref()?;
        let b = self.board()?;
        Some((b.columns.get(s.col)?.items.get(s.row)?, s.col))
    }

    fn card_open(&mut self) {
        if let Some(id) = self.card().map(|c| c.0.id) {
            self.open_issue(id, false);
        }
    }

    fn select_column(&mut self, c: usize) {
        let n = self.board().map_or(0, |b| b.columns.len());
        let len = self.board().and_then(|b| b.columns.get(c)).map_or(0, |x| x.items.len());
        if let Some(s) = self.scr.as_mut()
            && c < n
        {
            s.col = c;
            s.row = s.row.min(len.saturating_sub(1));
        }
    }

    fn move_row(&mut self, d: i32) {
        let len = self.scr.as_ref().and_then(|s| self.board().and_then(|b| b.columns.get(s.col))).map_or(0, |c| c.items.len());
        if let Some(s) = self.scr.as_mut() {
            s.row = (s.row as i32 + d).clamp(0, len.saturating_sub(1) as i32) as usize;
        }
    }

    fn key_screens(&mut self, k: KeyEvent) {
        if self.scr.is_none() {
            self.view = View::Issues;
            return;
        }
        let ncols = self.board().map_or(0, |b| b.columns.len());
        let cur = self.scr.as_ref().map_or(0, |s| s.col);
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.scr = None; // drops the receiver: a load still running is abandoned
                self.view = View::Issues;
            }
            KeyCode::Tab | KeyCode::BackTab => {
                let n = self.ui_screens.len();
                let cur_i = self.scr.as_ref().map_or(0, |s| s.idx);
                let next = if k.code == KeyCode::Tab { (cur_i + 1) % n } else { (cur_i + n - 1) % n };
                self.open_screen(next);
            }
            KeyCode::Char('r') => self.reload_screen(),
            KeyCode::Down | KeyCode::Char('j') => self.move_row(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_row(-1),
            KeyCode::Char('a') => self.assign_menu(),
            KeyCode::Char('J') => self.shift_card(1),
            KeyCode::Char('K') => self.shift_card(-1),
            KeyCode::Char('y') => self.copy_card(),
            KeyCode::Char('z') if ncols > 0 => self.toggle_fold(cur),
            KeyCode::Char('w') if ncols > 0 => self.toggle_wide(cur),
            KeyCode::Left | KeyCode::Char('h') if cur > 0 => self.select_column(cur - 1),
            KeyCode::Right | KeyCode::Char('l') if cur + 1 < ncols => self.select_column(cur + 1),
            KeyCode::Enter => self.card_open(),
            KeyCode::Char('m') => self.pick_move_column(),
            KeyCode::Char('s') => self.pick_move_scope(),
            KeyCode::Char('S') => self.pick_scope(),
            _ => {
                self.global(k);
            }
        }
    }

    fn pick_move_column(&mut self) {
        let Some(s) = self.scr.as_ref() else { return };
        if s.decl.mv.is_none() {
            return self.fail("This screen declares no move");
        }
        let Some((item, from)) = self.card() else {
            return self.fail("No card selected");
        };
        let Some(b) = self.board() else { return };
        let items = b.columns.iter().enumerate().filter(|(i, _)| *i != from).map(|(_, c)| (c.title.clone(), c.value.clone())).collect();
        let title = format!("Move #{} to column", item.id);
        self.modal = Modal::Pick(Pick::new(title, items, PickKind::MoveColumn(item.id)));
    }

    fn begin_move_column(&mut self, to: usize) {
        self.move_to(to, None);
    }

    /// The selected card to column `to`; with `at`, to that place among the column's other cards, and the order is sent.
    fn move_to(&mut self, to: usize, at: Option<usize>) {
        let Some(s) = self.scr.as_ref() else { return };
        let Some(command) = s.decl.mv.clone() else {
            return self.fail("This screen declares no move");
        };
        let (Some((item, from)), Some(b)) = (self.card(), self.board()) else { return };
        let (Some(a), Some(z)) = (b.columns.get(from), b.columns.get(to)) else { return };
        let order = at.map(|at| {
            let mut ids: Vec<i64> = z.items.iter().map(|i| i.id).filter(|&i| i != item.id).collect();
            ids.insert(at.min(ids.len()), item.id);
            ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
        });
        let what = if from == to { format!("#{} within {}", item.id, a.title) } else { format!("#{}: {} → {}", item.id, a.title, z.title) };
        let req = MoveReq { command, id: item.id, value: z.value.clone(), order, what };
        self.run_move(req, true);
    }

    fn pick_move_scope(&mut self) {
        let Some(s) = self.scr.as_ref() else { return };
        let Some(sc) = s.scope.as_ref().filter(|x| x.decl.mv.is_some()) else {
            return self.fail("This screen has no scope to move cards between");
        };
        let Some((item, _)) = self.card() else {
            return self.fail("No card selected");
        };
        let (id, pid, list, current) = (item.id, s.project.0, sc.decl.list_command.clone(), sc.value.clone());
        let conn = self.cfg.active.clone();
        self.pick_later(
            "Loading choices…",
            move |_| screens::call(&list, json!({"project": pid.to_string()}), false, &conn),
            move |app, r| match r {
                Ok(v) => {
                    let items: Vec<(String, String)> = screens::parse_choices(&v).into_iter().filter(|c| c.value != current).map(|c| (c.label.clone(), format!("{}\x1f{}", c.value, c.label))).collect();
                    if items.is_empty() {
                        return app.fail("No other choice to move to");
                    }
                    app.modal = Modal::Pick(Pick::new(format!("Move #{id} to"), items, PickKind::MoveScope(id)));
                }
                Err(e) => app.fail(format!("Scope choices: {e}")),
            },
        );
    }

    /// One write, never retried. A verified answer is the Server's copy, so the card is put where it says; the board and
    /// the list are reloaded behind it.
    fn run_move(&mut self, req: MoveReq, column: bool) {
        self.busy(&format!("Moving {}…", req.what));
        let mut args = json!({"id": req.id, "value": req.value});
        if let Some(o) = &req.order {
            args["order"] = json!(o);
        }
        let r = screens::call(&req.command, args, true, &self.cfg.active.clone());
        self.busy = None;
        if matches!(&r, Ok(v) if v["verified"] == json!(true)) {
            let at = req.order.as_ref().and_then(|o| o.split(',').position(|i| i == req.id.to_string()));
            self.place_card(req.id, column.then_some(req.value.as_str()), at);
        }
        self.refresh_screen();
        self.load_issues();
        match r {
            Ok(v) if v["verified"] == json!(true) => self.ok(format!("Moved {}", req.what)),
            Ok(v) if v["mismatched"] == json!(["position"]) => self.fail(format!("Order not saved: {}", req.what)),
            Ok(_) => self.fail(format!("Not moved: {} (the Server shows something else; the workflow may not allow it)", req.what)),
            Err(e) => self.fail(format!("Move failed, check the reloaded board: {e}")),
        }
    }

    /// Puts a card into the column with this value, or takes it off the board (`None`: it left the Scope).
    fn place_card(&mut self, id: i64, to: Option<&str>, at: Option<usize>) {
        let Some(s) = self.scr.as_mut() else { return };
        let Some(Data::Board(b)) = s.data.as_mut() else { return };
        let Some((c, r)) = find_card(b, id) else { return };
        let item = b.columns[c].items.remove(r);
        if let Some(z) = to.and_then(|v| b.columns.iter().position(|x| x.value == v)) {
            let at = at.unwrap_or(usize::MAX).min(b.columns[z].items.len());
            b.columns[z].items.insert(at, item);
            (s.col, s.row) = (z, at);
        } else {
            s.row = s.row.min(b.columns[s.col].items.len().saturating_sub(1));
        }
    }

    /// True when the event belonged to a card or a column border being dragged.
    fn drag_board(&mut self, m: &MouseEvent) -> bool {
        if let Some((l, r)) = self.col_drag {
            match m.kind {
                MouseEventKind::Drag(MouseButton::Left) => self.resize_columns(l, r, m.column),
                MouseEventKind::Up(MouseButton::Left) => {
                    self.col_drag = None;
                    self.save_cfg();
                }
                _ => self.col_drag = None,
            }
            return true;
        }
        let Some(mut d) = self.card_drag else { return false };
        match m.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                d.at = (m.column, m.row);
                d.moved |= d.at != d.from;
                self.card_drag = Some(d);
                true
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.card_drag = None;
                if d.moved && self.view == View::Screens && matches!(self.modal, Modal::None) {
                    self.drop_card(d.id, m.column, m.row);
                }
                true
            }
            _ => false,
        }
    }

    /// The column drawn at screen column `x`.
    pub fn column_at(&self, x: u16) -> Option<usize> {
        self.drawn_at(x).map(|d| d.col)
    }

    fn drawn_at(&self, x: u16) -> Option<Drawn> {
        self.scr.as_ref()?.drawn.borrow().iter().find(|d| x >= d.x && x < d.x + d.width).copied()
    }

    /// Where a card let go at this point would go: (column, index among its cards, the held one included). The upper
    /// half of a card means before it, the lower half after it.
    pub fn drop_slot(&self, x: u16, y: u16) -> Option<(usize, usize)> {
        let d = self.drawn_at(x)?;
        let len = self.board()?.columns.get(d.col)?.items.len();
        let per = crate::screens_ui::CARD_H + 1;
        let below = y.saturating_sub(d.y);
        Some((d.col, (d.first + usize::from((below + per - crate::screens_ui::CARD_H / 2) / per)).min(len)))
    }

    fn drop_card(&mut self, id: i64, x: u16, y: u16) {
        let Some((from, row)) = self.board().and_then(|b| find_card(b, id)) else { return };
        let Some((to, mut at)) = self.drop_slot(x, y) else { return };
        if let Some(s) = self.scr.as_mut() {
            (s.col, s.row) = (from, row);
        }
        if !self.scr.as_ref().is_some_and(|s| s.decl.ordered) {
            if to != from {
                self.begin_move_column(to);
            }
            return;
        }
        if to == from {
            // The held card leaves its place before it is put back.
            at -= usize::from(at > row);
            if at == row {
                return;
            }
        }
        self.move_to(to, Some(at));
    }

    /// J/K: the selected card one place down or up in its column.
    fn shift_card(&mut self, d: isize) {
        if !self.scr.as_ref().is_some_and(|s| s.decl.ordered) {
            return self.fail("This board keeps no card order");
        }
        let Some((_, c)) = self.card() else {
            return self.fail("No card selected");
        };
        let row = self.scr.as_ref().map_or(0, |s| s.row);
        let len = self.board().map_or(0, |b| b.columns[c].items.len());
        if let Some(at) = row.checked_add_signed(d).filter(|&at| at < len) {
            self.move_to(c, Some(at));
        }
    }

    fn column_width_key(&self, c: usize) -> Option<String> {
        Some(format!("{}/{}", self.cfg.active, self.board()?.columns.get(c)?.value))
    }

    /// Moves the border between two drawn columns to screen column `x`.
    fn resize_columns(&mut self, l: usize, r: usize, x: u16) {
        let Some(s) = self.scr.as_mut() else { return };
        s.wide = None;
        let drawn = s.drawn.borrow().clone();
        let find = |c| drawn.iter().find(|d| d.col == c).copied();
        let (Some(a), Some(z)) = (find(l), find(r)) else { return };
        let both = a.width + z.width;
        if both < 2 * crate::screens_ui::MIN_DRAG {
            return;
        }
        let left = (x.saturating_sub(a.x) + 1).clamp(crate::screens_ui::MIN_DRAG, both - crate::screens_ui::MIN_DRAG);
        // Every column on screen gets its drawn width, so only the two sides of this border move.
        let folded: Vec<usize> = self.board().map_or(vec![], |b| self.scr.as_ref().map_or(vec![], |s| (0..b.columns.len()).filter(|&i| s.is_folded(&b.columns[i])).collect()));
        for Drawn { col: c, width: w, .. } in drawn {
            let w = if c == l { left } else if c == r { both - left } else { w };
            if !folded.contains(&c)
                && let Some(k) = self.column_width_key(c)
            {
                self.cfg.board_widths.insert(k, w);
            }
        }
    }

    fn toggle_fold(&mut self, c: usize) {
        let Some(col) = self.board().and_then(|b| b.columns.get(c)).cloned() else { return };
        if let Some(s) = self.scr.as_mut() {
            let folded = !s.is_folded(&col);
            s.folded.insert(col.value.clone(), folded);
            if folded && s.wide.as_ref() == Some(&col.value) {
                s.wide = None;
            }
        }
        self.select_column(c);
    }

    fn toggle_wide(&mut self, c: usize) {
        let Some(col) = self.board().and_then(|b| b.columns.get(c)).cloned() else { return };
        if let Some(s) = self.scr.as_mut() {
            s.folded.insert(col.value.clone(), false);
            s.wide = (s.wide.as_ref() != Some(&col.value)).then_some(col.value);
        }
    }

    fn open_card_menu(&mut self, c: usize, r: usize, at: (u16, u16)) {
        if let Some(s) = self.scr.as_mut() {
            (s.col, s.row) = (c, r);
        }
        let Some(s) = self.scr.as_ref() else { return };
        let Some((item, _)) = self.card() else { return };
        let mut items = vec![("Open issue", KeyCode::Enter)];
        if s.decl.mv.is_some() {
            items.push(("Move to status…", KeyCode::Char('m')));
        }
        if s.scope.as_ref().is_some_and(|x| x.decl.mv.is_some()) {
            items.push(("Move to scope…", KeyCode::Char('s')));
        }
        items.push(("Assign to…", KeyCode::Char('a')));
        items.push(("Copy #id subject", KeyCode::Char('y')));
        if self.herdr {
            items.push(("Work with agent", KeyCode::Char('g')));
        }
        self.modal = Modal::CardMenu(CardMenu { id: item.id, at, sel: 0, items });
    }

    fn menu_choose(&mut self, i: usize) {
        let Modal::CardMenu(menu) = std::mem::replace(&mut self.modal, Modal::None) else { return };
        let Some(&(_, code)) = menu.items.get(i) else { return };
        // A background reload may have moved the card since the menu opened.
        let Some((c, r)) = self.board().and_then(|b| find_card(b, menu.id)) else {
            return self.fail(format!("#{} is no longer on the board", menu.id));
        };
        if let Some(s) = self.scr.as_mut() {
            (s.col, s.row) = (c, r);
        }
        if code == KeyCode::Char('g') {
            self.card_open();
            if self.detail.as_ref().is_none_or(|d| d.id != menu.id) {
                return self.ok(format!("Opening #{}: press g when it is loaded", menu.id));
            }
            return self.pick_agent();
        }
        self.key_screens(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn copy_card(&mut self) {
        let Some(line) = self.card().map(|(c, _)| format!("#{} {}", c.id, c.title)) else { return };
        match agent::copy(&line) {
            Ok(()) => self.ok(format!("Copied {line}")),
            Err(e) => self.fail(format!("Cannot copy: {e}")),
        }
    }

    fn assign_menu(&mut self) {
        let Some(id) = self.card().map(|c| c.0.id) else {
            return self.fail("No card selected");
        };
        // The card's own Project: a shared Scope holds Issues of several.
        self.pick_later(
            "Loading assignable users…",
            move |c| {
                let pid = c.get(&format!("/issues/{id}.json"), &[]).map_err(|e| e.to_string())?["issue"]["project"]["id"].as_i64().unwrap_or(0);
                all_pages(c, &format!("/projects/{pid}/memberships.json"), "memberships").map_err(|e| e.to_string())
            },
            move |app, r| match r {
                Ok(all) => app.modal = Modal::Pick(Pick::new(format!("Assign #{id} to"), member_items(all), PickKind::CardAssignee(id))),
                Err(e) => app.fail(format!("Cannot load project members: {e}")),
            },
        );
    }

    fn assign_card(&mut self, id: i64, val: &str, label: &str) {
        let v = val.parse::<i64>().map(Value::from).unwrap_or(Value::String(String::new()));
        self.busy(&format!("Assigning #{id}…"));
        let put = self.client.as_ref().map(|c| c.put(&format!("/issues/{id}.json"), json!({"issue": {"assigned_to_id": v}})));
        let now = self.client.as_ref().and_then(|c| c.get(&format!("/issues/{id}.json"), &[]).ok());
        self.busy = None;
        self.refresh_screen();
        self.load_issues();
        match put {
            Some(Ok(_)) if now.is_some_and(|n| n["issue"]["assigned_to"]["id"].as_i64() == val.parse().ok()) => self.ok(format!("#{id}: assignee → {label}")),
            Some(Ok(_)) => self.fail(format!("#{id}: assignee not verified, see the reloaded board")),
            Some(Err(e)) => self.fail(format!("#{id}: {e}")),
            None => {}
        }
    }

    fn submit_editor(&mut self, e: Editor) {
        if e.buf.trim().is_empty() {
            return self.fail("Empty text, nothing to send");
        }
        match e.kind {
            EdKind::Note => {
                self.draft_note = e.buf.clone();
                if self.write_issue(json!({"notes": e.buf}), "note") {
                    self.draft_note.clear();
                }
            }
        }
    }
}

fn member_items(all: Vec<Value>) -> Vec<(String, String)> {
    let mut items = vec![("(unassigned)".to_string(), String::new())];
    for x in all {
        let u = if x["user"].is_null() { &x["group"] } else { &x["user"] };
        let (n, id) = (s(&u["name"]), u["id"].to_string());
        if !items.iter().any(|i| i.1 == id) && !n.is_empty() {
            items.push((if x["user"].is_null() { format!("{n} (group)") } else { n }, id));
        }
    }
    items
}

/// (column, row) of an Issue on a Board.
pub fn find_card(b: &screens::Board, id: i64) -> Option<(usize, usize)> {
    b.columns.iter().enumerate().find_map(|(c, col)| col.items.iter().position(|i| i.id == id).map(|r| (c, r)))
}

fn live_for(a: &Assoc, live: &[Live]) -> Option<Live> {
    match &a.session_id {
        Some(sid) => live.iter().find(|l| l.session.as_deref() == Some(sid)).cloned(),
        None => live.iter().find(|l| l.pane == a.pane_id && l.agent == a.agent).cloned(),
    }
}

pub fn live_label(l: &Live) -> String {
    format!("{} [{}] {} · {} · {}", l.agent, l.status, l.pane, l.title.chars().take(40).collect::<String>(), l.cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_connection_form_walks_only_the_fields_of_the_chosen_auth() {
        let form = |auth: &str, redirect: &str, sel, advanced| {
            let mut fields: Vec<Field> = (0..10).map(|_| Field::text("", "")).collect();
            fields[2].val = auth.into();
            fields[6].val = redirect.into();
            fields[8].val = "4000".into();
            Form { title: String::new(), help: String::new(), fields, sel, kind: FormKind::NewConn { advanced, edit: None } }
        };
        let walk = |auth, redirect, adv| (0..10).filter(|&i| form(auth, redirect, 0, adv).shown(i)).collect::<Vec<_>>();
        assert_eq!(walk(AUTH_KEY, LOOPBACK, true), [0, 1, 2, 3]);
        assert_eq!(walk(AUTH_OAUTH, LOOPBACK, false), [0, 1, 2, 4, 5, 6]);
        assert_eq!(walk(AUTH_OAUTH, LOOPBACK, true), [0, 1, 2, 4, 5, 6, 7, 8, 9]);
        assert_eq!(walk(AUTH_OAUTH, OOB, true), [0, 1, 2, 4, 5, 6, 7, 9], "no callback port out of band");
        // from the last shown field the next one is the first: Enter submits there
        assert_eq!((form(AUTH_KEY, LOOPBACK, 3, false).step(1), form(AUTH_OAUTH, LOOPBACK, 6, false).step(1), form(AUTH_OAUTH, LOOPBACK, 6, true).step(1)), (0, 0, 7));
        assert_eq!(form(AUTH_OAUTH, LOOPBACK, 0, false).redirect_uri().as_deref(), Some("http://127.0.0.1:4000/callback"));
        assert_eq!(form(AUTH_OAUTH, OOB, 0, false).redirect_uri().as_deref(), Some(cfg::OOB_REDIRECT));
        assert_eq!(form(AUTH_KEY, LOOPBACK, 0, false).redirect_uri(), None);
    }

    #[test]
    fn a_secret_follows_only_the_same_origin() {
        assert!(same_origin("https://r.example", "https://r.example:443/redmine"));
        for other in ["http://r.example", "https://r.example:8443", "https://www.r.example", "nonsense"] {
            assert!(!same_origin("https://r.example", other), "{other}");
        }
    }

    #[test]
    fn a_choice_field_goes_round_its_values() {
        let mut f = Field::choice("Authentication", &[AUTH_OAUTH, AUTH_KEY]);
        assert_eq!(f.val, AUTH_OAUTH);
        f.turn(-1);
        assert_eq!(f.val, AUTH_KEY);
        f.turn(1);
        assert_eq!(f.val, AUTH_OAUTH);
    }

    #[test]
    fn a_reset_is_offered_only_when_it_changes_something() {
        let clear = Filters { mine: false, ..Filters::default() };
        assert!(!clear.any());
        assert!(Filters::default().any(), "mine is on by default");
        assert!(Filters { status: "*".into(), ..clear.clone() }.any() && Filters { group: Some("status".into()), ..clear }.any());
    }

    fn filters(search: Option<&str>) -> Filters {
        Filters { search: search.map(String::from), ..Filters::default() }
    }

    #[test]
    fn section_keys_stop_before_agents_outside_herdr() {
        assert_eq!([section_key('1', true), section_key('2', true), section_key('3', true)], [Some(0), Some(1), Some(2)]);
        assert_eq!([section_key('1', false), section_key('2', false), section_key('3', false)], [Some(0), Some(1), None]);
        assert_eq!(section_key('4', true), None);
    }

    fn has(q: &[(String, String)], k: &str, v: &str) -> bool {
        q.iter().any(|(a, b)| a == k && b == v)
    }

    #[test]
    fn text_search_is_a_subject_filter_with_status_and_mine() {
        let q = issue_params(&filters(Some("printer")), "id".into());
        assert!(has(&q, "f[]", "subject") && has(&q, "op[subject]", "~") && has(&q, "v[subject][]", "printer"));
        assert!(has(&q, "op[status_id]", "o") && has(&q, "v[assigned_to_id][]", "me") && has(&q, "sort", "id"));
        assert!(!q.iter().any(|(k, _)| k == "status_id"));
    }

    #[test]
    fn number_search_overrides_filters_and_without_search_short_params_stay() {
        let q = issue_params(&filters(Some("#12")), "id".into());
        assert!(has(&q, "issue_id", "12") && has(&q, "status_id", "*") && !q.iter().any(|(k, _)| k == "f[]"));
        let q = issue_params(&filters(None), "id".into());
        assert!(has(&q, "status_id", "open") && has(&q, "assigned_to_id", "me"));
    }

    #[test]
    fn a_scope_is_an_f_filter_and_restates_status_and_mine() {
        let mut f = filters(None);
        f.project = Some((1, "alpha".into()));
        f.scope = Some(ScopeSel {
            decl: ScopeDecl { ext: "e".into(), name: "n".into(), title: "T".into(), list_command: "e.l".into(), filter: "agile_sprints".into(), mv: None },
            value: "4".into(),
            label: "Sprint 4".into(),
        });
        let q = issue_params(&f, "id".into());
        assert!(has(&q, "f[]", "agile_sprints") && has(&q, "op[agile_sprints]", "=") && has(&q, "v[agile_sprints][]", "4"));
        assert!(has(&q, "op[status_id]", "o") && has(&q, "v[assigned_to_id][]", "me") && has(&q, "project_id", "1"));
        assert!(!q.iter().any(|(k, _)| k == "status_id" || k == "assigned_to_id"));
    }

    #[test]
    fn search_drops_the_saved_query_param() {
        let mut f = filters(Some("x"));
        f.query = Some((7, "q".into(), None));
        assert!(!issue_params(&f, String::new()).iter().any(|(k, _)| k == "query_id"));
    }
}
