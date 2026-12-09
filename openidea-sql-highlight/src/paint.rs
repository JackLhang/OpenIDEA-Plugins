//! Find SQL text and mark keywords and table names.
//!
//! OpenIDEA paints semantic tokens with the active color scheme. Keyword
//! tokens are dropped, so keywords use the function-declaration colour (blue
//! in the dark scheme) and table names use the static-property colour
//! (purple, #c77dbb), which is drawn over the string colour.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Keyword,
    Table,
    /// Column / alias / other identifier (PhpStorm light-blue).
    Ident,
    /// SQL string literal including quotes (PhpStorm maroon).
    String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    WantTable,
    AfterTable,
    SkipAlias,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Word {
    Keyword,
    TableIntro,
    Ddl,
    TableWord,
    As,
}

pub fn marks(language: &str, text: &str) -> Vec<Mark> {
    let mut out = Vec::new();
    for (start, end) in sql_spans(language, text) {
        paint(&text[start..end], start, &mut out, false);
        if out.len() >= 60_000 {
            break;
        }
    }
    out
}

/// SQL span that contains `at`, if any.
pub fn sql_at(language: &str, text: &str, at: usize) -> Option<(usize, usize)> {
    sql_spans(language, text)
        .into_iter()
        .find(|(start, end)| *start <= at && at < *end)
}

/// Hover marks inside one SQL span (keywords, tables, idents, strings).
pub fn marks_in(language: &str, text: &str, span: (usize, usize)) -> Vec<Mark> {
    let (start, end) = span;
    if start >= end || end > text.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    paint(&text[start..end], start, &mut out, true);
    let _ = language;
    out
}

/// Split `[start, end)` into per-line byte ranges (decorations prefer one line).
#[cfg(test)]
pub fn line_slices(text: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let end = end.min(text.len());
    let start = start.min(end);
    let mut out = Vec::new();
    let mut i = start;
    while i < end {
        let line_end = text[i..end].find('\n').map(|n| i + n).unwrap_or(end);
        if line_end > i {
            out.push((i, line_end));
        }
        i = if line_end < end { line_end + 1 } else { end };
    }
    out
}

fn sql_spans(language: &str, text: &str) -> Vec<(usize, usize)> {
    if language.eq_ignore_ascii_case("sql") {
        return vec![(0, text.len())];
    }
    if language.eq_ignore_ascii_case("php") {
        return php_strings(text);
    }
    Vec::new()
}

/// Host keeps 32 SQL injection documents. Later ranges are dropped for sqls
/// and for the editor's embedded SQL highlighting.
const MAX_INJECTIONS: usize = 32;

/// PHP string interiors that look like SQL. `.sql` files are already SQL, so
/// injecting `sql` into them would be ignored. The host keeps at most 1,000
/// ranges per document.
pub fn injection_spans(language: &str, text: &str) -> Vec<(usize, usize)> {
    if !language.eq_ignore_ascii_case("php") {
        return Vec::new();
    }
    // Prefer concatenations, then `$sql = "..."; $next = "` bridges, and only
    // then wider quote gaps — so a method's `$sql =` stays outside the SQL
    // range when there is room under the 32-document budget.
    let mut spans = pack_injections(text.as_bytes(), php_strings(text), MAX_INJECTIONS);
    spans.truncate(1_000);
    spans
}

/// Always join concatenations (`" . "`). Join costlier gaps only while over `limit`.
fn pack_injections(bytes: &[u8], spans: Vec<(usize, usize)>, limit: usize) -> Vec<(usize, usize)> {
    let mut spans = merge_cost_at_most(bytes, spans, 0);
    while spans.len() > limit {
        let before = spans.len();
        spans = merge_one_cheapest(bytes, spans, 1);
        if spans.len() == before {
            break;
        }
    }
    spans
}

fn merge_cost_at_most(
    bytes: &[u8],
    spans: Vec<(usize, usize)>,
    max_cost: u8,
) -> Vec<(usize, usize)> {
    let Some((mut start, mut end)) = spans.first().copied() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(spans.len());
    for &(next_start, next_end) in spans.iter().skip(1) {
        if gap_merge_cost(&bytes[end..next_start]) <= max_cost {
            end = next_end;
        } else {
            out.push((start, end));
            start = next_start;
            end = next_end;
        }
    }
    out.push((start, end));
    out
}

fn merge_one_cheapest(bytes: &[u8], mut spans: Vec<(usize, usize)>, min_cost: u8) -> Vec<(usize, usize)> {
    let mut best: Option<(usize, u8)> = None;
    for i in 0..spans.len().saturating_sub(1) {
        let cost = gap_merge_cost(&bytes[spans[i].1..spans[i + 1].0]);
        if cost < min_cost || cost == 255 {
            continue;
        }
        if best.is_none_or(|(_, c)| cost < c) {
            best = Some((i, cost));
            if cost == min_cost {
                break;
            }
        }
    }
    if let Some((i, _)) = best {
        spans[i].1 = spans[i + 1].1;
        spans.remove(i + 1);
    }
    spans
}

fn gap_merge_cost(gap: &[u8]) -> u8 {
    let (Some(&quote), Some(&last)) = (gap.first(), gap.last()) else {
        return 255;
    };
    if (quote != b'"' && quote != b'\'') || last != quote {
        return 255;
    }
    if gap.iter().filter(|byte| **byte == quote).count() != 2 {
        return 255;
    }
    let middle: Vec<u8> = gap[1..gap.len() - 1]
        .iter()
        .copied()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    if middle == b"." {
        return 0;
    }
    if assignment_bridge(&middle) {
        return 1;
    }
    // A method / block between queries: merging swallows the PHP caret.
    if middle.contains(&b'{')
        || middle.contains(&b'}')
        || byte_word(&middle, b"function")
        || byte_word(&middle, b"class")
    {
        return 200;
    }
    50
}

fn assignment_bridge(middle: &[u8]) -> bool {
    if middle.first() != Some(&b';') {
        return false;
    }
    let rest = &middle[1..];
    if rest.first() != Some(&b'$') {
        return false;
    }
    let mut i = 1;
    if i >= rest.len() || !(rest[i].is_ascii_alphabetic() || rest[i] == b'_') {
        return false;
    }
    i += 1;
    while i < rest.len() && (rest[i].is_ascii_alphanumeric() || rest[i] == b'_') {
        i += 1;
    }
    &rest[i..] == b"="
}

fn byte_word(hay: &[u8], word: &[u8]) -> bool {
    let mut i = 0;
    while i + word.len() <= hay.len() {
        if hay[i..i + word.len()].eq_ignore_ascii_case(word) {
            let before_ok = i == 0 || !(hay[i - 1].is_ascii_alphanumeric() || hay[i - 1] == b'_');
            let after = i + word.len();
            let after_ok = after == hay.len() || !(hay[after].is_ascii_alphanumeric() || hay[after] == b'_');
            if before_ok && after_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn php_strings(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = line_end(bytes, i);
            continue;
        }
        if bytes[i] == b'#' {
            i = line_end(bytes, i);
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = block_comment_end(bytes, i);
            continue;
        }
        if bytes[i] == b'\'' {
            let (end, interior) = quoted(bytes, i, b'\'');
            keep_sql(text, interior, &mut out);
            i = end;
            continue;
        }
        if bytes[i] == b'"' {
            let (end, interior) = quoted(bytes, i, b'"');
            keep_sql(text, interior, &mut out);
            i = end;
            continue;
        }
        if bytes[i..].starts_with(b"<<<") {
            if let Some((end, interior)) = heredoc(bytes, i) {
                keep_sql(text, interior, &mut out);
                i = end;
                continue;
            }
        }
        i += utf8_len(bytes, i);
    }
    out
}

fn keep_sql(text: &str, interior: (usize, usize), out: &mut Vec<(usize, usize)>) {
    let (start, end) = interior;
    if end > start && looks_like_sql(&text[start..end]) {
        out.push((start, end));
    }
}

fn looks_like_sql(text: &str) -> bool {
    text.len() >= 12
        && has_word(
            text,
            &[
                "select", "insert", "update", "delete", "alter", "create", "drop", "with",
                "replace", "truncate",
            ],
        )
        && has_word(
            text,
            &["from", "into", "table", "set", "join", "where", "values"],
        )
}

fn has_word(text: &str, words: &[&str]) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if is_ident_start(bytes[i]) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            if words
                .iter()
                .any(|word| text[start..i].eq_ignore_ascii_case(word))
            {
                return true;
            }
            continue;
        }
        i += utf8_len(bytes, i);
    }
    false
}

fn paint(sql: &str, base: usize, out: &mut Vec<Mark>, rich: bool) {
    let bytes = sql.as_bytes();
    let mut i = 0;
    let mut mode = Mode::Normal;
    let mut ddl = false;
    while i < bytes.len() && out.len() < 60_000 {
        let ch = bytes[i];
        if ch.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if ch == b'-' && bytes.get(i + 1) == Some(&b'-') {
            i = line_end(bytes, i);
            continue;
        }
        if ch == b'#' {
            i = line_end(bytes, i);
            continue;
        }
        if ch == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = block_comment_end(bytes, i);
            continue;
        }
        if ch == b'\'' || ch == b'"' {
            let quote_at = i;
            let (end, _) = quoted(bytes, i, ch);
            if rich {
                push(out, base + quote_at, base + end, Kind::String);
            }
            i = end;
            mode = if mode == Mode::WantTable {
                mode
            } else {
                Mode::Normal
            };
            continue;
        }
        if ch == b'$' {
            i = skip_php_var(bytes, i);
            continue;
        }
        if ch == b',' && mode == Mode::AfterTable {
            mode = Mode::WantTable;
            i += 1;
            continue;
        }
        if ch == b'`' {
            if let Some((start, end, next)) = backtick(bytes, i) {
                i = take_name(sql, base, start, end, next, &mut mode, out, rich);
                continue;
            }
        }
        if is_ident_start(ch) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            match word_kind(&sql[start..i]) {
                Some(kind) => {
                    push(out, base + start, base + i, Kind::Keyword);
                    match kind {
                        Word::Ddl => {
                            ddl = true;
                            mode = Mode::Normal;
                        }
                        Word::TableWord if ddl => {
                            ddl = false;
                            mode = Mode::WantTable;
                        }
                        Word::As if mode == Mode::AfterTable => mode = Mode::SkipAlias,
                        Word::TableIntro => {
                            ddl = false;
                            mode = Mode::WantTable;
                        }
                        _ => {
                            ddl = false;
                            mode = Mode::Normal;
                        }
                    }
                }
                None => i = take_name(sql, base, start, i, i, &mut mode, out, rich),
            }
            continue;
        }
        if !matches!(ch, b'.' | b'(') {
            if mode == Mode::WantTable && ch != b',' {
                mode = Mode::Normal;
            }
            if mode == Mode::AfterTable {
                mode = Mode::Normal;
            }
        }
        i += 1;
    }
}

fn take_name(
    sql: &str,
    base: usize,
    start: usize,
    end: usize,
    next: usize,
    mode: &mut Mode,
    out: &mut Vec<Mark>,
    rich: bool,
) -> usize {
    match *mode {
        Mode::WantTable => {
            push(out, base + start, base + end, Kind::Table);
            if let Some((more_start, more_end, after)) = dotted_name(sql.as_bytes(), end) {
                push(out, base + more_start, base + more_end, Kind::Table);
                *mode = Mode::AfterTable;
                return after;
            }
            *mode = Mode::AfterTable;
            next
        }
        Mode::SkipAlias => {
            if rich {
                push(out, base + start, base + end, Kind::Ident);
            }
            *mode = Mode::AfterTable;
            next
        }
        _ => {
            if !rich {
                return next;
            }
            push(out, base + start, base + end, Kind::Ident);
            let mut at = end;
            while let Some((more_start, more_end, after)) = dotted_name(sql.as_bytes(), at) {
                push(out, base + more_start, base + more_end, Kind::Ident);
                at = after;
            }
            at
        }
    }
}

fn dotted_name(bytes: &[u8], mut i: usize) -> Option<(usize, usize, usize)> {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) != Some(&b'.') {
        return None;
    }
    i += 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'`' {
        return backtick(bytes, i).map(|(start, end, next)| (start, end, next));
    }
    if !is_ident_start(bytes[i]) {
        return None;
    }
    let start = i;
    i += 1;
    while i < bytes.len() && is_ident_continue(bytes[i]) {
        i += 1;
    }
    Some((start, i, i))
}

fn word_kind(word: &str) -> Option<Word> {
    let lower = word.to_ascii_lowercase();
    Some(match lower.as_str() {
        "from" | "join" | "straight_join" | "into" | "update" => Word::TableIntro,
        "create" | "alter" | "drop" | "rename" | "truncate" => Word::Ddl,
        "table" => Word::TableWord,
        "as" => Word::As,
        "select" | "where" | "and" | "or" | "not" | "in" | "is" | "null" | "on" | "using"
        | "insert" | "values" | "set" | "delete" | "add" | "index" | "primary" | "key"
        | "constraint" | "default" | "comment" | "distinct" | "group" | "by" | "order"
        | "having" | "limit" | "offset" | "union" | "all" | "exists" | "between" | "like"
        | "case" | "when" | "then" | "else" | "end" | "asc" | "desc" | "if" | "true" | "false"
        | "with" | "recursive" | "replace" | "ignore" | "duplicate" | "over" | "partition"
        |         "window" | "rows" | "range" | "for" | "share" | "lock" | "natural" | "left" | "right"
        | "inner" | "outer" | "cross" | "full" | "unique" | "foreign" | "references" | "column"
        | "database" | "schema" | "view" | "unsigned" | "count" | "sum" | "ifnull" | "nullif"
        | "coalesce" | "concat" | "group_concat" | "cast" | "convert" | "trim" => Word::Keyword,
        _ => return None,
    })
}

fn push(out: &mut Vec<Mark>, start: usize, end: usize, kind: Kind) {
    if end > start {
        out.push(Mark { start, end, kind });
    }
}

fn quoted(bytes: &[u8], start: usize, quote: u8) -> (usize, (usize, usize)) {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1 + usize::from(i + 1 < bytes.len());
            continue;
        }
        if bytes[i] == quote {
            return (i + 1, (start + 1, i));
        }
        i += utf8_len(bytes, i);
    }
    (bytes.len(), (start + 1, bytes.len()))
}

fn heredoc(bytes: &[u8], start: usize) -> Option<(usize, (usize, usize))> {
    let mut i = start + 3;
    let quoted = matches!(bytes.get(i), Some(b'\'' | b'"'));
    let quote = if quoted { bytes[i] } else { 0 };
    if quoted {
        i += 1;
    }
    if i >= bytes.len() || !is_ident_start(bytes[i]) {
        return None;
    }
    let label_start = i;
    i += 1;
    while i < bytes.len() && is_ident_continue(bytes[i]) {
        i += 1;
    }
    let label = &bytes[label_start..i];
    if quoted {
        if bytes.get(i) != Some(&quote) {
            return None;
        }
        i += 1;
    }
    if bytes.get(i) != Some(&b'\n') && bytes.get(i) != Some(&b'\r') {
        return None;
    }
    i = line_end(bytes, i);
    let body = i;
    while i < bytes.len() {
        let line_start = i;
        let line_end_at = eol(bytes, i);
        let line = trim_ascii(&bytes[line_start..line_end_at]);
        if line == label {
            return Some((line_end(bytes, line_start), (body, line_start)));
        }
        i = line_end(bytes, line_start);
    }
    None
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |i| i + 1);
    &bytes[start..end]
}

fn skip_php_var(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    if bytes.get(i) == Some(&b'{') {
        return skip_until(bytes, i + 1, b'}');
    }
    if i < bytes.len() && is_ident_start(bytes[i]) {
        i += 1;
        while i < bytes.len() && is_ident_continue(bytes[i]) {
            i += 1;
        }
    }
    i
}

fn backtick(bytes: &[u8], start: usize) -> Option<(usize, usize, usize)> {
    let mut i = start + 1;
    let name = i;
    while i < bytes.len() && bytes[i] != b'`' {
        i += utf8_len(bytes, i);
    }
    if bytes.get(i) != Some(&b'`') || i == name {
        return None;
    }
    Some((name, i, i + 1))
}

fn block_comment_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 2;
    while i + 1 < bytes.len() {
        if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            return i + 2;
        }
        i += utf8_len(bytes, i);
    }
    bytes.len()
}

fn line_end(bytes: &[u8], start: usize) -> usize {
    match bytes[start..].iter().position(|&b| b == b'\n') {
        Some(i) => start + i + 1,
        None => bytes.len(),
    }
}

fn eol(bytes: &[u8], start: usize) -> usize {
    bytes[start..]
        .iter()
        .position(|&b| b == b'\n' || b == b'\r')
        .map_or(bytes.len(), |i| start + i)
}

fn skip_until(bytes: &[u8], start: usize, end: u8) -> usize {
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == end {
            return i + 1;
        }
        i += utf8_len(bytes, i);
    }
    bytes.len()
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn utf8_len(bytes: &[u8], i: usize) -> usize {
    match bytes.get(i).copied() {
        Some(b) if b < 0x80 => 1,
        Some(b) if b < 0xE0 => 2,
        Some(b) if b < 0xF0 => 3,
        Some(_) => 4,
        None => 1,
    }
    .min(bytes.len() - i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slice<'a>(text: &'a str, mark: &Mark) -> &'a str {
        &text[mark.start..mark.end]
    }

    #[test]
    fn colors_keywords_and_the_qualified_table_but_not_the_alias() {
        let text = "\
$sql = \"
    SELECT oas.order_after_sale_type
    FROM oms.order_after_sale oas
    WHERE oas.order_after_sale_type != 'EXCHANGE'
\";
";
        let found = marks("php", text);
        let words: Vec<_> = found
            .iter()
            .map(|mark| (slice(text, mark), mark.kind))
            .collect();
        assert!(words.contains(&("SELECT", Kind::Keyword)));
        assert!(words.contains(&("FROM", Kind::Keyword)));
        assert!(words.contains(&("WHERE", Kind::Keyword)));
        assert!(words.contains(&("oms", Kind::Table)));
        assert!(words.contains(&("order_after_sale", Kind::Table)));
        assert!(!words.iter().any(|(word, _)| *word == "oas"));
        assert!(!words.iter().any(|(word, _)| *word == "EXCHANGE"));
        assert!(
            !words
                .iter()
                .any(|(word, _)| *word == "order_after_sale_type")
        );
    }

    #[test]
    fn an_update_names_the_table_before_set() {
        let text = "UPDATE omssync.shop_conf SET app_key = 1\n";
        let found = marks("sql", text);
        let words: Vec<_> = found
            .iter()
            .map(|mark| (slice(text, mark), mark.kind))
            .collect();
        assert_eq!(
            words,
            vec![
                ("UPDATE", Kind::Keyword),
                ("omssync", Kind::Table),
                ("shop_conf", Kind::Table),
                ("SET", Kind::Keyword),
            ]
        );
    }

    #[test]
    fn a_plain_php_string_is_left_alone() {
        let text = "$name = \"select this label\";\n";
        assert!(marks("php", text).is_empty());
        assert!(injection_spans("php", text).is_empty());
    }

    #[test]
    fn sql_at_finds_the_query_under_the_caret() {
        let text = "$sql = \"SELECT id FROM oms.t WHERE id = 1\";\n";
        let inside = text.find("FROM").unwrap();
        let span = sql_at("php", text, inside).expect("sql");
        assert!(text[span.0..span.1].starts_with("SELECT"));
        assert!(sql_at("php", text, text.find('$').unwrap()).is_none());
        let marks = marks_in("php", text, span);
        assert!(marks.iter().any(|m| &text[m.start..m.end] == "SELECT"));
        assert_eq!(line_slices("a\nbc\n", 0, 5), vec![(0, 1), (2, 4)]);
    }

    #[test]
    fn hover_marks_match_phpstorm_token_kinds() {
        let text = r#"SELECT blso.name FROM oms.shop s WHERE s.id = 'EXSO'"#;
        let span = (0, text.len());
        let found: Vec<_> = marks_in("sql", text, span)
            .into_iter()
            .map(|m| (&text[m.start..m.end], m.kind))
            .collect();
        assert!(found.contains(&("SELECT", Kind::Keyword)));
        assert!(found.contains(&("FROM", Kind::Keyword)));
        assert!(found.contains(&("WHERE", Kind::Keyword)));
        assert!(found.contains(&("oms", Kind::Table)));
        assert!(found.contains(&("shop", Kind::Table)));
        assert!(found.contains(&("blso", Kind::Ident)));
        assert!(found.contains(&("name", Kind::Ident)));
        assert!(found.contains(&("s", Kind::Ident)));
        assert!(found.contains(&("'EXSO'", Kind::String)));
    }

    #[test]
    fn adjacent_assignments_stay_separate_so_php_before_sql_is_not_injected() {
        let text = r#"
$a = "SELECT id FROM oms.t WHERE id = 1";
public function getPlatformOrderType($platformOrderId, $partyId)
{
    if
    $b = "SELECT order_from FROM oms.origin_order WHERE party_id = $partyId AND name = 'x'";
}
"#;
        let spans = injection_spans("php", text);
        assert_eq!(spans.len(), 2, "{spans:?}");
        let (start, end) = spans[1];
        assert!(text[start..end].starts_with("SELECT order_from"), "{}", &text[start..end]);
        let if_at = text.find("\n    if\n").unwrap();
        assert!(
            spans.iter().all(|(s, e)| if_at < *s || if_at >= *e),
            "php before the query was injected: {spans:?}"
        );
        let found = marks("php", text);
        let words: Vec<_> = found.iter().map(|mark| slice(text, mark)).collect();
        assert!(words.contains(&"SELECT"));
        assert!(!words.iter().any(|word| *word == "party_id"));
    }

    #[test]
    fn a_concatenated_query_still_shares_one_injection() {
        let text = r#"$sql = "SELECT id FROM oms.t WHERE id = 1"
    . "SELECT name FROM oms.u WHERE id = 2";
"#;
        let spans = injection_spans("php", text);
        assert_eq!(spans.len(), 1, "{spans:?}");
        let (start, end) = spans[0];
        assert!(text[start..end].contains("SELECT id"));
        assert!(text[start..end].contains("SELECT name"));
    }

    #[test]
    fn assignment_bridge_merges_only_when_the_budget_requires_it() {
        let text = r#"
$a = "SELECT id FROM oms.t WHERE id = 1";
$b = "SELECT name FROM oms.u WHERE id = 2";
"#;
        assert_eq!(injection_spans("php", text).len(), 2, "two statements fit under the budget");
        let many = (0..40)
            .map(|i| format!(r#"$q{i} = "SELECT id FROM oms.t{i} WHERE id = 1";"#))
            .collect::<Vec<_>>()
            .join("\n");
        let spans = injection_spans("php", &many);
        assert!(spans.len() <= MAX_INJECTIONS, "{}", spans.len());
        assert!(spans.len() < 40, "assignment bridges should pack the file");
    }

    #[test]
    fn a_quote_inside_the_php_between_queries_keeps_them_apart() {
        let text = r#"
$a = "SELECT id FROM oms.t WHERE id = 1";
$msg = "no";
$b = "SELECT name FROM oms.u WHERE id = 2";
"#;
        assert_eq!(injection_spans("php", text).len(), 2);
    }

    #[test]
    fn php_sql_strings_are_injected_for_sqls() {
        let text = "\
$sql = \"SELECT id FROM oms.order_after_sale WHERE id = 1\";
$name = \"select this label\";
";
        let spans = injection_spans("php", text);
        assert_eq!(spans.len(), 1);
        let (start, end) = spans[0];
        assert!(text[start..end].contains("SELECT"));
        assert!(text[start..end].contains("order_after_sale"));
        assert!(!text[start..end].contains("$sql"));
        assert!(injection_spans("sql", "SELECT id FROM t").is_empty());
    }

    #[test]
    fn laneige_platform_order_sql_is_coloured_in_the_file() {
        let text = include_str!("../../../omsbrand/library/Laneige/LaneigeOmsBrandLib.php");
        let needle = "SELECT order_from FROM oms.origin_order";
        let at = text.find(needle).expect("sql missing");
        let spans = injection_spans("php", text);
        let index = spans
            .iter()
            .position(|(start, end)| *start <= at && at < *end)
            .expect("sql not injected");
        let (start, end) = spans[index];
        assert!(
            text[start..end].starts_with("SELECT order_from"),
            "php before the query was injected: {}",
            &text[start..end.min(start + 80)]
        );
        assert!(
            text[start..end].contains("MANUAL"),
            "truncated span {}",
            &text[start..end]
        );
        assert!(
            index < MAX_INJECTIONS,
            "injection {index} of {} is past the {MAX_INJECTIONS} documents the host keeps",
            spans.len()
        );
        let found = marks("php", text);
        let mut overlap = None;
        for (i, mark) in found.iter().enumerate() {
            if let Some(prev) = found[..i].iter().find(|p| mark.start < p.end && p.start < mark.end)
            {
                overlap = Some((*prev, *mark));
                break;
            }
        }
        assert!(overlap.is_none(), "overlap {overlap:?}");
        let words: Vec<_> = found
            .iter()
            .filter(|mark| mark.start >= start && mark.end <= end)
            .map(|mark| &text[mark.start..mark.end])
            .collect();
        for word in ["SELECT", "FROM", "WHERE", "AND", "oms", "origin_order"] {
            assert!(
                words.contains(&word),
                "span #{index}/{} missing {word} in {words:?}",
                spans.len()
            );
        }
    }

    #[test]
    fn a_php_variable_and_backtick_column_stay_inside_the_statement() {
        let text = r#"$sql = "SELECT order_from FROM oms.origin_order  WHERE party_id = $partyId AND platform_order_id ='$platformOrderId' AND `status` = 'NORMAL' AND order_from != 'MANUAL'";"#;
        let spans = injection_spans("php", text);
        assert_eq!(spans.len(), 1, "{spans:?} text={text:?}");
        let (start, end) = spans[0];
        let sql = &text[start..end];
        assert!(
            sql.contains("MANUAL") && sql.starts_with("SELECT"),
            "span={sql:?}"
        );
        let found = marks("php", text);
        let words: Vec<_> = found.iter().map(|mark| slice(text, mark)).collect();
        for word in ["SELECT", "FROM", "WHERE", "AND", "oms", "origin_order"] {
            assert!(words.contains(&word), "missing {word} in {words:?}");
        }
        assert!(!words.iter().any(|word| word.contains('$')));
        assert!(!words.contains(&"status"));
        assert!(!words.contains(&"NORMAL"));
        assert!(!words.contains(&"MANUAL"));
    }

    #[test]
    fn a_select_with_count_sum_and_ifnull_is_coloured() {
        let text = "\
$checkNotSkuNumberId = \"SELECT
    count(1) as goodsNum, sum(IF(IFNULL(s.sku_number_id, '') = '' OR g.goods_custom_cid IN ($goodsCustomId), 1,0)) as notSkuNumberIdNum
FROM oms.origin_order_goods oog
INNER JOIN oms.order_goods og ON og.origin_order_goods_id=oog.origin_order_goods_id
INNER JOIN oms.sku s ON s.sku_id=og.sku_id
INNER JOIN oms.goods g ON g.goods_id = s.goods_id
WHERE oog.platform_order_goods_id = ?\";
";
        let found = marks("php", text);
        let words: Vec<_> = found.iter().map(|mark| slice(text, mark)).collect();
        for word in [
            "SELECT", "count", "sum", "IF", "IFNULL", "OR", "IN", "FROM", "INNER", "JOIN", "ON",
            "WHERE",
        ] {
            assert!(words.contains(&word), "missing {word} in {words:?}");
        }
        for table in ["oms", "origin_order_goods", "order_goods", "sku", "goods"] {
            assert!(
                words.iter().any(|word| *word == table),
                "missing table {table} in {words:?}"
            );
        }
        for plain in ["goodsNum", "oog", "og", "s", "g", "sku_number_id", "goods_custom_cid"] {
            assert!(!words.contains(&plain), "{plain} should stay plain");
        }
    }
}
