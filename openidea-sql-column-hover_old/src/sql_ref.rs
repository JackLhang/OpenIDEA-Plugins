const KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "and",
    "or",
    "as",
    "on",
    "join",
    "left",
    "right",
    "inner",
    "outer",
    "cross",
    "full",
    "natural",
    "set",
    "group",
    "order",
    "by",
    "limit",
    "union",
    "all",
    "distinct",
    "having",
    "exists",
    "insert",
    "update",
    "delete",
    "into",
    "values",
    "null",
    "not",
    "in",
    "is",
    "like",
    "between",
    "case",
    "when",
    "then",
    "else",
    "end",
    "if",
    "ifnull",
    "desc",
    "asc",
    "true",
    "false",
    "using",
    "force",
    "use",
    "ignore",
    "partition",
    "window",
    "straight_join",
];

const ALIAS_RESERVED: &[&str] = &[
    "where",
    "on",
    "left",
    "right",
    "inner",
    "outer",
    "cross",
    "join",
    "set",
    "group",
    "order",
    "limit",
    "union",
    "having",
    "window",
    "using",
    "force",
    "use",
    "ignore",
    "partition",
    "natural",
    "full",
    "select",
    "from",
    "straight_join",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocatedColumn {
    pub parts: Vec<String>,
    pub hovered: usize,
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableRef {
    pub schema: Option<String>,
    pub table: String,
    pub alias: Option<String>,
}

pub fn locate_column(line: &str, column: u32) -> Option<LocatedColumn> {
    let mut idents = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if !is_ident_start(ch) {
            continue;
        }
        let mut end = start + ch.len_utf8();
        while let Some((next, ch)) = chars.peek().copied() {
            if !is_ident_continue(ch) {
                break;
            }
            end = next + ch.len_utf8();
            chars.next();
        }
        idents.push((start, end, &line[start..end]));
    }

    let hit = idents.iter().find(|(start, end, _)| {
        let start_col = utf16_len(&line[..*start]);
        let end_col = utf16_len(&line[..*end]);
        column >= start_col && column <= end_col
    })?;
    let (start, end, text) = *hit;
    if is_keyword(text)
        || inside_quote(line, start)
        || preceded_by_sigil(line, start)
        || follows_as(line, start)
    {
        return None;
    }
    let mut chain = vec![(start, end, text.to_owned())];
    let mut left = start;
    while left > 0 && line[..left].ends_with('.') {
        let before = &line[..left - '.'.len_utf8()];
        let (ident_start, ident) = trailing_ident(before)?;
        if ident_start > 0
            && before.is_char_boundary(ident_start)
            && before[..ident_start].ends_with('$')
        {
            break;
        }
        chain.insert(0, (ident_start, ident_start + ident.len(), ident));
        left = ident_start;
    }
    let mut right = end;
    while line[right..].starts_with('.') {
        let Some((ident_start, ident_end, ident)) = leading_ident(&line[right + 1..]) else {
            break;
        };
        let abs_start = right + 1 + ident_start;
        let abs_end = right + 1 + ident_end;
        chain.push((abs_start, abs_end, ident));
        right = abs_end;
    }
    let hovered = chain
        .iter()
        .position(|(ident_start, _, _)| *ident_start == start)
        .unwrap_or(0);

    Some(LocatedColumn {
        parts: chain.iter().map(|(_, _, name)| name.clone()).collect(),
        hovered,
        start: utf16_len(&line[..start]),
        end: utf16_len(&line[..end]),
    })
}

pub fn extract_statement(lines: &[String], cursor: usize) -> String {
    let floor = cursor.saturating_sub(250);
    let mut from = floor;
    for index in (floor..cursor).rev() {
        let trimmed = lines[index].trim();
        if trimmed_ends_string(trimmed) {
            from = index + 1;
            break;
        }
        if is_php_sql_start(&lines[index]) {
            from = index;
            break;
        }
    }
    let ceil = (cursor + 120).min(lines.len().saturating_sub(1));
    let mut to = ceil;
    for index in cursor..=ceil {
        let trimmed = lines[index].trim();
        if index > cursor
            && (trimmed_ends_string(trimmed)
                || (trimmed.ends_with(';')
                    && !trimmed.starts_with("//")
                    && !trimmed.starts_with('*')))
        {
            to = index;
            break;
        }
    }
    lines[from..=to].join("\n")
}

pub fn parse_tables(sql: &str) -> Vec<TableRef> {
    let source = strip_comments(&strip_strings(sql));
    let mut out = Vec::new();
    let mut index = 0;
    while index < source.len() {
        let Some(after) = ["from", "join", "update", "into"]
            .iter()
            .find_map(|kw| keyword_at(&source, index, kw))
        else {
            index += source[index..]
                .chars()
                .next()
                .map(|ch| ch.len_utf8())
                .unwrap_or(1);
            continue;
        };
        index = skip_ws(&source, after);
        let Some((first, next)) = read_ident(&source, index) else {
            index = after;
            continue;
        };
        index = skip_ws(&source, next);
        let (schema, table, mut index_after) = if source[index..].starts_with('.') {
            let after_dot = skip_ws(&source, index + 1);
            if let Some((second, next)) = read_ident(&source, after_dot) {
                (Some(first), second, next)
            } else {
                (None, first, index)
            }
        } else {
            (None, first, index)
        };
        index_after = skip_ws(&source, index_after);
        let mut alias = None;
        if let Some(after_as) = keyword_at(&source, index_after, "as") {
            index_after = skip_ws(&source, after_as);
        }
        if let Some((name, next)) = read_ident(&source, index_after) {
            if !is_reserved_alias(&name) {
                alias = Some(name);
                index_after = next;
            }
        }
        out.push(TableRef {
            schema,
            table,
            alias,
        });
        index = index_after;
    }
    out
}

pub fn is_sql_context(statement: &str, parts: &[String]) -> bool {
    parts.len() >= 2 || statement_has_sql(statement)
}

/// The column fragment being typed: `s.p|` is qualifier `s` and prefix `p`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldPrefix {
    pub qualifiers: Vec<String>,
    pub prefix: String,
    /// UTF-16 span of the identifier being replaced. Empty when the caret is just after `.`.
    pub replace_start: u32,
    pub replace_end: u32,
}

pub fn field_prefix(line: &str, character: u32) -> Option<FieldPrefix> {
    let at = byte_offset(line, character);
    if inside_quote(line, at) || in_line_comment(line, at) {
        return None;
    }
    if let Some((start, end)) = ident_at(line, at) {
        if preceded_by_sigil(line, start) || follows_as(line, start) {
            return None;
        }
        let qualifiers = qualifiers_before(line, start);
        if qualifiers.is_empty()
            && (introduces_table(line, start) || previous_is_plain_ident(line, start))
        {
            return None;
        }
        return Some(FieldPrefix {
            qualifiers,
            prefix: line[start..at].to_owned(),
            replace_start: utf16_offset(line, start),
            replace_end: utf16_offset(line, end),
        });
    }
    if !line[..at].ends_with('.') {
        return None;
    }
    let qualifiers = qualifiers_before(line, at);
    if qualifiers.is_empty() {
        return None;
    }
    Some(FieldPrefix {
        qualifiers,
        prefix: String::new(),
        replace_start: character,
        replace_end: character,
    })
}

fn statement_has_sql(statement: &str) -> bool {
    let mut index = 0;
    while index < statement.len() {
        if ["select", "update", "insert", "delete", "from", "join"]
            .iter()
            .any(|kw| keyword_at(statement, index, kw).is_some())
        {
            return true;
        }
        index += statement[index..]
            .chars()
            .next()
            .map(|ch| ch.len_utf8())
            .unwrap_or(1);
    }
    false
}

fn strip_strings(sql: &str) -> String {
    // Single quotes are SQL string literals (`'NOR'`, `'FROM fake'`). Double quotes
    // stay: in PHP they wrap the query, and stripping a one-line `"SELECT … FROM t"`
    // would delete the only copy of the table name.
    let mut out = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\'' {
            out.push(ch);
            continue;
        }
        let mut body = String::new();
        let mut closed = false;
        while let Some(next) = chars.next() {
            if next == '\\' {
                body.push(next);
                if let Some(escaped) = chars.next() {
                    body.push(escaped);
                }
                continue;
            }
            if next == ch {
                closed = true;
                break;
            }
            if next == '\n' {
                out.push(ch);
                out.push_str(&body);
                out.push('\n');
                closed = false;
                body.clear();
                break;
            }
            body.push(next);
        }
        if closed {
            out.push(ch);
            out.push(ch);
        } else if !body.is_empty() {
            out.push(ch);
            out.push_str(&body);
        }
    }
    out
}

fn strip_comments(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let bytes = sql.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'-' && bytes.get(index + 1) == Some(&b'-') {
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(bytes.len());
            out.push(' ');
            continue;
        }
        out.push(bytes[index] as char);
        index += 1;
    }
    out
}

fn keyword_at(text: &str, index: usize, keyword: &str) -> Option<usize> {
    let rest = text.get(index..)?;
    if rest.len() < keyword.len() || !rest.is_char_boundary(keyword.len()) {
        return None;
    }
    if !rest[..keyword.len()].eq_ignore_ascii_case(keyword) {
        return None;
    }
    if index > 0 {
        let prev = text[..index].chars().next_back()?;
        if is_ident_continue(prev) {
            return None;
        }
    }
    let after = index + keyword.len();
    if text[after..].chars().next().is_some_and(is_ident_continue) {
        return None;
    }
    Some(after)
}

fn read_ident(text: &str, index: usize) -> Option<(String, usize)> {
    let rest = text.get(index..)?;
    let mut chars = rest.chars();
    let first = chars.next()?;
    if first == '`' {
        let end = rest[1..].find('`')?;
        return Some((rest[1..1 + end].to_owned(), index + 1 + end + 1));
    }
    if !is_ident_start(first) {
        return None;
    }
    let mut len = first.len_utf8();
    for ch in chars {
        if !is_ident_continue(ch) {
            break;
        }
        len += ch.len_utf8();
    }
    Some((rest[..len].to_owned(), index + len))
}

fn trailing_ident(text: &str) -> Option<(usize, String)> {
    let mut end = text.len();
    let mut start = end;
    while start > 0 {
        let ch = text[..start].chars().next_back()?;
        if !is_ident_continue(ch) {
            break;
        }
        start -= ch.len_utf8();
        if end == text.len() {
            end = text.len();
        }
    }
    if start == text.len() || !text[start..].chars().next().is_some_and(is_ident_start) {
        return None;
    }
    Some((start, text[start..].to_owned()))
}

fn leading_ident(text: &str) -> Option<(usize, usize, String)> {
    let mut chars = text.char_indices();
    let (start, ch) = chars.next()?;
    if !is_ident_start(ch) {
        return None;
    }
    let mut end = start + ch.len_utf8();
    for (index, ch) in chars {
        if !is_ident_continue(ch) {
            break;
        }
        end = index + ch.len_utf8();
    }
    Some((start, end, text[start..end].to_owned()))
}

fn skip_ws(text: &str, mut index: usize) -> usize {
    while text[index..]
        .chars()
        .next()
        .is_some_and(char::is_whitespace)
    {
        index += text[index..].chars().next().unwrap().len_utf8();
    }
    index
}

fn is_php_sql_start(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.contains("<<<") {
        return true;
    }
    let Some(eq) = trimmed.find('=') else {
        return false;
    };
    let left = trimmed[..eq].trim();
    let Some(name) = left.strip_prefix('$') else {
        return false;
    };
    if name.is_empty()
        || !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return false;
    }
    trimmed[eq + 1..].trim_start().starts_with(['\'', '"'])
}

fn trimmed_ends_string(trimmed: &str) -> bool {
    trimmed.ends_with("';")
        || trimmed.ends_with("\";")
        || trimmed.ends_with("`;")
        || trimmed == "';"
        || trimmed == "\";"
}

fn follows_as(line: &str, start: usize) -> bool {
    let prefix = line[..start].trim_end();
    let bytes = prefix.as_bytes();
    if bytes.len() < 2 || !prefix[prefix.len() - 2..].eq_ignore_ascii_case("as") {
        return false;
    }
    let before = prefix.len() - 2;
    before == 0 || !is_ident_continue(prefix[..before].chars().next_back().unwrap())
}

fn preceded_by_sigil(line: &str, start: usize) -> bool {
    let prefix = &line[..start];
    prefix.ends_with('$') || prefix.ends_with("->") || prefix.ends_with("::")
}

fn inside_quote(line: &str, index: usize) -> bool {
    // Only single quotes delimit SQL string literals here. Double quotes are
    // the PHP string wrapper around the SQL, so identifiers inside them are
    // the SQL we want to hover — not string-literal contents. Tracking `"` too
    // would block every identifier on a single-line PHP SQL string such as
    // `$sql = "SELECT ... FROM omssync.t WHERE x = 'y'"`.
    let mut quote = false;
    let mut chars = line[..index].chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            chars.next();
            continue;
        }
        if ch == '\'' {
            quote = !quote;
        }
    }
    quote
}

fn is_keyword(text: &str) -> bool {
    KEYWORDS.iter().any(|kw| text.eq_ignore_ascii_case(kw))
}

fn is_reserved_alias(text: &str) -> bool {
    ALIAS_RESERVED
        .iter()
        .any(|kw| text.eq_ignore_ascii_case(kw))
}

fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn is_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn utf16_len(text: &str) -> u32 {
    text.chars().map(|ch| ch.len_utf16() as u32).sum()
}

fn byte_offset(line: &str, character: u32) -> usize {
    let mut units = 0u32;
    for (index, ch) in line.char_indices() {
        if units >= character {
            return index;
        }
        units += ch.len_utf16() as u32;
    }
    line.len()
}

fn utf16_offset(line: &str, byte: usize) -> u32 {
    utf16_len(&line[..byte.min(line.len())])
}

fn ident_at(line: &str, at: usize) -> Option<(usize, usize)> {
    let at = at.min(line.len());
    if !line.is_char_boundary(at) {
        return None;
    }
    if at == 0 || !line[..at].chars().next_back().is_some_and(is_ident_continue) {
        return None;
    }
    let mut start = at;
    while start > 0 {
        let ch = line[..start].chars().next_back()?;
        if !is_ident_continue(ch) {
            break;
        }
        start -= ch.len_utf8();
    }
    if !line[start..].chars().next().is_some_and(is_ident_start) {
        return None;
    }
    let mut end = at;
    for ch in line[end..].chars() {
        if !is_ident_continue(ch) {
            break;
        }
        end += ch.len_utf8();
    }
    Some((start, end))
}

fn qualifiers_before(line: &str, mut cursor: usize) -> Vec<String> {
    let mut names = Vec::new();
    loop {
        let before_dot = line[..cursor].trim_end();
        if !before_dot.ends_with('.') {
            break;
        }
        let stem = before_dot[..before_dot.len() - 1].trim_end();
        let Some((start, name)) = trailing_ident(stem) else {
            break;
        };
        if preceded_by_sigil(line, start) {
            break;
        }
        names.push(name);
        cursor = start;
        if names.len() == 3 {
            break;
        }
    }
    names.reverse();
    names
}

fn introduces_table(line: &str, start: usize) -> bool {
    let Some((_, word)) = trailing_ident(line[..start].trim_end()) else {
        return false;
    };
    matches!(
        word.to_ascii_lowercase().as_str(),
        "from" | "join" | "into" | "update" | "table" | "straight_join"
    )
}

fn previous_is_plain_ident(line: &str, start: usize) -> bool {
    let Some((_, word)) = trailing_ident(line[..start].trim_end()) else {
        return false;
    };
    !is_keyword(&word)
}

/// True when the caret is inside a PHP string or heredoc whose statement is SQL.
///
/// Column completion must not run on the PHP above a query. If that query is the
/// first statement in the method, the statement window includes it, and column
/// names then sort ahead of PHP keywords (`if`, `foreach`, `return`, …).
pub fn caret_in_php_sql(text: &str, line: u32, character: u32) -> bool {
    let Some(at) = offset_at(text, line, character) else {
        return false;
    };
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut stmt_start = 0usize;
    let mut in_target = false;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = scan_line_end(bytes, i);
            continue;
        }
        if bytes[i] == b'#' {
            i = scan_line_end(bytes, i);
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = scan_block_comment_end(bytes, i);
            continue;
        }
        if bytes[i] == b'\'' || bytes[i] == b'"' {
            let (end, interior_start, interior_end) = scan_quoted(bytes, i, bytes[i]);
            if at >= interior_start && at < interior_end {
                in_target = true;
            }
            i = end.max(i + 1);
            continue;
        }
        if bytes[i] == b'<' && bytes.get(i + 1) == Some(&b'<') && bytes.get(i + 2) == Some(&b'<')
        {
            if let Some((end, interior_start, interior_end)) = scan_heredoc(bytes, i) {
                if at >= interior_start && at < interior_end {
                    in_target = true;
                }
                i = end.max(i + 1);
                continue;
            }
        }
        if bytes[i] == b';' {
            if in_target {
                return strings_have_sql(text, stmt_start, i);
            }
            stmt_start = i + 1;
        }
        i += 1;
    }
    in_target && strings_have_sql(text, stmt_start, text.len())
}

/// SQL keywords count only inside the statement's strings, so a PHP name like
/// `$select` does not make the next quoted word a query.
fn strings_have_sql(text: &str, from: usize, to: usize) -> bool {
    let bytes = text.as_bytes();
    let to = to.min(bytes.len());
    let mut i = from.min(to);
    let mut bodies = String::new();
    while i < to {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = scan_line_end(bytes, i).min(to);
            continue;
        }
        if bytes[i] == b'#' {
            i = scan_line_end(bytes, i).min(to);
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = scan_block_comment_end(bytes, i).min(to);
            continue;
        }
        if bytes[i] == b'\'' || bytes[i] == b'"' {
            let (end, interior_start, interior_end) = scan_quoted(bytes, i, bytes[i]);
            let start = interior_start.min(to);
            let stop = interior_end.min(to);
            if stop > start {
                bodies.push(' ');
                bodies.push_str(&text[start..stop]);
            }
            i = end.max(i + 1).min(to);
            continue;
        }
        if bytes[i] == b'<' && bytes.get(i + 1) == Some(&b'<') && bytes.get(i + 2) == Some(&b'<')
        {
            if let Some((end, interior_start, interior_end)) = scan_heredoc(bytes, i) {
                let start = interior_start.min(to);
                let stop = interior_end.min(to);
                if stop > start {
                    bodies.push(' ');
                    bodies.push_str(&text[start..stop]);
                }
                i = end.max(i + 1).min(to);
                continue;
            }
        }
        i += 1;
    }
    statement_has_sql(&bodies)
}

fn offset_at(text: &str, line: u32, character: u32) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut line_no = 0u32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            if line_no == line {
                let row = text[start..i].trim_end_matches('\r');
                return Some(start + byte_offset(row, character).min(row.len()));
            }
            line_no += 1;
            i += 1;
            start = i;
            continue;
        }
        i += 1;
    }
    if line_no == line {
        let row = text[start..].trim_end_matches('\r');
        return Some(start + byte_offset(row, character).min(row.len()));
    }
    None
}

fn scan_quoted(bytes: &[u8], start: usize, quote: u8) -> (usize, usize, usize) {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        if bytes[i] == quote {
            return (i + 1, start + 1, i);
        }
        i += 1;
    }
    (bytes.len(), start + 1, bytes.len())
}

fn scan_heredoc(bytes: &[u8], start: usize) -> Option<(usize, usize, usize)> {
    let mut i = start + 3;
    let quoted = matches!(bytes.get(i), Some(b'\'' | b'"'));
    let quote = if quoted { bytes[i] } else { 0 };
    if quoted {
        i += 1;
    }
    if i >= bytes.len() || !is_ident_start(bytes[i] as char) {
        return None;
    }
    let label_start = i;
    i += 1;
    while i < bytes.len() && is_ident_continue(bytes[i] as char) {
        i += 1;
    }
    let label = &bytes[label_start..i];
    if quoted {
        if bytes.get(i) != Some(&quote) {
            return None;
        }
        i += 1;
    }
    if bytes.get(i) == Some(&b'\r') {
        i += 1;
    }
    if bytes.get(i) != Some(&b'\n') {
        return None;
    }
    i += 1;
    let body = i;
    while i < bytes.len() {
        let line_start = i;
        while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
            i += 1;
        }
        let mut line = &bytes[line_start..i];
        while line.first().is_some_and(|b| b.is_ascii_whitespace()) {
            line = &line[1..];
        }
        while line.last().is_some_and(|b| b.is_ascii_whitespace()) {
            line = &line[..line.len() - 1];
        }
        let closed = line == label || (line.last() == Some(&b';') && &line[..line.len() - 1] == label);
        if closed {
            return Some((scan_line_end(bytes, line_start), body, line_start));
        }
        let next = scan_line_end(bytes, line_start);
        if next == line_start {
            break;
        }
        i = next;
    }
    Some((bytes.len(), body, bytes.len()))
}

fn scan_line_end(bytes: &[u8], start: usize) -> usize {
    match bytes[start..].iter().position(|&b| b == b'\n') {
        Some(i) => start + i + 1,
        None => bytes.len(),
    }
}

fn scan_block_comment_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 2;
    while i + 1 < bytes.len() {
        if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            return i + 2;
        }
        i += 1;
    }
    bytes.len()
}

fn in_line_comment(line: &str, at: usize) -> bool {
    let head = &line[..at];
    if head.find("--").is_some() {
        return true;
    }
    if let Some(pos) = head.rfind("/*") {
        if !head[pos..].contains("*/") {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_the_alias_in_the_screenshot_query() {
        let sql = [
            "$sql = \"".to_owned(),
            "    SELECT".to_owned(),
            "        0 AS qty,".to_owned(),
            "        (IFNULL(oas.refund_amount, 0)) AS real_refund_amount,".to_owned(),
            "        oas.order_after_sale_type,".to_owned(),
            "    FROM oms.order_info oi".to_owned(),
            "    LEFT JOIN oms.order_after_sale oas ON oi.order_id = oas.oms_order_id".to_owned(),
            "    WHERE oas.order_after_sale_type != 'EXCHANGE'".to_owned(),
            "\";".to_owned(),
        ];
        let line = &sql[4];
        let column = utf16_len(&line[..line.find("order_after_sale_type").unwrap()]) + 2;
        let located = locate_column(line, column).unwrap();
        assert_eq!(located.parts, vec!["oas", "order_after_sale_type"]);
        let statement = extract_statement(&sql, 4);
        assert_eq!(
            parse_tables(&statement),
            vec![
                TableRef {
                    schema: Some("oms".into()),
                    table: "order_info".into(),
                    alias: Some("oi".into())
                },
                TableRef {
                    schema: Some("oms".into()),
                    table: "order_after_sale".into(),
                    alias: Some("oas".into())
                },
            ]
        );
    }

    #[test]
    fn where_strings_and_select_aliases_are_not_columns() {
        assert_eq!(
            parse_tables(
                "SELECT * FROM oms.order_after_sale WHERE id = 1 AND note = 'FROM fake.hidden x'"
            ),
            vec![TableRef {
                schema: Some("oms".into()),
                table: "order_after_sale".into(),
                alias: None
            }]
        );
        let alias = "        0 AS qty,";
        assert!(locate_column(alias, utf16_len(&alias[..alias.find("qty").unwrap()])).is_none());
        let quoted = "    AND type != 'EXCHANGE'";
        assert!(
            locate_column(
                quoted,
                utf16_len(&quoted[..quoted.find("EXCHANGE").unwrap()])
            )
            .is_none()
        );
    }

    #[test]
    fn reads_a_three_part_name() {
        let line = "oms.order_after_sale.order_after_sale_type";
        let located = locate_column(line, utf16_len(line) - 1).unwrap();
        assert_eq!(
            located.parts,
            vec!["oms", "order_after_sale", "order_after_sale_type"]
        );
        assert_eq!(located.hovered, 2);
    }

    #[test]
    fn hovering_a_schema_keeps_the_following_table() {
        let line = "SELECT app_key FROM omssync.shop_conf WHERE shop_nick=?";
        let column = utf16_len(&line[..line.find("omssync").unwrap()]);
        let located = locate_column(line, column).unwrap();
        assert_eq!(located.parts, vec!["omssync", "shop_conf"]);
        assert_eq!(located.hovered, 0);
        assert_eq!(located.end - located.start, "omssync".len() as u32);
    }

    #[test]
    fn a_single_line_php_sql_string_is_not_treated_as_a_string_literal() {
        let line = r#"$sql = "SELECT order_response FROM omssync.sync_order_info WHERE order_id='{$tid}'";"#;
        let column = utf16_len(&line[..line.find("omssync").unwrap()]);
        let located = locate_column(line, column).unwrap();
        assert_eq!(located.parts, vec!["omssync", "sync_order_info"]);
        assert_eq!(located.hovered, 0);

        // The SQL string literal `{$tid}` is still skipped.
        let tid_col = utf16_len(&line[..line.find("tid").unwrap()]);
        assert!(locate_column(line, tid_col).is_none());
    }

    #[test]
    fn field_prefix_splits_alias_and_typed_column() {
        let line = "SELECT s.party";
        let at = utf16_len(line) - 3;
        let found = field_prefix(line, at).unwrap();
        assert_eq!(found.qualifiers, vec!["s"]);
        assert_eq!(found.prefix, "pa");
        assert_eq!(&line[found.replace_start as usize..found.replace_end as usize], "party");
    }

    #[test]
    fn field_prefix_after_a_dot_lists_the_whole_table() {
        let line = "SELECT s.";
        let found = field_prefix(line, utf16_len(line)).unwrap();
        assert_eq!(found.qualifiers, vec!["s"]);
        assert!(found.prefix.is_empty());
        assert_eq!(found.replace_start, found.replace_end);
    }

    #[test]
    fn field_prefix_skips_table_names_aliases_and_strings() {
        assert!(field_prefix("FROM shop", utf16_len("FROM shop")).is_none());
        assert!(field_prefix("FROM shop s", utf16_len("FROM shop s")).is_none());
        assert!(field_prefix("0 AS qty", utf16_len("0 AS qty")).is_none());
        let quoted = "AND type != 'party'";
        assert!(field_prefix(quoted, utf16_len(quoted) - 1).is_none());
        assert!(field_prefix("$sql = $party", utf16_len("$sql = $party")).is_none());
        assert!(field_prefix("SELECT -- party", utf16_len("SELECT -- party")).is_none());
    }

    fn at_end_of(src: &str, line_index: usize, needle: &str) -> u32 {
        let line = src.lines().nth(line_index).unwrap();
        (line.find(needle).unwrap() + needle.len()) as u32
    }

    #[test]
    fn caret_before_the_methods_first_query_is_not_sql() {
        let src = "\
public function getPlatformOrderType($platformOrderId, $partyId)
{
    if
    $sql = \"SELECT order_from FROM oms.origin_order WHERE status = 'NOR'\";
}
";
        assert!(!caret_in_php_sql(src, 2, at_end_of(src, 2, "if")));
        assert!(caret_in_php_sql(src, 3, at_end_of(src, 3, "order_from")));
    }

    #[test]
    fn caret_on_the_same_line_before_the_quote_is_not_sql() {
        let src = "public function f()\n{\n    if ($sql = \"SELECT p FROM shop\");\n}\n";
        assert!(!caret_in_php_sql(src, 2, at_end_of(src, 2, "if")));
        assert!(caret_in_php_sql(src, 2, at_end_of(src, 2, "SELECT p")));
    }

    #[test]
    fn a_plain_string_before_the_query_is_not_sql() {
        let src = "<?php\n$name = \"party\";\n$sql = \"SELECT party_id FROM shop\";\n";
        assert!(!caret_in_php_sql(src, 1, at_end_of(src, 1, "party")));
        assert!(caret_in_php_sql(src, 2, at_end_of(src, 2, "party_id")));
    }

    #[test]
    fn concatenated_sql_fragments_stay_one_statement() {
        let src = "$sql = \"SELECT \"\n    . \"p FROM shop\";\n";
        assert!(caret_in_php_sql(src, 1, at_end_of(src, 1, "\"p")));
    }
}
