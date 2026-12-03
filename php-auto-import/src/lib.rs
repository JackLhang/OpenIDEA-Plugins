//! Class completion for PHP. Each suggestion's label is the short name and its
//! detail is the namespace, matching the completion popup. Accepting a
//! suggestion inserts `use Namespace\Class;` when the current file does not
//! already import it. Hover shows that same path.

use std::collections::BTreeMap;

use openidea_plugin::host::{self, Project};
use openidea_plugin::hover::{Hover, HoverProvider};
use openidea_plugin::providers::{CodeAction, CompletionItem, CompletionKind, Document, Providers};
use openidea_plugin::text::{offset, position};
use openidea_plugin::{Error, Invocation, Plugin, Position, Range, TextEdit, register_plugin};

const MAX_FILES: u32 = 60;
const MIN_PREFIX: usize = 2;

/// Classes that live in the global namespace. A namespaced file has to
/// `use Exception;` (or write `\Exception`). They have no project file, so the
/// file search never offers them.
const GLOBAL_CLASSES: &[&str] = &[
    "ArgumentCountError",
    "ArithmeticError",
    "AssertionError",
    "BadFunctionCallException",
    "BadMethodCallException",
    "ClosedGeneratorException",
    "CompileError",
    "DivisionByZeroError",
    "DomainException",
    "Error",
    "ErrorException",
    "Exception",
    "FiberError",
    "InvalidArgumentException",
    "JsonException",
    "LengthException",
    "LogicException",
    "OutOfBoundsException",
    "OutOfRangeException",
    "OverflowException",
    "ParseError",
    "PDOException",
    "RangeException",
    "RuntimeException",
    "TypeError",
    "UnderflowException",
    "UnexpectedValueException",
    "UnhandledMatchError",
    "ValueError",
];

#[derive(Default)]
pub struct AutoImport {
    /// Absolute path → types declared in that file.
    cache: BTreeMap<String, Vec<Symbol>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Symbol {
    name: String,
    namespace: String,
    fqcn: String,
}

impl Plugin for AutoImport {
    fn run_command(&mut self, id: &str, _ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
        Err(Error::NotFound(id.into()))
    }
}

impl Providers for AutoImport {
    fn completion(&mut self, doc: &Document, at: Position, _trigger: Option<&str>) -> Vec<CompletionItem> {
        let Some(place) = place_at(doc, at) else { return Vec::new() };
        if place.prefix.chars().count() < MIN_PREFIX || is_reserved(&place.prefix) {
            return Vec::new();
        }
        let Some(project) = project_of(&doc.path) else { return Vec::new() };
        let info = scan(&doc.text);
        let symbols = self.matching(&project, doc, &place.prefix);
        let mut items: Vec<CompletionItem> = symbols
            .into_iter()
            .filter(|symbol| symbol.name.eq_ignore_ascii_case(&place.prefix) || starts_with_ignore_ascii(&symbol.name, &place.prefix))
            .map(|symbol| completion_item(doc, &info, &place, symbol))
            .collect();
        items.sort_by(|a, b| a.label.cmp(&b.label).then(a.detail.cmp(&b.detail)));
        items.truncate(40);
        items
    }

    fn code_actions(&mut self, doc: &Document, selection: Range) -> Vec<CodeAction> {
        let Some(at) = offset(&doc.text, selection.start) else { return Vec::new() };
        let Some(place) = ident_place(&doc.text, at) else { return Vec::new() };
        if is_reserved(&place.word) {
            return Vec::new();
        }
        let Some(project) = project_of(&doc.path) else { return Vec::new() };
        let info = scan(&doc.text);
        self.matching(&project, doc, &place.word)
            .into_iter()
            .filter(|symbol| symbol.name == place.word)
            .filter_map(|symbol| import_action(doc, &info, &symbol))
            .collect()
    }
}

impl HoverProvider for AutoImport {
    fn hover(&mut self, doc: &Document, at: Position) -> Option<Hover> {
        let place = place_at(doc, at)?;
        if is_reserved(&place.word) {
            return None;
        }
        let project = project_of(&doc.path)?;
        let hits: Vec<Symbol> = self.matching(&project, doc, &place.word).into_iter().filter(|symbol| symbol.name == place.word).collect();
        if hits.is_empty() {
            return None;
        }
        let info = scan(&doc.text);
        let mut lines = Vec::new();
        for symbol in &hits {
            lines.push(format!("`{}`", symbol.fqcn));
            if import_text(&doc.text, &info, &symbol.fqcn).is_some() {
                lines.push(format!("`use {};`", symbol.fqcn));
            }
        }
        let range = Range::new(position(&doc.text, place.start), position(&doc.text, place.end));
        Some(Hover::new(lines.join("\n\n")).range(range))
    }
}

register_plugin!(AutoImport, providers, hover);

struct Place {
    start: usize,
    end: usize,
    /// Identifier text from its start through the caret.
    prefix: String,
    /// The whole identifier, including characters after the caret.
    word: String,
    in_use: bool,
}

fn place_at(doc: &Document, at: Position) -> Option<Place> {
    let offset = offset(&doc.text, at)?;
    ident_place(&doc.text, offset)
}

fn ident_place(text: &str, at: usize) -> Option<Place> {
    if !text.is_char_boundary(at) || !is_code(text, at) {
        return None;
    }
    let (start, end) = ident_bounds(text, at)?;
    if at < start || at > end {
        return None;
    }
    if text[..start].chars().next_back() == Some('$') || is_member_access(text, start) || is_declaration_name(text, start) {
        return None;
    }
    let prefix = text[start..at].to_string();
    if prefix.is_empty() && at != start {
        return None;
    }
    Some(Place { start, end, prefix, word: text[start..end].to_string(), in_use: in_use_statement(text, start) })
}

fn completion_item(doc: &Document, info: &FileInfo, place: &Place, symbol: Symbol) -> CompletionItem {
    let mut item = CompletionItem::new(&symbol.name, CompletionKind::Class);
    item.detail = Some(if symbol.namespace.is_empty() { "(global)".into() } else { symbol.namespace.clone() });
    item.documentation = Some(format!("`use {};`", symbol.fqcn));
    item.replace = Some(Range::new(position(&doc.text, place.start), position(&doc.text, place.end)));
    item.sort_text = Some(format!("{} {}", symbol.name.to_ascii_lowercase(), symbol.namespace));
    if place.in_use {
        item.insert_text = symbol.fqcn.clone();
        return item;
    }
    if let Some(alias) = info.uses.iter().find(|used| used.fqcn == symbol.fqcn).map(|used| used.alias.clone()) {
        item.insert_text = alias;
        return item;
    }
    if let Some(edit) = import_text(&doc.text, info, &symbol.fqcn) {
        item.additional_edits.push(edit);
    }
    item
}

fn import_action(doc: &Document, info: &FileInfo, symbol: &Symbol) -> Option<CodeAction> {
    let edit = import_text(&doc.text, info, &symbol.fqcn)?;
    Some(CodeAction {
        title: format!("Import {}", symbol.fqcn),
        kind: Some("quickfix".into()),
        preferred: true,
        edits: vec![(doc.path.clone(), vec![edit])],
        data: None,
    })
}

fn import_text(text: &str, info: &FileInfo, fqcn: &str) -> Option<TextEdit> {
    if info.uses.iter().any(|used| used.fqcn == fqcn) {
        return None;
    }
    let simple = alias_of(fqcn);
    if info.namespace == namespace_of(fqcn) || info.types.iter().any(|name| name == simple) {
        return None;
    }
    let (at, insert) = insertion(text, info, fqcn)?;
    Some(TextEdit { range: Range::new(position(text, at), position(text, at)), text: insert })
}

fn insertion(text: &str, info: &FileInfo, fqcn: &str) -> Option<(usize, String)> {
    let line = format!("use {fqcn};\n");
    if let Some(next) = info.uses.iter().find(|used| used.fqcn.as_str() > fqcn) {
        return Some((next.start, line));
    }
    if let Some(last) = info.uses.last() {
        return Some((last.end, line));
    }
    let at = info.after_namespace;
    let needs_blank = !rest(text, at).starts_with('\n') && !rest(text, at).is_empty();
    let insert = if needs_blank { format!("use {fqcn};\n\n") } else { line };
    Some((at, insert))
}

impl AutoImport {
    fn matching(&mut self, project: &Project, doc: &Document, prefix: &str) -> Vec<Symbol> {
        if prefix.len() < MIN_PREFIX || !prefix.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
            return Vec::new();
        }
        let glob = format!("**/{prefix}*.php");
        let paths = project.find_files(&glob, MAX_FILES).unwrap_or_default();
        let mut symbols = Vec::new();
        for path in paths {
            for symbol in self.symbols_of(project, doc, &path) {
                if starts_with_ignore_ascii(&symbol.name, prefix) {
                    symbols.push(symbol);
                }
            }
        }
        for name in GLOBAL_CLASSES {
            if starts_with_ignore_ascii(name, prefix) {
                symbols.push(Symbol { name: (*name).to_string(), namespace: String::new(), fqcn: (*name).to_string() });
            }
        }
        symbols.sort_by(|a, b| a.name.cmp(&b.name).then(a.namespace.cmp(&b.namespace)));
        symbols.dedup();
        symbols
    }

    fn symbols_of(&mut self, project: &Project, doc: &Document, path: &str) -> Vec<Symbol> {
        if let Some(cached) = self.cache.get(path) {
            return cached.clone();
        }
        let Some(text) = read_project_file(project, doc, path) else {
            return Vec::new();
        };
        let symbols = scan(&text).types_full;
        self.cache.insert(path.to_string(), symbols.clone());
        symbols
    }
}

fn read_project_file(project: &Project, doc: &Document, path: &str) -> Option<String> {
    if same_path(path, &doc.path) {
        return Some(doc.text.clone());
    }
    project.read_file(path).ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Imported {
    fqcn: String,
    alias: String,
    start: usize,
    end: usize,
}

struct FileInfo {
    namespace: String,
    /// Byte offset where a first import should be inserted.
    after_namespace: usize,
    uses: Vec<Imported>,
    types: Vec<String>,
    types_full: Vec<Symbol>,
}

fn scan(text: &str) -> FileInfo {
    let mut info = FileInfo { namespace: String::new(), after_namespace: 0, uses: Vec::new(), types: Vec::new(), types_full: Vec::new() };
    let mut i = 0;
    let mut depth = 0usize;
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
        let ch = rest(text, i).chars().next().unwrap_or('\0');
        if ch == '{' {
            depth += 1;
            i += 1;
            continue;
        }
        if ch == '}' {
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if depth == 0 && is_keyword(text, i, "namespace") {
            let (namespace, next) = parse_namespace(text, i);
            info.namespace = namespace;
            info.after_namespace = after_namespace_line(text, next);
            i = next;
            continue;
        }
        if depth == 0 && is_keyword(text, i, "use") {
            let (used, next) = parse_use(text, i, &info.namespace);
            info.uses.extend(used);
            i = next.max(start + 1);
            continue;
        }
        if depth == 0 {
            if let Some((name, next)) = parse_type_name(text, i) {
                let fqcn = if info.namespace.is_empty() { name.clone() } else { format!("{}\\{name}", info.namespace) };
                info.types.push(name.clone());
                info.types_full.push(Symbol { namespace: info.namespace.clone(), fqcn, name });
                i = next;
                continue;
            }
        }
        i = skip_token(text, i);
        if i == start {
            i += ch.len_utf8().max(1);
        }
    }
    if info.after_namespace == 0 {
        info.after_namespace = after_php_open(text);
    }
    info
}

fn parse_namespace(text: &str, i: usize) -> (String, usize) {
    let j = skip_trivia(text, i + "namespace".len());
    let Some((name, next)) = read_qname(text, j) else { return (String::new(), j) };
    let after = skip_trivia(text, next);
    let end = if rest(text, after).starts_with(';') { after + 1 } else { after };
    (normalize_fqcn(&name), end)
}

fn parse_use(text: &str, i: usize, _namespace: &str) -> (Vec<Imported>, usize) {
    let start = i;
    let mut j = skip_trivia(text, i + "use".len());
    if is_keyword(text, j, "function") || is_keyword(text, j, "const") {
        let end = skip_until_semicolon(text, j);
        return (Vec::new(), end);
    }
    let mut imported = Vec::new();
    loop {
        j = skip_trivia(text, j);
        let Some((qname, next)) = read_qname(text, j) else {
            return (imported, skip_until_semicolon(text, j));
        };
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
                let part_name = normalize_fqcn(&part);
                let (alias, fqcn) = if is_keyword(text, j, "as") {
                    j = skip_trivia(text, j + 2);
                    let Some((alias, next)) = read_ident(text, j) else { break };
                    j = next;
                    (alias, join_ns(&prefix, &part_name))
                } else {
                    (alias_of(&part_name).to_string(), join_ns(&prefix, &part_name))
                };
                imported.push(Imported { fqcn, alias, start, end: 0 });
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
            break;
        }
        let fqcn = normalize_fqcn(&qname);
        let alias = if is_keyword(text, j, "as") {
            j = skip_trivia(text, j + 2);
            let Some((alias, next)) = read_ident(text, j) else {
                return (imported, skip_until_semicolon(text, j));
            };
            j = next;
            alias
        } else {
            alias_of(&fqcn).to_string()
        };
        imported.push(Imported { fqcn, alias, start, end: 0 });
        j = skip_trivia(text, j);
        if rest(text, j).starts_with(',') {
            j += 1;
            continue;
        }
        break;
    }
    j = skip_trivia(text, j);
    if rest(text, j).starts_with(';') {
        j += 1;
    }
    j = skip_one_newline(text, j);
    for used in &mut imported {
        used.end = j;
    }
    (imported, j)
}

fn parse_type_name(text: &str, i: usize) -> Option<(String, usize)> {
    let mut at = i;
    for modifier in ["abstract", "final", "readonly"] {
        if is_keyword(text, at, modifier) {
            let next = skip_trivia(text, at + modifier.len());
            if is_keyword(text, next, "class") {
                at = next;
                break;
            }
        }
    }
    let keyword = ["class", "interface", "trait", "enum"].iter().find(|keyword| is_keyword(text, at, keyword))?;
    let j = skip_trivia(text, at + keyword.len());
    let (name, next) = read_ident(text, j)?;
    Some((name, next))
}

fn after_namespace_line(text: &str, semi_end: usize) -> usize {
    let line_end = skip_one_newline(text, semi_end);
    let after_blank = skip_one_newline(text, line_end);
    if after_blank > line_end { after_blank } else { line_end }
}

fn after_php_open(text: &str) -> usize {
    let trimmed = text.trim_start_matches('\u{feff}');
    let base = text.len() - trimmed.len();
    let rest = rest(text, base);
    if let Some(stripped) = rest.strip_prefix("<?php") {
        let mut at = base + "<?php".len();
        if stripped.starts_with("\r\n") {
            at += 2;
        } else if stripped.starts_with('\n') || stripped.starts_with('\r') {
            at = skip_one_newline(text, at);
        }
        return at;
    }
    0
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

fn namespace_of(fqcn: &str) -> String {
    match fqcn.rfind('\\') {
        Some(index) => fqcn[..index].to_string(),
        None => String::new(),
    }
}

fn alias_of(fqcn: &str) -> &str {
    fqcn.rsplit('\\').next().unwrap_or(fqcn)
}

fn join_ns(prefix: &str, name: &str) -> String {
    if prefix.is_empty() { name.to_string() } else { format!("{prefix}\\{name}") }
}

fn normalize_fqcn(name: &str) -> String {
    name.trim_start_matches('\\').to_string()
}

fn starts_with_ignore_ascii(name: &str, prefix: &str) -> bool {
    name.len() >= prefix.len() && name.is_char_boundary(prefix.len()) && name[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn is_reserved(word: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "class", "function", "interface", "trait", "enum", "namespace", "use", "new", "return", "if", "else", "elseif", "foreach", "for", "while",
        "switch", "case", "break", "continue", "try", "catch", "finally", "public", "private", "protected", "static", "parent", "self", "true",
        "false", "null", "array", "string", "int", "bool", "float", "void", "mixed", "iterable", "object", "clone", "instanceof", "implements",
        "extends", "abstract", "final", "readonly", "const", "var", "echo", "print", "throw", "match", "fn", "as", "isset", "empty", "unset", "list",
        "global", "declare", "yield", "require", "include", "require_once", "include_once",
    ];
    KEYWORDS.iter().any(|keyword| word.eq_ignore_ascii_case(keyword))
}

fn is_member_access(text: &str, ident_start: usize) -> bool {
    let head = text[..ident_start].trim_end();
    head.ends_with("->") || head.ends_with("::")
}

fn is_declaration_name(text: &str, ident_start: usize) -> bool {
    let head = text[..ident_start].trim_end();
    ["class", "interface", "trait", "enum", "function", "const", "namespace"].iter().any(|keyword| ends_with_keyword(head, keyword))
}

fn ends_with_keyword(text: &str, keyword: &str) -> bool {
    let Some(rest) = text.strip_suffix(keyword) else { return false };
    !rest.chars().next_back().is_some_and(is_ident_continue)
}

fn in_use_statement(text: &str, ident_start: usize) -> bool {
    let head = &text[..ident_start];
    let boundary = head.rfind([';', '{', '}']).map(|index| index + 1).unwrap_or(0);
    let between = head[boundary..].trim_start();
    between == "use" || between.starts_with("use ") || between.starts_with("use\t") || between.starts_with("use\n")
}

fn ident_bounds(text: &str, at: usize) -> Option<(usize, usize)> {
    let at = at.min(text.len());
    if !text.is_char_boundary(at) {
        return None;
    }
    let mut start = at;
    while start > 0 {
        let ch = text[..start].chars().next_back()?;
        if !is_ident_continue(ch) {
            break;
        }
        start -= ch.len_utf8();
    }
    let mut end = at;
    while end < text.len() {
        let ch = rest(text, end).chars().next()?;
        if !is_ident_continue(ch) {
            break;
        }
        end += ch.len_utf8();
    }
    if start == end {
        return None;
    }
    if !rest(text, start).chars().next().is_some_and(is_ident_start) {
        return None;
    }
    Some((start, end))
}

fn is_code(text: &str, offset: usize) -> bool {
    let mut i = 0;
    while i < offset && i < text.len() {
        if let Some(next) = skip_string(text, i).or_else(|| skip_comment(text, i)).or_else(|| skip_heredoc(text, i)) {
            if i < offset && offset < next {
                return false;
            }
            if next == i {
                break;
            }
            i = next;
            continue;
        }
        i += rest(text, i).chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
    }
    true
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

fn is_keyword_at(text: &str, i: usize, word: &str) -> bool {
    let slice = rest(text, i);
    if !slice.starts_with(word) {
        return false;
    }
    let after = i + word.len();
    if rest(text, after).chars().next().is_some_and(is_ident_continue) {
        return false;
    }
    if i > 0 && text[..i].chars().next_back().is_some_and(is_ident_continue) {
        return false;
    }
    true
}

fn is_keyword(text: &str, i: usize, word: &str) -> bool {
    is_keyword_at(text, i, word)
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
            return skip_one_newline(text, i + 1);
        }
        i += rest(text, i).chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
    }
    i
}

fn skip_one_newline(text: &str, i: usize) -> usize {
    let slice = rest(text, i);
    if slice.starts_with("\r\n") {
        i + 2
    } else if slice.starts_with('\n') || slice.starts_with('\r') {
        i + 1
    } else {
        i
    }
}

fn skip_token(text: &str, i: usize) -> usize {
    if let Some((_, next)) = read_ident(text, i) {
        return next;
    }
    i + rest(text, i).chars().next().map(|ch| ch.len_utf8()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::text::offset;

    fn apply_edit(text: &str, edit: &TextEdit) -> String {
        let start = offset(text, edit.range.start).unwrap_or(0);
        let end = offset(text, edit.range.end).unwrap_or(start);
        let mut out = String::with_capacity(text.len() + edit.text.len());
        out.push_str(&text[..start]);
        out.push_str(&edit.text);
        out.push_str(&text[end..]);
        out
    }

    const ORDER: &str = r#"<?php

/**
 * Created By OpenIDEA
 */

namespace leqee\omsbrand\oms\omsoaid;

class OrderInvoice
{
	public function setQueryList($queryList)
	{
		$config = OmsBrandCore::readOnlineConfig('TmallEncrypt');
	}
}
"#;

    const CORE: &str = "<?php\nnamespace leqee\\omsbrand\\core;\n\nclass OmsBrandCore\n{\n}\n";
    const AGENT: &str = "<?php\nnamespace leqee\\omsbrand\\library\\EsteeLauder;\n\nclass OmsBrandAgent\n{\n}\n";
    const CONFIG: &str = "<?php\nnamespace leqee\\omsbrand\\model\\omsbrand;\n\nclass OmsBrandConfigModel\n{\n}\n";

    fn install() -> MockHost {
        let host = MockHost::install();
        host.add_file("core/OmsBrandCore.php", CORE);
        host.add_file("library/EsteeLauder/OmsBrandAgent.php", AGENT);
        host.add_file("model/omsbrand/OmsBrandConfigModel.php", CONFIG);
        host
    }

    fn document(text: &str) -> Document {
        Document { path: "/project/oms/omsoaid/OrderInvoice.php".into(), language: "php".into(), version: 1, text: text.into() }
    }

    fn caret_on(text: &str, needle: &str) -> Position {
        position(text, text.find(needle).expect(needle) + needle.len())
    }

    #[test]
    fn import_lands_between_the_namespace_and_the_class() {
        let info = scan(ORDER);
        let edit = import_text(ORDER, &info, "leqee\\omsbrand\\core\\OmsBrandCore").unwrap();
        let updated = apply_edit(ORDER, &edit);
        assert!(updated.contains("namespace leqee\\omsbrand\\oms\\omsoaid;\n\nuse leqee\\omsbrand\\core\\OmsBrandCore;\n\nclass OrderInvoice"));
    }

    #[test]
    fn import_keeps_existing_uses_alphabetical() {
        let source = "<?php\nnamespace N;\n\nuse leqee\\omsbrand\\library\\EsteeLauder\\OmsBrandAgent;\nuse leqee\\omsbrand\\model\\omsbrand\\OmsBrandConfigModel;\n";
        let info = scan(source);
        let edit = import_text(source, &info, "leqee\\omsbrand\\core\\OmsBrandCore").unwrap();
        let updated = apply_edit(source, &edit);
        let agent = updated.find("OmsBrandAgent").unwrap();
        let core = updated.find("core\\OmsBrandCore").unwrap();
        let config = updated.find("OmsBrandConfigModel").unwrap();
        assert!(core < agent && agent < config, "{updated}");
    }

    #[test]
    fn an_existing_import_is_not_repeated() {
        let source = "<?php\nnamespace N;\n\nuse leqee\\omsbrand\\core\\OmsBrandCore;\n";
        let info = scan(source);
        assert!(import_text(source, &info, "leqee\\omsbrand\\core\\OmsBrandCore").is_none());
    }

    #[test]
    fn the_same_namespace_needs_no_import() {
        let info = scan(CORE);
        assert!(import_text(CORE, &info, "leqee\\omsbrand\\core\\OmsBrandCore").is_none());
    }

    #[test]
    fn completion_lists_the_namespace_and_inserts_the_use() {
        let _host = install();
        let doc = document(ORDER);
        let mut plugin = AutoImport::default();
        let items = plugin.completion(&doc, caret_on(ORDER, "Oms"), None);
        let labels: Vec<_> = items.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["OmsBrandAgent", "OmsBrandConfigModel", "OmsBrandCore"]);
        let core = items.iter().find(|item| item.label == "OmsBrandCore").unwrap();
        assert_eq!(core.detail.as_deref(), Some("leqee\\omsbrand\\core"));
        assert_eq!(core.kind, Some(CompletionKind::Class));
        let updated = apply_edit(ORDER, &core.additional_edits[0]);
        assert!(updated.contains("use leqee\\omsbrand\\core\\OmsBrandCore;\n"));
        assert_eq!(core.insert_text, "OmsBrandCore");
    }

    #[test]
    fn hover_shows_the_import_path() {
        let _host = install();
        let doc = document(ORDER);
        let mut plugin = AutoImport::default();
        let hover = plugin.hover(&doc, position(ORDER, ORDER.find("OmsBrandCore").unwrap() + 3)).unwrap();
        assert!(hover.markdown.contains("`leqee\\omsbrand\\core\\OmsBrandCore`"), "{}", hover.markdown);
        assert!(hover.markdown.contains("`use leqee\\omsbrand\\core\\OmsBrandCore;`"), "{}", hover.markdown);
    }

    #[test]
    fn a_quick_fix_imports_the_typed_class() {
        let _host = install();
        let doc = document(ORDER);
        let mut plugin = AutoImport::default();
        let at = position(ORDER, ORDER.find("OmsBrandCore").unwrap());
        let actions = plugin.code_actions(&doc, Range::new(at, at));
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].title, "Import leqee\\omsbrand\\core\\OmsBrandCore");
        let updated = apply_edit(ORDER, &actions[0].edits[0].1[0]);
        assert!(updated.contains("use leqee\\omsbrand\\core\\OmsBrandCore;\n"));
    }

    #[test]
    fn a_global_exception_is_imported_into_a_namespace() {
        let source = "<?php\nnamespace leqee\\omsbrand\\library\\common;\n\nuse leqee\\omsbrand\\core\\OmsBrandCore;\n\nclass AmoreTall\n{\n    public function getShopConf($shopNick)\n    {\n        throw new Exception($shopNick);\n    }\n}\n";
        let _host = install();
        let doc = document(source);
        let mut plugin = AutoImport::default();
        let items = plugin.completion(&doc, caret_on(source, "Exception"), None);
        let item = items.iter().find(|item| item.label == "Exception").expect("Exception completion");
        assert_eq!(item.detail.as_deref(), Some("(global)"));
        let updated = apply_edit(source, &item.additional_edits[0]);
        assert!(updated.contains("use Exception;\nuse leqee\\omsbrand\\core\\OmsBrandCore;\n"), "{updated}");

        let at = position(source, source.find("Exception").unwrap());
        let actions = plugin.code_actions(&doc, Range::new(at, at));
        assert!(actions.iter().any(|action| action.title == "Import Exception"));
    }

    #[test]
    fn a_member_name_and_a_string_are_not_classes() {
        let _host = install();
        let mut plugin = AutoImport::default();
        let doc = document(ORDER);
        assert!(plugin.completion(&doc, caret_on(ORDER, "readOnline"), None).is_empty());
        let quoted = "<?php\nnamespace N;\n$a = \"OmsBrandCore\";\n";
        let doc = document(quoted);
        assert!(plugin.completion(&doc, caret_on(quoted, "\"Oms"), None).is_empty());
    }
}
