//! What goes over a private talk reaches the site through the port alone:
//! its code reads no table, no clock and no pen, waits for nothing and asks
//! no model but by a request (`super::port`).
//!
//! Read by name, so not seen: what a function of another file does by itself
//! without being handed the database (its own clock, her mind, a model asked
//! with the `how` it is given, a connection it gets elsewhere); what a macro
//! defined elsewhere does; and a type's method that is named by none of the
//! names below.

use std::collections::BTreeSet;
use std::path::Path;

use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};

use crate::scan::{attrs, test_only, words};

/// The files that decide, and what each calls in another of them, handing
/// on the database.
const FILES: &[(&str, &[&str])] = &[
    (
        "chat_remember/settle_raw.rs",
        &[
            "lines",
            "what_she_knows",
            "facts::shown_topics",
            "already::check_for_good",
            "stepped::gone_over",
        ],
    ),
    ("chat_remember/settle_raw/again.rs", &[]),
    ("chat_remember/settle_raw/known.rs", &[]),
    ("chat_remember/settle_raw/lines.rs", &[]),
    ("chat_remember/already.rs", &[]),
    ("asked.rs", &[]),
    ("memory_nodes/placing.rs", &["asked::to_leave_out_or_again"]),
    (
        "memory_nodes/facts.rs",
        &[
            "standing::after_settled",
            "stepped::settled",
        ],
    ),
    (
        "memory_nodes/standing.rs",
        &[
            "standing_batch::step_batch",
            "standing_batch::placement_on",
            "standing_batch::recall_candidates",
            "standing_batch::collect_nodes",
            "stepped::after_settled",
        ],
    ),
    ("memory_nodes/standing_batch.rs", &["write_rows"]),
];

/// A file that keeps what it looks at again in tables of its own, and only
/// asks for this: these functions of it alone.
const ONLY: (&str, &[&str]) = ("memory_nodes/take_back_check.rs", &["says", "takes_back"]);

/// Called from them with the database, and reading it themselves: no part
/// of going over a private talk that was read.
const NOT_OF_IT: &[(&str, &str, &str)] = &[
    (
        "memory_nodes/facts.rs",
        "group_facts::to_their_talk",
        "a group's",
    ),
    (
        "memory_nodes/facts.rs",
        "sorting::answer",
        "a stretch never read, sorted as her upkeep sorts",
    ),
    (
        "memory_nodes/standing.rs",
        "unbuilt::waiting",
        "her upkeep's, called by nothing",
    ),
];

/// Names that reach the site by themselves, wherever they are said. A
/// database is told by its type too, and only as `&DatabaseConnection`.
const REACHES: &[&str] = &[
    "asleep_now",
    "clock",
    "ConnectionTrait",
    "DatabaseTransaction",
    "DbConn",
    "elapsed",
    "execute_raw",
    "execute_unprepared",
    "interval",
    "json_raw",
    "local_now",
    "now_micros",
    "query_all_raw",
    "query_one_raw",
    "sleep",
    "sleep_until",
    "spawn",
    "Statement",
    "SystemTime",
    "think",
    "TransactionTrait",
    "utc_now",
    "Uuid",
    "write_with",
];

/// What asks a model, or notes it answered, called on how it is asked
/// (`call::Ask`, `call::Model`).
const ASKS: &[&str] = &["json", "judged", "look", "model", "say", "text"];

/// Known by their names alone: never brought in under another.
const BY_NAME: &[&str] = &["Ask", "DatabaseConnection", "pen"];

#[derive(Default)]
struct Reach<'a> {
    /// The functions of the file, and what it may hand the database on to.
    own: BTreeSet<String>,
    across: Vec<&'a str>,
    called: BTreeSet<String>,
    /// In what a request's `how` is made of.
    how: bool,
    /// Where a database's type may be said: brought in, or `db`'s.
    of_db: bool,
    wrong: Vec<String>,
}

impl Reach<'_> {
    fn said(&mut self, ident: &proc_macro2::Ident, what: &str) {
        self.wrong
            .push(format!("{}: {what}", ident.span().start().line));
    }

    /// Of a macro's words none may reach it, whatever it makes of them.
    fn tokens(&mut self, tokens: proc_macro2::TokenStream) {
        for token in tokens {
            match token {
                proc_macro2::TokenTree::Group(group) => self.tokens(group.stream()),
                proc_macro2::TokenTree::Ident(ident) => {
                    let name = ident.to_string();
                    if REACHES.contains(&name.as_str()) || ["db", "Instant"].contains(&&*name) {
                        self.said(&ident, &format!("{name} in a macro"));
                    }
                }
                _ => {}
            }
        }
    }

    /// In a macro's words that are no expressions (`select!`), what is asked
    /// of a model, her mind, a clock and a database, told by the words beside
    /// each.
    fn unread(&mut self, tokens: proc_macro2::TokenStream) {
        use proc_macro2::{Delimiter, TokenTree};
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        let mark = |at: Option<usize>, mark: char| {
            let token = at.and_then(|at| tokens.get(at));
            matches!(token, Some(TokenTree::Punct(punct)) if punct.as_char() == mark)
        };
        for (at, token) in tokens.iter().enumerate() {
            let ident = match token {
                TokenTree::Group(group) => {
                    self.unread(group.stream());
                    continue;
                }
                TokenTree::Ident(ident) => ident,
                _ => continue,
            };
            let before = at.checked_sub(1);
            let within = mark(Some(at + 1), ':') && mark(Some(at + 2), ':');
            let called = within
                || matches!(tokens.get(at + 1), Some(TokenTree::Group(group))
                    if group.delimiter() == Delimiter::Parenthesis);
            let what = match ident.to_string().as_str() {
                "DatabaseConnection" => "a database",
                "Ask" if within => "a model's ask",
                "pen" if within => "her mind",
                "now" | "today" if mark(before, ':') && mark(at.checked_sub(2), ':') => "a clock",
                name if called && mark(before, '.') && ASKS.contains(&name) => "a model asked",
                _ => continue,
            };
            self.said(ident, &format!("{what}, in a macro"));
        }
    }

    /// What a `use` brings in: a clock or her mind by its last word alone,
    /// or a name under another, would not be known where it is used.
    fn brought_in(&mut self, tree: &syn::UseTree, from: Option<&proc_macro2::Ident>) {
        let of_pen = from.is_some_and(|from| from == "pen");
        let alone = |ident: &proc_macro2::Ident| {
            ident == "now" || ident == "today" || (of_pen && ident != "self" && ident != "Thought")
        };
        match tree {
            syn::UseTree::Path(path) => self.brought_in(&path.tree, Some(&path.ident)),
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    self.brought_in(tree, from);
                }
            }
            syn::UseTree::Name(name) if alone(&name.ident) => {
                self.said(&name.ident, "brought in alone");
            }
            syn::UseTree::Rename(name) => {
                let of = from.filter(|_| name.ident == "self").unwrap_or(&name.ident);
                if alone(&name.ident) || BY_NAME.contains(&of.to_string().as_str()) {
                    self.said(&name.ident, "brought in under another name");
                }
            }
            syn::UseTree::Glob(_) if of_pen => {
                if let Some(from) = from {
                    self.said(from, "all of pen");
                }
            }
            _ => {}
        }
    }
}

impl<'ast> Visit<'ast> for Reach<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !test_only(attrs(item)) {
            visit::visit_item(self, item);
        }
    }
    fn visit_ident(&mut self, ident: &'ast proc_macro2::Ident) {
        let name = ident.to_string();
        if REACHES.contains(&name.as_str()) {
            self.said(ident, &name);
        }
        if name == "DatabaseConnection" && !self.of_db {
            self.said(ident, "a database not named db");
        }
    }
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.brought_in(&item.tree, None);
        let before = std::mem::replace(&mut self.of_db, true);
        visit::visit_item_use(self, item);
        self.of_db = before;
    }
    fn visit_item_type(&mut self, item: &'ast syn::ItemType) {
        if let syn::Type::Path(of) = &*item.ty
            && words(&of.path).last().is_some_and(|name| name == "Ask")
        {
            self.said(&item.ident, "Ask under another name");
        }
        visit::visit_item_type(self, item);
    }
    fn visit_pat_type(&mut self, typed: &'ast syn::PatType) {
        let of_db = matches!(&*typed.pat, syn::Pat::Ident(pat) if pat.ident == "db");
        let before = std::mem::replace(&mut self.of_db, of_db);
        visit::visit_pat_type(self, typed);
        self.of_db = before;
    }
    fn visit_field_value(&mut self, field: &'ast syn::FieldValue) {
        let how = matches!(&field.member, syn::Member::Named(name) if name == "how");
        let before = std::mem::replace(&mut self.how, how);
        visit::visit_field_value(self, field);
        self.how = before;
    }
    fn visit_local(&mut self, local: &'ast syn::Local) {
        let how = matches!(&local.pat, syn::Pat::Ident(pat) if pat.ident == "how");
        let before = std::mem::replace(&mut self.how, how);
        visit::visit_local(self, local);
        self.how = before;
    }
    fn visit_macro(&mut self, made: &'ast syn::Macro) {
        self.tokens(made.tokens.clone());
        match expressions(made) {
            Some(said) => said.iter().for_each(|said| self.visit_expr(said)),
            None => self.unread(made.tokens.clone()),
        }
    }
    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        let said = words(&path.path);
        let said: Vec<&str> = said.iter().map(String::as_str).collect();
        let what = match said[..] {
            ["db"] => Some("db, not through the port"),
            [.., "Ask", "new"] if self.how => None,
            [.., "Ask", _] => Some("a model's ask, not a request's how"),
            [.., "pen", _] => Some("her mind, not through the port"),
            [_, .., "now" | "today"] => Some("a clock, not through the port"),
            _ => None,
        };
        if let Some(what) = what {
            self.said(&path.path.segments[0].ident, what);
        }
        visit::visit_expr_path(self, path);
    }
    fn visit_expr_field(&mut self, field: &'ast syn::ExprField) {
        if let syn::Member::Named(name) = &field.member
            && name == "db"
        {
            self.said(name, "a db held");
        }
        visit::visit_expr_field(self, field);
    }
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        let name = call.method.to_string();
        if ASKS.contains(&name.as_str()) {
            self.said(&call.method, &format!(".{name}, not through the port"));
        }
        visit::visit_expr_method_call(self, call);
    }
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        let to = match &*call.func {
            syn::Expr::Path(path) => words(&path.path),
            _ => Vec::new(),
        };
        let named = to[to.len().saturating_sub(2)..].join("::");
        let passes = to == ["want"]
            || (to.len() == 1 && self.own.contains(&named))
            || self.across.contains(&named.as_str());
        if !passes {
            visit::visit_expr_call(self, call);
            return;
        }
        self.called.insert(named);
        self.visit_expr(&call.func);
        for arg in &call.args {
            // Handed on whole.
            if !matches!(arg, syn::Expr::Path(path) if words(&path.path) == ["db"]) {
                self.visit_expr(arg);
            }
        }
    }
}

/// What a macro is given, where that is expressions (`join!`, `info!`).
fn expressions(made: &syn::Macro) -> Option<Vec<syn::Expr>> {
    made.parse_body_with(Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated)
        .map(|said| said.into_iter().collect())
        .ok()
}

/// Where `code` reaches the site by itself, and what it handed the database
/// on to.
fn reaches(code: &str, across: Vec<&str>) -> (Vec<String>, BTreeSet<String>) {
    reaches_in(&syn::parse_file(code).unwrap(), across)
}

/// [`reaches`], in the functions `named` of `code` alone, each of which it
/// has.
fn reaches_only(code: &str, named: &[&str]) -> Vec<String> {
    let mut ast = syn::parse_file(code).unwrap();
    ast.items.retain(|item| {
        matches!(item, syn::Item::Fn(item) if named.contains(&item.sig.ident.to_string().as_str()))
    });
    assert_eq!(ast.items.len(), named.len(), "not all of {named:?}");
    reaches_in(&ast, Vec::new()).0
}

fn reaches_in(ast: &syn::File, across: Vec<&str>) -> (Vec<String>, BTreeSet<String>) {
    let own = ast.items.iter().filter_map(|item| match item {
        syn::Item::Fn(item) if !test_only(&item.attrs) => Some(item.sig.ident.to_string()),
        _ => None,
    });
    let mut reach = Reach {
        own: own.collect(),
        across,
        ..Reach::default()
    };
    reach.visit_file(ast);
    (reach.wrong, reach.called)
}

fn code_of(file: &str) -> String {
    let merope = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/services/agent/merope");
    std::fs::read_to_string(merope.join(file)).unwrap()
}

#[test]
fn going_over_a_talk_reaches_the_site_through_the_port_alone() {
    let mut wrong = Vec::new();
    let (file, named) = ONLY;
    let found = reaches_only(&code_of(file), named);
    wrong.extend(found.into_iter().map(|what| format!("{file}:{what}")));
    for (file, others) in FILES {
        let code = code_of(file);
        let beside = NOT_OF_IT.iter().filter(|(of, _, _)| of == file);
        let across: Vec<&str> = others
            .iter()
            .copied()
            .chain(beside.map(|(_, name, _)| *name))
            .collect();
        let (found, called) = reaches(&code, across.clone());
        wrong.extend(found.into_iter().map(|what| format!("{file}:{what}")));
        for name in across {
            if !called.contains(name) {
                wrong.push(format!("{file}: {name} is listed, and not called"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "not through the port:\n{}",
        wrong.join("\n")
    );
}

/// The scan sees each way around the port, and nothing in what goes by it.
#[test]
fn a_way_around_the_port_is_seen() {
    for around in [
        "async fn a(db: &Db) { unified::active_in(db, 7).await; }",
        "async fn a(db: &Db) { read::node(&db, 7).await; }",
        "async fn a(db: &Db) { db.query_all_raw(sql).await; }",
        "async fn a(db: &Db) { let other = db; }",
        "async fn a(db: &Db) { tokio::join!(read(db), b()); }",
        "fn a() -> At { super::super::clock::now() }",
        "use super::clock::now;",
        "fn a() { std::time::Instant::now(); }",
        "fn a(at: Instant) { at.elapsed(); }",
        "async fn a() { tokio::time::sleep(long).await; }",
        "async fn a() { Ask::new(Voice::Judge, 7, \"a\").json_raw(s, i, n, x).await; }",
        "fn a() { pen::think(); }",
        "async fn a(db: &Db) { write_with(db, &rows).await; }",
        // A model, however it is asked.
        "async fn a() { how.json::<Told>(s, i, n, x).await; }",
        "async fn a() { how.model().await; }",
        "async fn a(model: Model) { model.text(s, i).await; }",
        "async fn a(model: Model) { tokio::join!(model.say(s, i), b()); }",
        "async fn a() { call::Ask::json::<Told>(how, s, i, n, x).await; }",
        "fn a() { b(call::Ask::new(Voice::Judge, 7, \"a\")); }",
        "fn a() { let how = 1; let other = Ask::new(Voice::Judge, 7, \"a\"); }",
        "use super::call::Ask as Asking;",
        "type Asking = super::call::Ask;",
        "fn a() { at_once(Judged { how }); how.judged(); }",
        // A database under another name.
        "async fn a(conn: &DatabaseConnection) { read::node(conn, 7).await; }",
        "async fn a(tx: &impl ConnectionTrait) { read::node(tx, 7).await; }",
        "async fn a<C: ConnectionTrait>(conn: &C) { read::node(conn, 7).await; }",
        "async fn a<C>(conn: &C) where C: sea_orm::ConnectionTrait { b(conn).await; }",
        "async fn a(tx: &DatabaseTransaction) { read::node(tx, 7).await; }",
        "struct A<'a> { held: &'a sea_orm::DatabaseConnection }",
        "impl A { async fn a(&self) { read::node(self.db, 7).await; } }",
        "use sea_orm::DatabaseConnection as Db;",
        // A clock or her mind, at second hand.
        "fn a() -> At { memory::utc_now() }",
        "fn a() -> At { her_log::now() }",
        "use super::her_log::now;",
        "use std::time::Instant as At; fn a() { At::now(); }",
        "fn a() { let at = chrono::Utc::now; }",
        "fn a() -> bool { pen::here() }",
        "fn a() { crate::services::her_log::pen::current(); }",
        "use crate::services::her_log::pen::{Thought, here};",
        "use crate::services::her_log::pen::{self as mind};",
        // In a macro whose words are no expressions.
        "async fn a() { tokio::select! { b = how.json::<Told>(s, i, n, x) => b, _ = c() => d } }",
        "async fn a() { tokio::select! { b = model.text(s, i) => b, _ = c() => d } }",
        "async fn a() { tokio::select! { b = call::Ask::json::<Told>(how, s) => b, _ = c() => d } }",
        "async fn a() { tokio::select! { b = c() => { how.judged(); } } }",
        "async fn a() { tokio::select! { b = c() => pen::here() } }",
        "async fn a() { tokio::select! { b = c() => her_log::now() } }",
        "async fn a() { tokio::select! { b = c() => chrono::Utc::today } }",
        "async fn a() { tokio::select! { b = c::<DatabaseConnection>() => b } }",
        "async fn a(db: &Db) { tokio::select! { b = read(db) => b } }",
    ] {
        assert!(!reaches(around, Vec::new()).0.is_empty(), "{around}");
    }
    let by_it = "use crate::services::her_log::pen::Thought; \
                 use sea_orm::DatabaseConnection; \
                 async fn a(db: &DatabaseConnection, now: At, pen: &Thought) { \
                     want(db, B { c }).await; b(db).await; c::d(db).await; \
                     ask(Ask { how: call::Ask::new(Voice::Judge, 7, \"a\").within(now), s }).await; \
                     let how = Ask::new(Voice::Judge, 7, \"a\"); ask(Ask { how, s }).await; } \
                 async fn b(db: &sea_orm::DatabaseConnection) { at_once(Clock); } \
                 async fn e() { tokio::select! { b = ask(Ask { how, s: now }) => b.text, \
                     now = wait(Wait { long }) => { at_once(Judged { how }); } } } \
                 #[cfg(test)] mod tests { fn t() { Instant::now(); } }";
    assert_eq!(reaches(by_it, vec!["c::d"]).0, Vec::<String>::new());
}

/// Of a file read in part, what is asked for is looked at, and nothing else.
#[test]
fn only_the_functions_named_are_looked_at() {
    let code = |says: &str| {
        format!(
            "async fn says() {{ {says} }} async fn hold(tx: &Tx) {{ tx.execute_raw(s).await; }}"
        )
    };
    let old = "Ask::new(Voice::Judge, 7, \"a\").within(within).json_raw(s, i, n, x).await;";
    assert!(!reaches_only(&code(old), &["says"]).is_empty());
    let new = "ask(Ask { how: Ask::new(Voice::Judge, 7, \"a\").within(within), s }).await;";
    assert_eq!(reaches_only(&code(new), &["says"]), Vec::<String>::new());
}

/// What is put on a lane, and where: the lane, then what runs on it. After
/// it is committed two ways lead onto her nodes, each entering theirs.
const LANES: &[(&str, &[&str])] = &[
    (
        "chat_remember/settle_raw.rs",
        &["Pass next_pass", "Doubts again::doubts", "Again ask_again"],
    ),
    (
        "memory_nodes/facts.rs",
        &["Nodes settled_on_nodes", "Nodes sorted_on_nodes"],
    ),
];

/// What an expression names, if it is a name.
fn named(expr: &syn::Expr) -> Vec<String> {
    match expr {
        syn::Expr::Path(path) => words(&path.path),
        _ => Vec::new(),
    }
}

/// Whether `name` is among `tokens`, however deep.
fn says(tokens: proc_macro2::TokenStream, name: &str) -> bool {
    tokens.into_iter().any(|token| match token {
        proc_macro2::TokenTree::Group(group) => says(group.stream(), name),
        proc_macro2::TokenTree::Ident(ident) => ident == name,
        _ => false,
    })
}

#[derive(Default)]
struct Entered(Vec<String>);

impl<'ast> Visit<'ast> for Entered {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !test_only(attrs(item)) {
            visit::visit_item(self, item);
        }
    }
    fn visit_macro(&mut self, made: &'ast syn::Macro) {
        match expressions(made) {
            Some(said) => said.iter().for_each(|said| self.visit_expr(said)),
            None if says(made.tokens.clone(), "in_lane") => self.0.push("in a macro".into()),
            None => {}
        }
    }
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if named(&call.func)
            .last()
            .is_some_and(|name| name == "in_lane")
        {
            let lane = call.args.first().map(named).unwrap_or_default();
            let work = match call.args.get(1) {
                Some(syn::Expr::Call(work)) => named(&work.func),
                Some(work) => named(work),
                None => Vec::new(),
            };
            let lane = lane.last().cloned().unwrap_or_default();
            self.0.push(format!("{lane} {}", work.join("::")));
        }
        visit::visit_expr_call(self, call);
    }
}

fn entered(code: &str) -> Vec<String> {
    let mut entered = Entered::default();
    entered.visit_file(&syn::parse_file(code).unwrap());
    entered.0
}

/// Each lane is entered where what it names begins, and nowhere else in
/// these files. That each ask is then made on its own is seen where they
/// run (`super::asked_on`).
#[test]
fn each_lane_is_entered_where_it_begins() {
    for file in FILES.iter().map(|(file, _)| file).chain([&ONLY.0]) {
        let lanes = LANES.iter().find(|(of, _)| of == file);
        let lanes: &[&str] = lanes.map_or(&[], |(_, lanes)| lanes);
        assert_eq!(entered(&code_of(file)), lanes, "{file}");
    }
    let said = "fn a() { /* in_lane(Lane::Pass, b()) */ let lane = Lane::Pass; }";
    assert_eq!(entered(said), Vec::<String>::new());
    let twice = "fn a() { join!(in_lane(Lane::Pass, b()), in_lane(Lane::Pass, c)); }";
    assert_eq!(entered(twice), ["Pass b", "Pass c"]);
    let unread = "fn a() { select! { b = in_lane(Lane::Pass, b()) => b } }";
    assert_eq!(entered(unread), ["in a macro"]);
}
