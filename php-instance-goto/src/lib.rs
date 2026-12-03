//! Go to Definition for `Class::getInstance()->method()`.
//!
//! `getInstance()` / `getSlaveInstance()` are annotated as returning the base
//! model, but they `return new $className(...)`. The language server then
//! reports `initData` (and the other concrete methods) as undefined.
//! This provider resolves the class that was actually called and jumps to
//! that method, including when it lives on a parent or a used trait.
//! Later calls in the same chain (`->selectInTable()->addCondition()`) follow
//! each method's return type.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use openidea_plugin::host::{self, Project};
use openidea_plugin::providers::{Document, LineMarker, Providers};
use openidea_plugin::text::{offset, position};
use openidea_plugin::{Error, Invocation, Location, Plugin, Position, Range, register_plugin};

const FACTORIES: &[&str] = &["getInstance", "getSlaveInstance"];
const MAX_CLASS_LOADS: usize = 32;
const MAX_GLOB_HITS: u32 = 20;

#[derive(Default)]
pub struct InstanceGoto;

impl Plugin for InstanceGoto {
    fn run_command(&mut self, id: &str, _ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
        Err(Error::NotFound(id.into()))
    }
}

impl Providers for InstanceGoto {
    fn definition(&mut self, doc: &Document, at: Position) -> Vec<Location> {
        let Some(off) = offset(&doc.text, at) else { return Vec::new() };
        let Some(call) = method_calls(&doc.text).into_iter().find(|call| call.contains(off)) else {
            return Vec::new();
        };
        jump(doc, &call).into_iter().collect()
    }

    fn line_markers(&mut self, doc: &Document) -> Vec<LineMarker> {
        let Some(mut session) = Session::open(doc) else { return Vec::new() };
        let mut markers = Vec::new();
        let mut seen_lines = BTreeSet::new();
        for call in method_calls(&doc.text) {
            let line = position(&doc.text, call.method_start).line;
            if seen_lines.contains(&line) {
                continue;
            }
            let Some(target) = session.jump(&call) else { continue };
            let class = session.receiver_type(&call).unwrap_or_else(|| call.class.clone());
            let simple = class.rsplit('\\').next().unwrap_or(&class);
            seen_lines.insert(line);
            markers.push(LineMarker {
                line,
                icon: Some("implemented".into()),
                tooltip: format!("Go to {simple}::{}", call.method),
                target: Some(target),
            });
        }
        markers
    }
}

register_plugin!(InstanceGoto, providers);

struct Call {
    class: String,
    method: String,
    method_start: usize,
    method_end: usize,
    /// Methods earlier in this `->` chain, nearest last.
    prior: Vec<String>,
}

#[derive(Clone)]
struct MethodDecl {
    start: usize,
    end: usize,
    /// Resolved class this method returns, when the signature says so.
    returns: Option<String>,
}

impl Call {
    fn contains(&self, offset: usize) -> bool {
        self.method_start <= offset && offset < self.method_end
    }
}

fn jump(doc: &Document, call: &Call) -> Option<Location> {
    Session::open(doc)?.jump(call)
}

struct Session<'a> {
    project: Project,
    doc_path: String,
    doc_text: &'a str,
    psr4: Vec<(String, String)>,
    cache: BTreeMap<String, Option<Rc<Loaded>>>,
    loads: usize,
}

struct Loaded {
    path: String,
    text: String,
    unit: Unit,
}

impl<'a> Session<'a> {
    fn open(doc: &'a Document) -> Option<Self> {
        let project = project_of(&doc.path)?;
        let mut psr4 = project.read_file("composer.json").ok().map(|text| psr4_map(&text)).unwrap_or_default();
        // `vendor/` is gitignored, so find_files never sees it. Composer's
        // generated map still gives the path, and read_file can open it.
        if let Ok(text) = project.read_file("vendor/composer/autoload_psr4.php") {
            psr4.extend(psr4_from_autoload(&text));
        }
        Some(Self { project, doc_path: doc.path.clone(), doc_text: &doc.text, psr4, cache: BTreeMap::new(), loads: 0 })
    }

    fn jump(&mut self, call: &Call) -> Option<Location> {
        let fqcn = self.receiver_type(call)?;
        let mut seen = BTreeSet::new();
        self.locate(&fqcn, &call.method, &mut seen)
    }

    /// Class that receives this call: the `getInstance()` class, then each
    /// earlier method's return type.
    fn receiver_type(&mut self, call: &Call) -> Option<String> {
        let mut ty = self.fqcn_for(call)?;
        for prior in &call.prior {
            let mut seen = BTreeSet::new();
            ty = self.method_return(&ty, prior, &mut seen)?;
        }
        Some(ty)
    }

    fn method_return(&mut self, fqcn: &str, method: &str, seen: &mut BTreeSet<String>) -> Option<String> {
        if fqcn.is_empty() || !seen.insert(fqcn.to_ascii_lowercase()) {
            return None;
        }
        let decl = {
            let file = self.load(fqcn)?;
            file.unit.types.iter().find(|ty| ty.fqcn.eq_ignore_ascii_case(fqcn))?.clone()
        };
        if let Some(found) = decl.methods.iter().find(|(name, _)| name.eq_ignore_ascii_case(method)) {
            return found.1.returns.clone();
        }
        let next: Vec<String> = decl.parents.iter().chain(decl.traits.iter()).cloned().collect();
        for parent in next {
            if let Some(ret) = self.method_return(&parent, method, seen) {
                return Some(ret);
            }
        }
        None
    }

    fn fqcn_for(&self, call: &Call) -> Option<String> {
        let unit = parse_unit(self.doc_text);
        if call.class.eq_ignore_ascii_case("self") || call.class.eq_ignore_ascii_case("static") {
            return enclosing(&unit, call.method_start).map(|ty| ty.fqcn.clone());
        }
        if call.class.eq_ignore_ascii_case("parent") {
            return enclosing(&unit, call.method_start).and_then(|ty| ty.parents.first().cloned());
        }
        Some(resolve_name(&unit.namespace, &unit.imports, &call.class))
    }

    fn locate(&mut self, fqcn: &str, method: &str, seen: &mut BTreeSet<String>) -> Option<Location> {
        if fqcn.is_empty() || !seen.insert(fqcn.to_ascii_lowercase()) {
            return None;
        }
        let file = self.load(fqcn)?;
        let decl = file.unit.types.iter().find(|ty| ty.fqcn.eq_ignore_ascii_case(fqcn))?.clone();
        if let Some(found) = decl.methods.iter().find(|(name, _)| name.eq_ignore_ascii_case(method)).map(|(_, span)| span) {
            return Some(Location {
                path: file.path.clone(),
                range: Range::new(position(&file.text, found.start), position(&file.text, found.end)),
            });
        }
        for next in decl.parents.iter().chain(decl.traits.iter()) {
            if let Some(location) = self.locate(next, method, seen) {
                return Some(location);
            }
        }
        None
    }

    fn load(&mut self, fqcn: &str) -> Option<Rc<Loaded>> {
        if let Some(cached) = self.cache.get(fqcn) {
            return cached.clone();
        }
        if self.loads >= MAX_CLASS_LOADS {
            return None;
        }
        self.loads += 1;
        let loaded = self.read_class(fqcn);
        if let Some(file) = &loaded {
            for ty in &file.unit.types {
                self.cache.entry(ty.fqcn.clone()).or_insert_with(|| Some(file.clone()));
            }
        }
        self.cache.entry(fqcn.to_string()).or_insert(loaded.clone());
        loaded
    }

    fn read_class(&self, fqcn: &str) -> Option<Rc<Loaded>> {
        let root = self.project.root().ok()?;
        for rel in psr4_rels(&self.psr4, fqcn) {
            let path = abs_join(&root, &rel);
            if let Some(loaded) = self.loaded_if_declares(&path, fqcn) {
                return Some(loaded);
            }
        }
        let simple = fqcn.rsplit('\\').next().unwrap_or(fqcn);
        if simple.is_empty() || !simple.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        let paths = self.project.find_files(&format!("**/{simple}.php"), MAX_GLOB_HITS).ok()?;
        paths.into_iter().find_map(|path| self.loaded_if_declares(&path, fqcn))
    }

    fn loaded_if_declares(&self, path: &str, fqcn: &str) -> Option<Rc<Loaded>> {
        let text = self.read_path(path)?;
        let unit = parse_unit(&text);
        if !unit.types.iter().any(|ty| ty.fqcn.eq_ignore_ascii_case(fqcn)) {
            return None;
        }
        Some(Rc::new(Loaded { path: path.to_string(), text, unit }))
    }

    fn read_path(&self, path: &str) -> Option<String> {
        if same_path(path, &self.doc_path) {
            return Some(self.doc_text.to_string());
        }
        self.project.read_file(path).ok()
    }
}

/// `prefixes` are `(namespace prefix, directory relative to the project root)`.
#[cfg(test)]
fn psr4_rel(prefixes: &[(String, String)], fqcn: &str) -> Option<String> {
    psr4_rels(prefixes, fqcn).into_iter().next()
}

fn psr4_rels(prefixes: &[(String, String)], fqcn: &str) -> Vec<String> {
    let Some(best) = prefixes
        .iter()
        .filter(|(prefix, _)| prefix.is_empty() || fqcn.starts_with(prefix.as_str()))
        .map(|(prefix, _)| prefix.len())
        .max()
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (prefix, dir) in prefixes {
        if prefix.len() != best || !(prefix.is_empty() || fqcn.starts_with(prefix.as_str())) {
            continue;
        }
        let Some(rest) = fqcn.get(prefix.len()..) else { continue };
        if rest.is_empty() {
            continue;
        }
        let rel = rest.replace('\\', "/");
        let dir = dir.trim_matches(|c| c == '/' || c == '\\');
        let path = if dir.is_empty() { format!("{rel}.php") } else { format!("{dir}/{rel}.php") };
        if !out.iter().any(|have| have == &path) {
            out.push(path);
        }
    }
    out
}

fn psr4_from_autoload(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(rel) = text[i..].find("=>") {
        let at = i + rel;
        let Some(key) = php_string_before(text, at) else {
            i = at + 2;
            continue;
        };
        let mut j = skip_whitespace(text, at + 2);
        if rest(text, j).starts_with("array(") {
            j += "array(".len();
        } else if rest(text, j).starts_with('[') {
            j += 1;
        } else {
            i = at + 2;
            continue;
        }
        let end = rest(text, j).find(')').map(|n| j + n).unwrap_or(text.len());
        for dir in composer_dirs(&text[j..end]) {
            let prefix = if key.is_empty() || key.ends_with('\\') { key.clone() } else { format!("{key}\\") };
            out.push((prefix, dir));
        }
        i = end;
    }
    out
}

fn composer_dirs(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let vendor = rest(body, i).starts_with("$vendorDir");
        let base = rest(body, i).starts_with("$baseDir");
        if !vendor && !base {
            i += rest(body, i).chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            continue;
        }
        i += if vendor { "$vendorDir".len() } else { "$baseDir".len() };
        i = skip_whitespace(body, i);
        if !rest(body, i).starts_with('.') {
            continue;
        }
        i = skip_whitespace(body, i + 1);
        let Some((lit, next)) = php_string_at(body, i) else { continue };
        i = next;
        let lit = lit.trim_matches(|c| c == '/' || c == '\\');
        let dir = if vendor {
            if lit.is_empty() { "vendor".to_string() } else { format!("vendor/{lit}") }
        } else {
            lit.to_string()
        };
        out.push(dir);
    }
    out
}

fn php_string_before(text: &str, at: usize) -> Option<String> {
    let end = trim_end_whitespace(text, at);
    if end == 0 || !text[..end].ends_with('\'') && !text[..end].ends_with('"') {
        return None;
    }
    let quote = text[..end].chars().next_back()?;
    let mut i = end - quote.len_utf8();
    while i > 0 {
        i -= 1;
        if !text.is_char_boundary(i) {
            continue;
        }
        if text[i..].starts_with(quote) {
            let slashes = text[..i].chars().rev().take_while(|ch| *ch == '\\').count();
            if slashes % 2 == 1 {
                continue;
            }
            return php_string_at(text, i).map(|(value, _)| value);
        }
    }
    None
}

fn php_string_at(text: &str, i: usize) -> Option<(String, usize)> {
    let quote = rest(text, i).chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let mut j = i + quote.len_utf8();
    let mut out = String::new();
    while j < text.len() {
        let ch = rest(text, j).chars().next()?;
        if ch == '\\' {
            let escaped = rest(text, j + ch.len_utf8()).chars().next()?;
            if quote == '\'' && escaped != '\\' && escaped != '\'' {
                out.push(ch);
            } else {
                out.push(escaped);
                j += ch.len_utf8();
            }
            j += escaped.len_utf8();
            continue;
        }
        if ch == quote {
            return Some((out, j + ch.len_utf8()));
        }
        out.push(ch);
        j += ch.len_utf8();
    }
    None
}

fn project_of(path: &str) -> Option<Project> {
    host::projects()
        .ok()?
        .into_iter()
        .filter(|project| project.root().is_ok_and(|root| is_under(path, &root)))
        .max_by_key(|project| project.root().map(|root| root.len()).unwrap_or(0))
}

fn is_under(path: &str, root: &str) -> bool {
    let path = path.replace('\\', "/");
    let root = root.replace('\\', "/");
    let root = root.trim_end_matches('/');
    path.strip_prefix(root).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn same_path(a: &str, b: &str) -> bool {
    a.replace('\\', "/") == b.replace('\\', "/")
}

fn abs_join(root: &str, rel: &str) -> String {
    let rel = rel.trim_start_matches(['/', '\\']);
    if rel.is_empty() {
        return root.to_string();
    }
    if root.ends_with(['/', '\\']) {
        return format!("{root}{rel}");
    }
    if root.contains('\\') && !root.contains('/') {
        format!("{root}\\{}", rel.replace('/', "\\"))
    } else {
        format!("{root}/{rel}")
    }
}

#[derive(Clone)]
struct TypeDecl {
    fqcn: String,
    parents: Vec<String>,
    traits: Vec<String>,
    methods: BTreeMap<String, MethodDecl>,
    body_start: usize,
    body_end: usize,
}

struct Unit {
    namespace: String,
    imports: BTreeMap<String, String>,
    types: Vec<TypeDecl>,
}

fn enclosing(unit: &Unit, at: usize) -> Option<&TypeDecl> {
    unit.types
        .iter()
        .filter(|ty| ty.body_start < at && at < ty.body_end)
        .min_by_key(|ty| ty.body_end - ty.body_start)
}

fn resolve_name(namespace: &str, imports: &BTreeMap<String, String>, written: &str) -> String {
    let absolute = written.starts_with('\\');
    let written = written.trim_start_matches('\\');
    if written.is_empty() {
        return String::new();
    }
    if absolute {
        return written.to_string();
    }
    let (head, tail) = match written.split_once('\\') {
        Some((head, tail)) => (head, Some(tail)),
        None => (written, None),
    };
    if let Some(imported) = imports.iter().find(|(alias, _)| alias.eq_ignore_ascii_case(head)).map(|(_, fqcn)| fqcn) {
        return match tail {
            Some(tail) => format!("{imported}\\{tail}"),
            None => imported.clone(),
        };
    }
    if namespace.is_empty() { written.to_string() } else { format!("{namespace}\\{written}") }
}

fn method_calls(text: &str) -> Vec<Call> {
    let mut calls = Vec::new();
    let mut i = 0;
    while i < text.len() {
        if let Some(next) = skip_string(text, i).or_else(|| skip_comment(text, i)).or_else(|| skip_heredoc(text, i)) {
            i = next;
            continue;
        }
        if rest(text, i).starts_with("::") {
            if let Some((found, resume)) = calls_at(text, i) {
                i = resume;
                calls.extend(found);
                continue;
            }
        }
        i += rest(text, i).chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    calls
}

fn calls_at(text: &str, colon: usize) -> Option<(Vec<Call>, usize)> {
    let class_end = trim_end_whitespace(text, colon);
    let (class, class_start) = read_qname_backward(text, class_end)?;
    if class_start > 0 && text.as_bytes().get(class_start - 1) == Some(&b'$') {
        return None;
    }
    let j = skip_trivia(text, colon + 2);
    let (factory, j) = read_ident(text, j)?;
    if !FACTORIES.iter().any(|name| factory.eq_ignore_ascii_case(name)) {
        return None;
    }
    let mut j = skip_trivia(text, j);
    if !rest(text, j).starts_with('(') {
        return None;
    }
    j = skip_balanced(text, j)?;
    // Resume scanning just after the factory call so a `::getInstance()`
    // nested in a later argument is still found. The chain itself is `->`.
    let resume = j;
    let mut methods = Vec::new();
    loop {
        j = skip_trivia(text, j);
        if rest(text, j).starts_with('?') {
            let after = skip_trivia(text, j + 1);
            if rest(text, after).starts_with("->") {
                j = after;
            } else {
                break;
            }
        }
        if !rest(text, j).starts_with("->") {
            break;
        }
        j = skip_trivia(text, j + 2);
        let Some((method, method_end)) = read_ident(text, j) else { break };
        methods.push((method, j, method_end));
        j = skip_trivia(text, method_end);
        if rest(text, j).starts_with('(') {
            j = skip_balanced(text, j).unwrap_or(j);
        }
    }
    if methods.is_empty() {
        return None;
    }
    let mut prior = Vec::new();
    let mut calls = Vec::new();
    for (method, method_start, method_end) in methods {
        calls.push(Call {
            class: class.clone(),
            method: method.clone(),
            method_start,
            method_end,
            prior: prior.clone(),
        });
        prior.push(method);
    }
    Some((calls, resume))
}

fn parse_unit(text: &str) -> Unit {
    let mut unit = Unit { namespace: String::new(), imports: BTreeMap::new(), types: Vec::new() };
    let mut i = 0;
    while i < text.len() {
        let start = i;
        i = skip_trivia(text, i);
        if i >= text.len() {
            break;
        }
        if let Some(next) = skip_string(text, i).or_else(|| skip_heredoc(text, i)) {
            i = next;
            continue;
        }
        if is_keyword(text, i, "namespace") {
            let (namespace, next) = parse_namespace(text, i);
            unit.namespace = namespace;
            i = next;
            continue;
        }
        if is_keyword(text, i, "use") {
            i = parse_use(text, i, &mut unit.imports);
            continue;
        }
        if let Some((kind, at)) = type_keyword(text, i) {
            if let Some(decl) = parse_type(text, at, kind, &unit.namespace, &unit.imports) {
                i = decl.body_end;
                unit.types.push(decl);
                continue;
            }
        }
        i = skip_token(text, i);
        if i == start {
            i += rest(text, i).chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        }
    }
    unit
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeKind {
    Class,
    Interface,
    Other,
}

fn type_keyword(text: &str, i: usize) -> Option<(TypeKind, usize)> {
    for modifier in ["abstract", "final", "readonly"] {
        if is_keyword(text, i, modifier) {
            let next = skip_trivia(text, i + modifier.len());
            if is_keyword(text, next, "class") {
                return Some((TypeKind::Class, next));
            }
        }
    }
    if is_keyword(text, i, "class") {
        return Some((TypeKind::Class, i));
    }
    if is_keyword(text, i, "interface") {
        return Some((TypeKind::Interface, i));
    }
    if is_keyword(text, i, "trait") || is_keyword(text, i, "enum") {
        return Some((TypeKind::Other, i));
    }
    None
}

fn parse_namespace(text: &str, i: usize) -> (String, usize) {
    let j = skip_trivia(text, i + "namespace".len());
    let Some((name, next)) = read_qname(text, j) else { return (String::new(), j) };
    let after = skip_trivia(text, next);
    let end = if rest(text, after).starts_with(';') { after + 1 } else { after };
    (normalize_fqcn(&name), end)
}

fn parse_use(text: &str, i: usize, imports: &mut BTreeMap<String, String>) -> usize {
    let mut j = skip_trivia(text, i + "use".len());
    if is_keyword(text, j, "function") || is_keyword(text, j, "const") {
        return skip_until_semicolon(text, j);
    }
    loop {
        j = skip_trivia(text, j);
        let Some((qname, next)) = read_qname(text, j) else { return skip_until_semicolon(text, j) };
        j = skip_trivia(text, next);
        if rest(text, j).starts_with('{') {
            let prefix = normalize_fqcn(&qname);
            j += 1;
            loop {
                j = skip_trivia(text, j);
                if rest(text, j).starts_with('}') {
                    j += 1;
                    break;
                }
                let Some((part, next)) = read_qname(text, j) else { break };
                j = skip_trivia(text, next);
                let part_fqcn = normalize_fqcn(&part);
                let (alias, fqcn) = if is_keyword(text, j, "as") {
                    j = skip_trivia(text, j + 2);
                    let Some((alias, next)) = read_ident(text, j) else { break };
                    j = next;
                    (alias, join_ns(&prefix, &part_fqcn))
                } else {
                    (alias_of(&part_fqcn).to_string(), join_ns(&prefix, &part_fqcn))
                };
                imports.insert(alias, fqcn);
                j = skip_trivia(text, j);
                if rest(text, j).starts_with(',') {
                    j += 1;
                    continue;
                }
                if rest(text, j).starts_with('}') {
                    j += 1;
                }
                break;
            }
            j = skip_trivia(text, j);
            if rest(text, j).starts_with(';') {
                j += 1;
            }
            return j;
        }
        let fqcn = normalize_fqcn(&qname);
        let alias = if is_keyword(text, j, "as") {
            j = skip_trivia(text, j + 2);
            let Some((alias, next)) = read_ident(text, j) else { return skip_until_semicolon(text, j) };
            j = next;
            alias
        } else {
            alias_of(&fqcn).to_string()
        };
        imports.insert(alias, fqcn);
        j = skip_trivia(text, j);
        if rest(text, j).starts_with(',') {
            j += 1;
            continue;
        }
        if rest(text, j).starts_with(';') {
            return j + 1;
        }
        return skip_until_semicolon(text, j);
    }
}

fn parse_type(text: &str, i: usize, kind: TypeKind, namespace: &str, imports: &BTreeMap<String, String>) -> Option<TypeDecl> {
    let keyword_len = match kind {
        TypeKind::Class => "class".len(),
        TypeKind::Interface => "interface".len(),
        TypeKind::Other => {
            if is_keyword(text, i, "trait") {
                "trait".len()
            } else if is_keyword(text, i, "enum") {
                "enum".len()
            } else {
                "class".len()
            }
        }
    };
    let mut j = skip_trivia(text, i + keyword_len);
    let (name, next) = read_ident(text, j)?;
    j = skip_trivia(text, next);
    let mut parents = Vec::new();
    loop {
        if rest(text, j).starts_with('{') || rest(text, j).starts_with(';') || j >= text.len() {
            break;
        }
        if is_keyword(text, j, "extends") && kind != TypeKind::Other {
            j = skip_trivia(text, j + "extends".len());
            loop {
                let Some((parent, next)) = read_qname(text, j) else { break };
                parents.push(resolve_name(namespace, imports, &parent));
                j = skip_trivia(text, next);
                if rest(text, j).starts_with(',') {
                    j += 1;
                    j = skip_trivia(text, j);
                    continue;
                }
                break;
            }
            continue;
        }
        if is_keyword(text, j, "implements") {
            j = skip_trivia(text, j + "implements".len());
            loop {
                let Some((_, next)) = read_qname(text, j) else { break };
                j = skip_trivia(text, next);
                if rest(text, j).starts_with(',') {
                    j += 1;
                    j = skip_trivia(text, j);
                    continue;
                }
                break;
            }
            continue;
        }
        if let Some((_, next)) = read_ident(text, j) {
            j = next;
            continue;
        }
        let ch = rest(text, j).chars().next()?;
        if ch == '{' || ch == ';' {
            break;
        }
        j += ch.len_utf8();
    }
    if !rest(text, j).starts_with('{') {
        return None;
    }
    let body_start = j;
    let fqcn = if namespace.is_empty() { name } else { format!("{namespace}\\{name}") };
    let parent = parents.first().map(String::as_str);
    let (methods, traits, body_end) = parse_body(text, j, namespace, imports, &fqcn, parent);
    Some(TypeDecl { fqcn, parents, traits, methods, body_start, body_end })
}

fn parse_body(
    text: &str,
    open: usize,
    namespace: &str,
    imports: &BTreeMap<String, String>,
    self_fqcn: &str,
    parent: Option<&str>,
) -> (BTreeMap<String, MethodDecl>, Vec<String>, usize) {
    let mut methods = BTreeMap::new();
    let mut traits = Vec::new();
    let mut depth = 1usize;
    let mut j = open + 1;
    while j < text.len() && depth > 0 {
        let start = j;
        j = skip_trivia(text, j);
        if j >= text.len() {
            break;
        }
        if let Some(next) = skip_string(text, j).or_else(|| skip_heredoc(text, j)) {
            j = next;
            continue;
        }
        let ch = rest(text, j).chars().next().unwrap_or('\0');
        if ch == '{' {
            depth += 1;
            j += 1;
            continue;
        }
        if ch == '}' {
            depth -= 1;
            j += 1;
            if depth == 0 {
                return (methods, traits, j);
            }
            continue;
        }
        if depth == 1 && is_keyword(text, j, "function") {
            let doc = docblock_before(text, j);
            let mut k = skip_trivia(text, j + "function".len());
            if rest(text, k).starts_with('&') {
                k = skip_trivia(text, k + 1);
            }
            if let Some((name, name_end)) = read_ident(text, k) {
                let returns = method_return_type(text, name_end, doc, self_fqcn, parent, namespace, imports);
                methods.insert(name, MethodDecl { start: k, end: name_end, returns });
                j = name_end;
                continue;
            }
        }
        if depth == 1 && is_keyword(text, j, "use") {
            let (used, next) = parse_trait_use(text, j, namespace, imports);
            traits.extend(used);
            j = next.max(start + 1);
            continue;
        }
        j = skip_token(text, j);
        if j == start {
            j += ch.len_utf8().max(1);
        }
    }
    (methods, traits, j)
}

fn method_return_type(
    text: &str,
    name_end: usize,
    doc: Option<&str>,
    self_fqcn: &str,
    parent: Option<&str>,
    namespace: &str,
    imports: &BTreeMap<String, String>,
) -> Option<String> {
    let mut k = skip_trivia(text, name_end);
    let has_params = rest(text, k).starts_with('(');
    if has_params {
        k = skip_balanced(text, k).unwrap_or(k);
        k = skip_trivia(text, k);
    }
    if rest(text, k).starts_with(':') {
        return parse_type_name(text, k + 1, self_fqcn, parent, namespace, imports);
    }
    doc.and_then(|comment| parse_doc_return(comment, self_fqcn, parent, namespace, imports))
}

fn parse_doc_return(
    comment: &str,
    self_fqcn: &str,
    parent: Option<&str>,
    namespace: &str,
    imports: &BTreeMap<String, String>,
) -> Option<String> {
    let mut chosen = None;
    for raw in comment.lines() {
        let line = raw.trim().trim_start_matches('*').trim();
        let Some(rest) = line.strip_prefix("@return") else { continue };
        if rest.chars().next().is_some_and(is_ident_continue) {
            continue;
        }
        let rest = rest.trim();
        if rest.is_empty() {
            continue;
        }
        let padded = format!("{rest};");
        if let Some(ty) = parse_type_name(&padded, 0, self_fqcn, parent, namespace, imports) {
            chosen = Some(ty);
        }
    }
    chosen
}

fn parse_type_name(
    text: &str,
    mut i: usize,
    self_fqcn: &str,
    parent: Option<&str>,
    namespace: &str,
    imports: &BTreeMap<String, String>,
) -> Option<String> {
    let mut found = None;
    loop {
        i = skip_trivia(text, i);
        if i >= text.len() {
            break;
        }
        if rest(text, i).starts_with('?') {
            i += 1;
            continue;
        }
        if rest(text, i).starts_with("$this") && !rest(text, i + "$this".len()).chars().next().is_some_and(is_ident_continue) {
            if found.is_none() {
                found = Some(self_fqcn.to_string());
            }
            i += "$this".len();
        } else if rest(text, i).starts_with(['{', ';', '(', ')', ',', '=']) {
            break;
        } else if let Some((name, next)) = read_qname(text, i) {
            i = next;
            while rest(text, i).starts_with('[') {
                let Some(end) = rest(text, i).find(']') else { break };
                i += end + 1;
            }
            if found.is_none() {
                if let Some(resolved) = classify_type(&name, self_fqcn, parent, namespace, imports) {
                    found = Some(resolved);
                }
            }
        } else {
            break;
        }
        i = skip_trivia(text, i);
        if rest(text, i).starts_with('|') || rest(text, i).starts_with('&') {
            i += 1;
            continue;
        }
        break;
    }
    found
}

fn classify_type(
    name: &str,
    self_fqcn: &str,
    parent: Option<&str>,
    namespace: &str,
    imports: &BTreeMap<String, String>,
) -> Option<String> {
    let bare = name.trim_start_matches('\\');
    if bare.eq_ignore_ascii_case("self") || bare.eq_ignore_ascii_case("static") {
        return Some(self_fqcn.to_string());
    }
    if bare.eq_ignore_ascii_case("parent") {
        return parent.map(str::to_string);
    }
    if is_builtin_type(bare) {
        return None;
    }
    Some(resolve_name(namespace, imports, name))
}

fn is_builtin_type(name: &str) -> bool {
    [
        "array", "void", "bool", "boolean", "int", "integer", "float", "double", "string", "mixed", "null", "false",
        "true", "iterable", "callable", "never", "object", "resource", "empty",
    ]
    .iter()
    .any(|builtin| name.eq_ignore_ascii_case(builtin))
}

fn docblock_before(text: &str, function_at: usize) -> Option<&str> {
    let mut i = function_at;
    loop {
        i = trim_end_whitespace(text, i);
        let mut skipped = false;
        for word in ["public", "protected", "private", "static", "final", "abstract", "readonly"] {
            if let Some(start) = ends_with_word(text, i, word) {
                i = start;
                skipped = true;
                break;
            }
        }
        if !skipped {
            break;
        }
    }
    if !text[..i].ends_with("*/") {
        return None;
    }
    let close = i - 2;
    let open = text[..close].rfind("/*")?;
    Some(&text[open..i])
}

fn ends_with_word(text: &str, end: usize, word: &str) -> Option<usize> {
    if end < word.len() || !text.is_char_boundary(end - word.len()) {
        return None;
    }
    let start = end - word.len();
    if !text[start..end].eq_ignore_ascii_case(word) {
        return None;
    }
    if start > 0 && text[..start].chars().next_back().is_some_and(is_ident_continue) {
        return None;
    }
    Some(start)
}

fn parse_trait_use(text: &str, i: usize, namespace: &str, imports: &BTreeMap<String, String>) -> (Vec<String>, usize) {
    let mut j = skip_trivia(text, i + "use".len());
    if is_keyword(text, j, "function") || is_keyword(text, j, "const") {
        return (Vec::new(), skip_until_semicolon(text, j));
    }
    let mut traits = Vec::new();
    loop {
        j = skip_trivia(text, j);
        if rest(text, j).starts_with('{') || rest(text, j).starts_with(';') || j >= text.len() {
            break;
        }
        let Some((qname, next)) = read_qname(text, j) else { break };
        traits.push(resolve_name(namespace, imports, &qname));
        j = skip_trivia(text, next);
        if rest(text, j).starts_with(',') {
            j += 1;
            continue;
        }
        break;
    }
    j = skip_trivia(text, j);
    if rest(text, j).starts_with('{') {
        j = skip_brace_block(text, j);
    }
    j = skip_trivia(text, j);
    if rest(text, j).starts_with(';') {
        j += 1;
    }
    (traits, j)
}

fn psr4_map(json: &str) -> Vec<(String, String)> {
    let bytes = json.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            if let Some((key, next)) = json_string(json, i) {
                if key == "psr-4" {
                    let mut j = next;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b':' {
                        j += 1;
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if let Some((pairs, _)) = json_string_pairs(json, j) {
                            out.extend(pairs);
                        }
                    }
                }
                i = next;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn json_string_pairs(text: &str, i: usize) -> Option<(Vec<(String, String)>, usize)> {
    if !rest(text, i).starts_with('{') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut j = i + 1;
    let mut pairs = Vec::new();
    loop {
        while j < bytes.len() && (bytes[j].is_ascii_whitespace() || bytes[j] == b',') {
            j += 1;
        }
        if j >= bytes.len() {
            return None;
        }
        if bytes[j] == b'}' {
            return Some((pairs, j + 1));
        }
        let (key, next) = json_string(text, j)?;
        j = next;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b':' {
            return None;
        }
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        let (value, next) = json_string(text, j)?;
        j = next;
        let prefix = if key.is_empty() || key.ends_with('\\') { key } else { format!("{key}\\") };
        let dir = value.trim_matches(|c| c == '/' || c == '\\').to_string();
        pairs.push((prefix, dir));
    }
}

fn json_string(text: &str, i: usize) -> Option<(String, usize)> {
    if !rest(text, i).starts_with('"') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut j = i + 1;
    let mut out = String::new();
    while j < bytes.len() {
        match bytes[j] {
            b'"' => return Some((out, j + 1)),
            b'\\' => {
                j += 1;
                if j >= bytes.len() {
                    return None;
                }
                let ch = match bytes[j] {
                    b'n' => '\n',
                    b't' => '\t',
                    b'r' => '\r',
                    other => other as char,
                };
                out.push(ch);
                j += 1;
            }
            _ => {
                let ch = text[j..].chars().next()?;
                out.push(ch);
                j += ch.len_utf8();
            }
        }
    }
    None
}

fn rest(text: &str, i: usize) -> &str {
    text.get(i..).unwrap_or("")
}

fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_' || !ch.is_ascii()
}

fn is_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || !ch.is_ascii()
}

fn is_keyword(text: &str, i: usize, word: &str) -> bool {
    let slice = rest(text, i);
    if !slice.starts_with(word) {
        return false;
    }
    let after = i + word.len();
    if rest(text, after).chars().next().is_some_and(is_ident_continue) {
        return false;
    }
    if i > 0 {
        if text[..i].chars().next_back().is_some_and(is_ident_continue) {
            return false;
        }
    }
    true
}

fn read_ident(text: &str, i: usize) -> Option<(String, usize)> {
    let mut chars = rest(text, i).chars();
    let first = chars.next()?;
    if !is_ident_start(first) {
        return None;
    }
    let mut end = i + first.len_utf8();
    for ch in chars {
        if !is_ident_continue(ch) {
            break;
        }
        end += ch.len_utf8();
    }
    Some((text[i..end].to_string(), end))
}

fn read_qname(text: &str, i: usize) -> Option<(String, usize)> {
    let mut j = i;
    let mut name = String::new();
    if rest(text, j).starts_with('\\') {
        name.push('\\');
        j += 1;
    }
    let (ident, next) = read_ident(text, j)?;
    name.push_str(&ident);
    j = next;
    while rest(text, j).starts_with('\\') {
        let Some((ident, next)) = read_ident(text, j + 1) else { break };
        name.push('\\');
        name.push_str(&ident);
        j = next;
    }
    Some((name, j))
}

fn read_qname_backward(text: &str, end: usize) -> Option<(String, usize)> {
    let mut i = end;
    let mut parts = Vec::new();
    let mut absolute = false;
    loop {
        let (start, ident) = read_ident_backward(text, i)?;
        parts.push(ident);
        i = start;
        if i > 0 && text.as_bytes()[i - 1] == b'\\' {
            i -= 1;
            let prev_is_ident = i > 0 && text[..i].chars().next_back().is_some_and(is_ident_continue);
            if !prev_is_ident {
                absolute = true;
                break;
            }
            continue;
        }
        break;
    }
    parts.reverse();
    let mut name = parts.join("\\");
    if absolute {
        name.insert(0, '\\');
    }
    Some((name, i))
}

fn read_ident_backward(text: &str, end: usize) -> Option<(usize, String)> {
    if end == 0 || !text.is_char_boundary(end) {
        return None;
    }
    let mut start = end;
    while start > 0 {
        let ch = text[..start].chars().next_back()?;
        if !is_ident_continue(ch) {
            break;
        }
        start -= ch.len_utf8();
    }
    if start == end {
        return None;
    }
    let ident = &text[start..end];
    if !ident.chars().next().is_some_and(is_ident_start) {
        return None;
    }
    Some((start, ident.to_string()))
}

fn trim_end_whitespace(text: &str, end: usize) -> usize {
    let mut i = end;
    while i > 0 {
        let ch = text[..i].chars().next_back().unwrap_or('\0');
        if !ch.is_whitespace() {
            break;
        }
        i -= ch.len_utf8();
    }
    i
}

fn skip_trivia(text: &str, mut i: usize) -> usize {
    loop {
        i = skip_whitespace(text, i);
        let Some(next) = skip_comment(text, i) else { return i };
        if next == i {
            return i;
        }
        i = next;
    }
}

fn skip_whitespace(text: &str, mut i: usize) -> usize {
    while let Some(ch) = rest(text, i).chars().next() {
        if !ch.is_whitespace() {
            break;
        }
        i += ch.len_utf8();
    }
    i
}

fn skip_comment(text: &str, i: usize) -> Option<usize> {
    let slice = rest(text, i);
    if slice.starts_with("#[") {
        return None;
    }
    if slice.starts_with("//") || slice.starts_with('#') {
        return Some(slice.find('\n').map(|n| i + n + 1).unwrap_or(text.len()));
    }
    if slice.starts_with("/*") {
        return Some(slice[2..].find("*/").map(|n| i + 2 + n + 2).unwrap_or(text.len()));
    }
    None
}

fn skip_string(text: &str, i: usize) -> Option<usize> {
    let quote = rest(text, i).chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut j = i + quote.len_utf8();
    while j < text.len() {
        let ch = rest(text, j).chars().next()?;
        if ch == '\\' {
            j += ch.len_utf8();
            if let Some(escaped) = rest(text, j).chars().next() {
                j += escaped.len_utf8();
            }
            continue;
        }
        j += ch.len_utf8();
        if ch == quote {
            return Some(j);
        }
    }
    Some(text.len())
}

fn skip_heredoc(text: &str, i: usize) -> Option<usize> {
    if !rest(text, i).starts_with("<<<") {
        return None;
    }
    let mut j = skip_whitespace(text, i + 3);
    let quote = rest(text, j).chars().next().filter(|ch| *ch == '\'' || *ch == '"');
    if quote.is_some() {
        j += 1;
    }
    let (label, next) = read_ident(text, j)?;
    j = next;
    if let Some(quote) = quote {
        if !rest(text, j).starts_with(quote) {
            return None;
        }
        j += quote.len_utf8();
    }
    let nl = rest(text, j).find('\n')?;
    j += nl + 1;
    let marker = format!("\n{label}");
    let found = rest(text, j).find(&marker)?;
    Some(j + found + marker.len())
}

fn skip_balanced(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = open;
    while i < text.len() {
        if let Some(next) = skip_string(text, i).or_else(|| skip_comment(text, i)).or_else(|| skip_heredoc(text, i)) {
            i = next;
            continue;
        }
        let ch = rest(text, i).chars().next()?;
        let len = ch.len_utf8();
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
            if depth == 0 {
                return Some(i + len);
            }
        }
        i += len;
    }
    None
}

fn skip_until_semicolon(text: &str, mut i: usize) -> usize {
    while i < text.len() {
        i = skip_trivia(text, i);
        if i >= text.len() {
            break;
        }
        if let Some(next) = skip_string(text, i).or_else(|| skip_heredoc(text, i)) {
            i = next;
            continue;
        }
        if rest(text, i).starts_with(';') {
            return i + 1;
        }
        i += rest(text, i).chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    i
}

fn skip_brace_block(text: &str, open: usize) -> usize {
    let mut depth = 0i32;
    let mut i = open;
    while i < text.len() {
        if let Some(next) = skip_string(text, i).or_else(|| skip_comment(text, i)).or_else(|| skip_heredoc(text, i)) {
            i = next;
            continue;
        }
        let ch = rest(text, i).chars().next().unwrap_or('\0');
        if ch == '\0' {
            break;
        }
        if ch == '{' {
            depth += 1;
        } else if ch == '}' {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += ch.len_utf8();
    }
    i
}

fn skip_token(text: &str, i: usize) -> usize {
    if let Some((_, next)) = read_ident(text, i) {
        return next;
    }
    i + rest(text, i).chars().next().map(|c| c.len_utf8()).unwrap_or(0)
}

fn normalize_fqcn(name: &str) -> String {
    name.trim_start_matches('\\').to_string()
}

fn alias_of(fqcn: &str) -> &str {
    fqcn.rsplit('\\').next().unwrap_or(fqcn)
}

fn join_ns(prefix: &str, name: &str) -> String {
    if prefix.is_empty() { name.to_string() } else { format!("{prefix}\\{name}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    const COMPOSER: &str = r#"{"autoload":{"psr-4":{"leqee\\omsbrand\\":""}}}"#;

    const MODEL: &str = r#"<?php
namespace leqee\omsbrand\model\omsbrand;

use leqee\omsbrand\model\ModelForOmsMainMasterSlavePairTrait;
use leqee\omsbrand\model\OmsBrandAbstractModel;

class NaiveJobTaskLogModel extends OmsBrandAbstractModel
{
    use ModelForOmsMainMasterSlavePairTrait;

    public function initData(string $className, string $functionName, $partyID): int
    {
        return 1;
    }
}
"#;

    const PARENT: &str = r#"<?php
namespace leqee\omsbrand\model;

class OmsBrandAbstractModel
{
    public function fromParent(): void
    {
    }
}
"#;

    const TRAIT: &str = r#"<?php
namespace leqee\omsbrand\model;

trait ModelForOmsMainMasterSlavePairTrait
{
    public function traitMethod(): void
    {
    }
}
"#;

    /// The call Intelephense marks as `Undefined method 'initData'`.
    const CALLER: &str = r#"<?php
namespace leqee\omsbrand\task\Laneige;

use leqee\omsbrand\model\omsbrand\NaiveJobTaskLogModel;

class Laneige
{
    public function actionGoods()
    {
        $jobTaskLogId = NaiveJobTaskLogModel::getInstance()->initData(static::class, 'Goods', $partyId);
        NaiveJobTaskLogModel::getInstance()->fromParent();
        NaiveJobTaskLogModel::getSlaveInstance('oms')->traitMethod();
        $s = "NaiveJobTaskLogModel::getInstance()->initData";
        // NaiveJobTaskLogModel::getInstance()->initData
    }
}
"#;

    fn install() -> MockHost {
        let host = MockHost::install();
        host.add_file("composer.json", COMPOSER);
        host.add_file("model/omsbrand/NaiveJobTaskLogModel.php", MODEL);
        host.add_file("model/OmsBrandAbstractModel.php", PARENT);
        host.add_file("model/ModelForOmsMainMasterSlavePairTrait.php", TRAIT);
        host
    }

    fn caller() -> Document {
        Document {
            path: "/project/task/Laneige/Laneige.php".into(),
            language: "php".into(),
            version: 1,
            text: CALLER.into(),
        }
    }

    fn method_caret(text: &str, method: &str) -> Position {
        let needle = format!("->{method}");
        position(text, text.find(&needle).unwrap() + 2)
    }

    fn caret(text: &str, needle: &str) -> Position {
        position(text, text.find(needle).unwrap_or(0))
    }

    fn name_at(text: &str, function: &str) -> Range {
        let token = format!("function {function}");
        let mut from = 0;
        while let Some(rel) = text[from..].find(&token) {
            let start = from + rel + "function ".len();
            let end = start + function.len();
            let next = text[end..].chars().next();
            if next.is_none() || next.is_some_and(|ch| !is_ident_continue(ch)) {
                return Range::new(position(text, start), position(text, end));
            }
            from = end;
        }
        panic!("no function {function}");
    }

    #[test]
    fn parses_the_chained_call_and_skips_strings_and_comments() {
        let calls = method_calls(CALLER);
        let methods: Vec<_> = calls.iter().map(|call| call.method.as_str()).collect();
        assert_eq!(methods, ["initData", "fromParent", "traitMethod"]);
        assert_eq!(calls[0].class, "NaiveJobTaskLogModel");
        assert_eq!(calls[2].class, "NaiveJobTaskLogModel");
    }

    #[test]
    fn resolves_the_imported_class_and_its_parent_and_trait() {
        let unit = parse_unit(CALLER);
        assert_eq!(
            resolve_name(&unit.namespace, &unit.imports, "NaiveJobTaskLogModel"),
            "leqee\\omsbrand\\model\\omsbrand\\NaiveJobTaskLogModel"
        );
        let model = parse_unit(MODEL);
        let ty = &model.types[0];
        assert_eq!(ty.fqcn, "leqee\\omsbrand\\model\\omsbrand\\NaiveJobTaskLogModel");
        assert_eq!(ty.parents, ["leqee\\omsbrand\\model\\OmsBrandAbstractModel"]);
        assert_eq!(ty.traits, ["leqee\\omsbrand\\model\\ModelForOmsMainMasterSlavePairTrait"]);
        assert!(ty.methods.contains_key("initData"));
    }

    #[test]
    fn reads_the_project_psr4_map() {
        let prefixes = psr4_map(COMPOSER);
        assert_eq!(prefixes, [("leqee\\omsbrand\\".to_string(), String::new())]);
        assert_eq!(
            psr4_rel(&prefixes, "leqee\\omsbrand\\model\\omsbrand\\NaiveJobTaskLogModel").as_deref(),
            Some("model/omsbrand/NaiveJobTaskLogModel.php")
        );
        let both = psr4_map(r#"{"autoload":{"psr-4":{"": "src/","leqee\\omsbrand\\":"lib"}}}"#);
        assert_eq!(
            psr4_rel(&both, "leqee\\omsbrand\\model\\Foo").as_deref(),
            Some("lib/model/Foo.php")
        );
    }

    #[test]
    fn jumps_to_init_data_from_parent_and_trait() {
        let _host = install();
        let doc = caller();
        let init = plugin_definition(&doc, method_caret(CALLER, "initData"));
        assert_eq!(init.len(), 1);
        assert_eq!(init[0].path, "/project/model/omsbrand/NaiveJobTaskLogModel.php");
        assert_eq!(init[0].range, name_at(MODEL, "initData"));

        let parent = plugin_definition(&doc, method_caret(CALLER, "fromParent"));
        assert_eq!(parent.len(), 1);
        assert_eq!(parent[0].path, "/project/model/OmsBrandAbstractModel.php");
        assert_eq!(parent[0].range, name_at(PARENT, "fromParent"));

        let trait_method = plugin_definition(&doc, method_caret(CALLER, "traitMethod"));
        assert_eq!(trait_method.len(), 1);
        assert_eq!(trait_method[0].path, "/project/model/ModelForOmsMainMasterSlavePairTrait.php");
        assert_eq!(trait_method[0].range, name_at(TRAIT, "traitMethod"));

        assert!(plugin_definition(&doc, caret(CALLER, "getInstance")).is_empty());
    }

    fn plugin_definition(doc: &Document, at: Position) -> Vec<Location> {
        let mut plugin = InstanceGoto;
        plugin.definition(doc, at)
    }

    #[test]
    fn gutter_marker_targets_the_method() {
        let _host = install();
        let doc = caller();
        let mut plugin = InstanceGoto;
        let markers = plugin.line_markers(&doc);
        assert_eq!(markers.len(), 3);
        assert_eq!(markers[0].tooltip, "Go to NaiveJobTaskLogModel::initData");
        assert_eq!(markers[0].target.as_ref().map(|loc| loc.path.as_str()), Some("/project/model/omsbrand/NaiveJobTaskLogModel.php"));
        assert_eq!(markers[0].line, position(CALLER, CALLER.find("->initData").unwrap()).line);
    }

    #[test]
    fn finds_the_class_without_composer_and_follows_self() {
        let host = MockHost::install();
        host.add_file("model/omsbrand/NaiveJobTaskLogModel.php", MODEL);
        let text = MODEL.replace(
            "return 1;",
            "NaiveJobTaskLogModel::getInstance()->initData();\n        return self::getInstance()->initData();",
        );
        let doc = Document {
            path: "/project/model/omsbrand/NaiveJobTaskLogModel.php".into(),
            language: "php".into(),
            version: 1,
            text: text.clone(),
        };
        let at = position(&text, text.find("self::getInstance()->initData").unwrap() + "self::getInstance()->".len());
        let mut plugin = InstanceGoto;
        let hits = plugin.definition(&doc, at);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].range, name_at(&text, "initData"));
    }

    #[test]
    fn a_project_contains_only_its_own_paths() {
        assert!(is_under(r"E:\web\omsbrand\task\Laneige\Laneige.php", r"E:\web\omsbrand"));
        assert!(is_under("/project/task/Laneige.php", "/project"));
        assert!(!is_under("/project-x/a.php", "/project"));
    }

    const CHAIN_MODEL: &str = r#"<?php
namespace leqee\omsbrand\model\omsbrand;

use leqee\omsbrand\model\OmsBrandAbstractModel;

class BrandProductMaintenanceModel extends OmsBrandAbstractModel
{
}
"#;

    const CHAIN_PARENT: &str = r#"<?php
namespace leqee\omsbrand\model;

use sinri\ark\database\model\query\ArkDatabaseSelectTableQuery;

class OmsBrandAbstractModel
{
    /**
     * @return ArkDatabaseSelectTableQuery
     */
    public function selectInTable(): ArkDatabaseSelectTableQuery
    {
    }
}
"#;

    const CHAIN_QUERY: &str = r#"<?php
namespace sinri\ark\database\model\query;

class ArkDatabaseSelectTableQuery
{
    /**
     * @return $this
     */
    public function addCondition(): ArkDatabaseSelectTableQuery
    {
    }

    /**
     * @return ArkDatabaseQueryResult
     */
    public function queryForRows(): ArkDatabaseQueryResult
    {
    }
}
"#;

    const CHAIN_RESULT: &str = r#"<?php
namespace sinri\ark\database\model\query;

class ArkDatabaseQueryResult
{
    /**
     * @return array[]|false
     */
    public function tryGetRawRowsFromResultRowSet()
    {
    }
}
"#;

    const CHAIN_CALLER: &str = r#"<?php
namespace leqee\omsbrand\task\common;

use leqee\omsbrand\model\omsbrand\BrandProductMaintenanceModel;

class CopyProductMaintenance
{
    protected function getProductMaintenances($rec_id_start, $rec_id_end)
    {
        $res = BrandProductMaintenanceModel::getInstance('oms')
            ->selectInTable()
            ->addCondition(ArkSQLCondition::makeNoLessThan('rec_id', $rec_id_start))
            ->addCondition(ArkSQLCondition::makeNoGreaterThan('rec_id', $rec_id_end))
            ->queryForRows()
            ->tryGetRawRowsFromResultRowSet();
        return $res;
    }
}
"#;

    #[test]
    fn a_get_instance_chain_follows_each_return_type() {
        let calls = method_calls(CHAIN_CALLER);
        let methods: Vec<_> = calls.iter().map(|call| call.method.as_str()).collect();
        assert_eq!(
            methods,
            ["selectInTable", "addCondition", "addCondition", "queryForRows", "tryGetRawRowsFromResultRowSet"]
        );
        assert!(calls[0].prior.is_empty());
        assert_eq!(calls[4].prior, ["selectInTable", "addCondition", "addCondition", "queryForRows"]);

        let parent = parse_unit(CHAIN_PARENT);
        assert_eq!(
            parent.types[0].methods["selectInTable"].returns.as_deref(),
            Some("sinri\\ark\\database\\model\\query\\ArkDatabaseSelectTableQuery")
        );
        let query = parse_unit(CHAIN_QUERY);
        assert_eq!(
            query.types[0].methods["queryForRows"].returns.as_deref(),
            Some("sinri\\ark\\database\\model\\query\\ArkDatabaseQueryResult")
        );
        let result = parse_unit(CHAIN_RESULT);
        assert!(result.types[0].methods["tryGetRawRowsFromResultRowSet"].returns.is_none());

        let host = MockHost::install();
        host.add_file("composer.json", COMPOSER);
        host.add_file("model/omsbrand/BrandProductMaintenanceModel.php", CHAIN_MODEL);
        host.add_file("model/OmsBrandAbstractModel.php", CHAIN_PARENT);
        host.add_file("vendor/ark/ArkDatabaseSelectTableQuery.php", CHAIN_QUERY);
        host.add_file("vendor/ark/ArkDatabaseQueryResult.php", CHAIN_RESULT);
        let doc = Document {
            path: "/project/task/common/CopyProductMaintenance.php".into(),
            language: "php".into(),
            version: 1,
            text: CHAIN_CALLER.into(),
        };
        let select = plugin_definition(&doc, method_caret(CHAIN_CALLER, "selectInTable"));
        assert_eq!(select.len(), 1);
        assert_eq!(select[0].path, "/project/model/OmsBrandAbstractModel.php");

        let mut search = 0;
        for (nth, expected) in [
            "/project/vendor/ark/ArkDatabaseSelectTableQuery.php",
            "/project/vendor/ark/ArkDatabaseSelectTableQuery.php",
        ]
        .into_iter()
        .enumerate()
        {
            let needle = "->addCondition";
            let at = CHAIN_CALLER[search..].find(needle).unwrap();
            let pos = position(CHAIN_CALLER, search + at + 2);
            search += at + needle.len();
            let hit = plugin_definition(&doc, pos);
            assert_eq!(hit.len(), 1, "addCondition {nth}");
            assert_eq!(hit[0].path, expected);
            assert_eq!(hit[0].range, name_at(CHAIN_QUERY, "addCondition"));
        }

        let rows = plugin_definition(&doc, method_caret(CHAIN_CALLER, "queryForRows"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, "/project/vendor/ark/ArkDatabaseSelectTableQuery.php");
        assert_eq!(rows[0].range, name_at(CHAIN_QUERY, "queryForRows"));

        let raw = plugin_definition(&doc, method_caret(CHAIN_CALLER, "tryGetRawRowsFromResultRowSet"));
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0].path, "/project/vendor/ark/ArkDatabaseQueryResult.php");
        assert_eq!(raw[0].range, name_at(CHAIN_RESULT, "tryGetRawRowsFromResultRowSet"));

        let mut plugin = InstanceGoto;
        let markers = plugin.line_markers(&doc);
        assert_eq!(markers.len(), 5);
        assert_eq!(markers[1].tooltip, "Go to ArkDatabaseSelectTableQuery::addCondition");
        assert_eq!(markers[3].tooltip, "Go to ArkDatabaseSelectTableQuery::queryForRows");
        assert_eq!(markers[4].tooltip, "Go to ArkDatabaseQueryResult::tryGetRawRowsFromResultRowSet");
        let _ = host;
    }

    #[test]
    fn the_real_copy_product_chain_resolves_through_composer_autoload() {
        let autoload = include_str!("../../../vendor/composer/autoload_psr4.php");
        let map = psr4_from_autoload(autoload);
        assert_eq!(
            psr4_rel(&map, "sinri\\ark\\database\\model\\ArkDatabaseTableCoreModel").as_deref(),
            Some("vendor/sinri/ark-pdo/src/model/ArkDatabaseTableCoreModel.php")
        );
        assert_eq!(
            psr4_rel(&map, "sinri\\ark\\database\\model\\query\\ArkDatabaseSelectTableQuery").as_deref(),
            Some("vendor/sinri/ark-pdo/src/model/query/ArkDatabaseSelectTableQuery.php")
        );

        let core = include_str!("../../../vendor/sinri/ark-pdo/src/model/ArkDatabaseTableCoreModel.php");
        let core_unit = parse_unit(core);
        let core_ty = core_unit.types.iter().find(|ty| ty.fqcn.ends_with("ArkDatabaseTableCoreModel")).unwrap();
        assert_eq!(
            core_ty.methods["selectInTable"].returns.as_deref(),
            Some("sinri\\ark\\database\\model\\query\\ArkDatabaseSelectTableQuery")
        );
        assert_eq!(
            core_ty.methods["insertOneRow"].returns.as_deref(),
            Some("sinri\\ark\\database\\model\\query\\ArkDatabaseQueryResult")
        );

        let host = MockHost::install();
        host.add_file("composer.json", COMPOSER);
        host.add_file("vendor/composer/autoload_psr4.php", autoload);
        host.add_file(
            "model/omsbrand/BrandProductMaintenanceModel.php",
            include_str!("../../../model/omsbrand/BrandProductMaintenanceModel.php"),
        );
        host.add_file("model/OmsBrandAbstractModel.php", include_str!("../../../model/OmsBrandAbstractModel.php"));
        host.add_file(
            "vendor/sinri/ark-pdo/src/model/ArkDatabaseTableModel.php",
            include_str!("../../../vendor/sinri/ark-pdo/src/model/ArkDatabaseTableModel.php"),
        );
        host.add_file("vendor/sinri/ark-pdo/src/model/ArkDatabaseTableCoreModel.php", core);
        let query = include_str!("../../../vendor/sinri/ark-pdo/src/model/query/ArkDatabaseSelectTableQuery.php");
        let result = include_str!("../../../vendor/sinri/ark-pdo/src/model/query/ArkDatabaseQueryResult.php");
        host.add_file("vendor/sinri/ark-pdo/src/model/query/ArkDatabaseSelectTableQuery.php", query);
        host.add_file("vendor/sinri/ark-pdo/src/model/query/ArkDatabaseQueryResult.php", result);
        let text = include_str!("../../../task/common/CopyProductMaintenance.php");
        let doc = Document {
            path: "/project/task/common/CopyProductMaintenance.php".into(),
            language: "php".into(),
            version: 1,
            text: text.into(),
        };

        let add = plugin_definition(&doc, method_caret(text, "addCondition"));
        assert_eq!(add.len(), 1, "addCondition");
        assert_eq!(add[0].path, "/project/vendor/sinri/ark-pdo/src/model/query/ArkDatabaseSelectTableQuery.php");
        assert_eq!(add[0].range, name_at(query, "addCondition"));

        let rows = plugin_definition(&doc, method_caret(text, "queryForRows"));
        assert_eq!(rows.len(), 1, "queryForRows");
        assert_eq!(rows[0].range, name_at(query, "queryForRows"));

        let raw = plugin_definition(&doc, method_caret(text, "tryGetRawRowsFromResultRowSet"));
        assert_eq!(raw.len(), 1, "tryGetRawRowsFromResultRowSet");
        assert_eq!(raw[0].path, "/project/vendor/sinri/ark-pdo/src/model/query/ArkDatabaseQueryResult.php");
        assert_eq!(raw[0].range, name_at(result, "tryGetRawRowsFromResultRowSet"));

        let inserted = plugin_definition(&doc, method_caret(text, "getLastInsertedID"));
        assert_eq!(inserted.len(), 1, "getLastInsertedID");
        assert_eq!(inserted[0].range, name_at(result, "getLastInsertedID"));
        let _ = host;
    }
}
