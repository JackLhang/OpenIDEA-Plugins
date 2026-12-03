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
        paint(&text[start..end], start, &mut out);
        if out.len() >= 60_000 {
            break;
        }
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

/// PHP string interiors that look like SQL. `.sql` files are already SQL, so
/// injecting `sql` into them would be ignored. The host keeps at most 1,000
/// ranges per document.
pub fn injection_spans(language: &str, text: &str) -> Vec<(usize, usize)> {
    if !language.eq_ignore_ascii_case("php") {
        return Vec::new();
    }
    // The host gives each range its own SQL document and keeps 32 of them.
    // A PHP file full of queries overflows that, and every statement after the
    // 32nd is left as a plain PHP string. Two SQL strings separated only by
    // `";  ...  $next = "` are one quoted gap, so they can share a document
    // and the later statement is still highlighted.
    let mut spans = merge_quoted_gaps(text.as_bytes(), php_strings(text));
    spans.truncate(1_000);
    spans
}

/// Join SQL spans when the only text between them is one PHP quote pair:
/// the closing quote of the previous string and the opening quote of the next.
fn merge_quoted_gaps(bytes: &[u8], spans: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    let Some((mut start, mut end)) = spans.first().copied() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(spans.len());
    for &(next_start, next_end) in spans.iter().skip(1) {
        if quoted_gap(&bytes[end..next_start]) {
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

fn quoted_gap(gap: &[u8]) -> bool {
    let (Some(&quote), Some(&last)) = (gap.first(), gap.last()) else {
        return false;
    };
    if (quote != b'"' && quote != b'\'') || last != quote {
        return false;
    }
    gap.iter().filter(|byte| **byte == quote).count() == 2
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

fn paint(sql: &str, base: usize, out: &mut Vec<Mark>) {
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
            i = quoted(bytes, i, ch).0;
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
                i = take_name(sql, base, start, end, next, &mut mode, out);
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
                None => i = take_name(sql, base, start, i, i, &mut mode, out),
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
            *mode = Mode::AfterTable;
            next
        }
        _ => next,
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
    fn adjacent_php_strings_share_one_injection_so_the_later_query_is_kept() {
        let text = r#"
$a = "SELECT id FROM oms.t WHERE id = 1";
$b = "SELECT order_from FROM oms.origin_order WHERE party_id = $partyId AND name = 'x'";
"#;
        let spans = injection_spans("php", text);
        assert_eq!(spans.len(), 1, "{spans:?}");
        let (start, end) = spans[0];
        assert!(text[start..end].contains("SELECT id"));
        assert!(text[start..end].contains("party_id"));
        let found = marks("php", text);
        let words: Vec<_> = found.iter().map(|mark| slice(text, mark)).collect();
        assert!(words.contains(&"SELECT"));
        assert!(!words.iter().any(|word| *word == "party_id"));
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
        let text = include_str!("../../../library/Laneige/LaneigeOmsBrandLib.php");
        let needle = "SELECT order_from FROM oms.origin_order";
        let at = text.find(needle).expect("sql missing");
        let spans = injection_spans("php", text);
        let index = spans
            .iter()
            .position(|(start, end)| *start <= at && at < *end)
            .expect("sql not injected");
        let (start, end) = spans[index];
        assert!(
            text[start..end].contains("MANUAL"),
            "truncated span {}",
            &text[start..end]
        );
        assert!(
            index < 32,
            "injection {index} of {} is past the 32 documents the host keeps",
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
