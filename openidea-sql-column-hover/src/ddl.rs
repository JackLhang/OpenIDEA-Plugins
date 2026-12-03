use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnMeta {
    pub schema: String,
    pub table: String,
    pub column: String,
    pub column_type: String,
    pub nullable: bool,
    #[serde(default, rename = "default")]
    pub default_value: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub extra: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
    #[serde(default)]
    pub ordinal: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub column_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableMeta {
    pub schema: String,
    pub table: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub create_options: String,
}

pub fn build_column_ddl(meta: &ColumnMeta) -> String {
    let mut parts = vec![meta.column_type.trim().to_ascii_lowercase()];
    parts.push(if meta.nullable {
        "null".to_owned()
    } else {
        "not null".to_owned()
    });
    if let Some(default) = &meta.default_value {
        parts.push(format!(
            "default {}",
            format_default(default, &meta.column_type)
        ));
    }
    let extra = format_extra(&meta.extra);
    if !extra.is_empty() {
        parts.push(extra);
    }
    if !meta.comment.is_empty() {
        parts.push(format!("comment {}", quote_sql(&meta.comment)));
    }
    format!(
        "alter table {}\n    add {} {};",
        meta.table,
        meta.column,
        parts.join(" ")
    )
}

pub fn hover_markdown(data_source: &str, meta: &ColumnMeta) -> String {
    let mut body = format!(
        "数据源: {}  \n架构: {}  \n表: {}  \n列: {}",
        escape_markdown(data_source),
        escape_markdown(&meta.schema),
        escape_markdown(&meta.table),
        escape_markdown(&meta.column),
    );
    if !meta.comment.is_empty() {
        body.push_str("\n\n");
        body.push_str(&escape_markdown(&format!("-- {}", meta.comment)));
    }
    body.push_str("\n\n```sql\n");
    body.push_str(&build_column_ddl(meta));
    body.push_str("\n```\n");
    body
}

pub fn table_hover_markdown(
    data_source: &str,
    table: &TableMeta,
    columns: &[&ColumnMeta],
) -> String {
    let mut body = format!(
        "数据源: {}  \n架构: {}  \n表: {}",
        escape_markdown(data_source),
        escape_markdown(&table.schema),
        escape_markdown(&table.table),
    );
    if let Some(summary) = table_summary(table) {
        body.push_str("\n\n");
        body.push_str(&escape_markdown(&summary));
    }
    body.push_str("\n\n```sql\n");
    body.push_str(&build_create_table(table, columns));
    body.push_str("\n```\n");
    body
}

fn table_summary(table: &TableMeta) -> Option<String> {
    let mut parts = Vec::new();
    if !table.comment.is_empty() {
        parts.push(table.comment.as_str());
    }
    if !table.create_options.is_empty() {
        parts.push(table.create_options.as_str());
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("-- {}", parts.join(" ")))
    }
}

pub fn build_create_table(table: &TableMeta, columns: &[&ColumnMeta]) -> String {
    let mut ordered: Vec<&ColumnMeta> = columns.to_vec();
    ordered.sort_by(|left, right| left.ordinal.cmp(&right.ordinal));
    let primary_keys: Vec<&str> = ordered
        .iter()
        .filter(|column| column.column_key.eq_ignore_ascii_case("PRI"))
        .map(|column| column.column.as_str())
        .collect();
    let inline_primary = primary_keys.len() == 1;
    let name_width = ordered
        .iter()
        .map(|column| column.column.len())
        .max()
        .unwrap_or(0);
    let aligned: Vec<&&ColumnMeta> = ordered
        .iter()
        .filter(|column| !(inline_primary && column.column_key.eq_ignore_ascii_case("PRI")))
        .collect();
    let type_width = aligned
        .iter()
        .map(|column| type_expr(column).len())
        .max()
        .unwrap_or(0);
    let default_width = aligned
        .iter()
        .map(|column| default_clause(column).len())
        .max()
        .unwrap_or(0);

    let mut groups: Vec<Vec<String>> = Vec::new();
    for column in &ordered {
        let nullability = if column.nullable { "null" } else { "not null" };
        let default_text = default_clause(column);
        let default_field = if default_width == 0 {
            String::new()
        } else {
            format!(" {:<default_width$}", default_text)
        };
        let comment = if column.comment.is_empty() {
            String::new()
        } else {
            format!(" comment {}", quote_sql(&column.comment))
        };
        let trailing = trailing_extra(&column.extra);
        let trailing = if trailing.is_empty() {
            String::new()
        } else {
            format!(" {trailing}")
        };
        let single_key = inline_primary && column.column_key.eq_ignore_ascii_case("PRI");
        if single_key {
            groups.push(vec![
                format!(
                    "    {:<name_width$} {}{comment}",
                    column.column,
                    type_expr(column)
                ),
                "        primary key".to_owned(),
            ]);
        } else {
            groups.push(vec![format!(
                "    {:<name_width$} {:<type_width$}{default_field} {nullability}{trailing}{comment}",
                column.column,
                type_expr(column)
            )]);
        }
    }
    if primary_keys.len() > 1 {
        groups.push(vec![format!(
            "    primary key ({})",
            primary_keys.join(", ")
        )]);
    }

    let mut body = String::new();
    for (index, group) in groups.iter().enumerate() {
        for (line_index, line) in group.iter().enumerate() {
            body.push_str(line);
            if line_index + 1 == group.len() && index + 1 != groups.len() {
                body.push(',');
            }
            body.push('\n');
        }
    }
    format!(
        "-- auto-generated definition\ncreate table {}\n(\n{}\n)",
        table.table,
        body.trim_end()
    )
}

fn type_expr(column: &ColumnMeta) -> String {
    let mut text = column.column_type.trim().to_ascii_lowercase();
    if format_extra(&column.extra)
        .split_whitespace()
        .any(|part| part == "auto_increment")
        && !text.contains("auto_increment")
    {
        text.push_str(" auto_increment");
    }
    text
}

fn default_clause(column: &ColumnMeta) -> String {
    match &column.default_value {
        Some(value) => format!("default {}", format_default(value, &column.column_type)),
        None => String::new(),
    }
}

fn trailing_extra(extra: &str) -> String {
    format_extra(extra)
        .split_whitespace()
        .filter(|part| *part != "auto_increment")
        .collect::<Vec<_>>()
        .join(" ")
}

fn format_default(value: &str, column_type: &str) -> String {
    let upper = value.to_ascii_uppercase();
    if upper == "NULL" {
        return "null".to_owned();
    }
    if upper == "CURRENT_TIMESTAMP" || upper.starts_with("CURRENT_TIMESTAMP(") {
        return value.to_ascii_lowercase();
    }
    if value.parse::<f64>().is_ok()
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.' || b == b'-')
        && is_numeric(column_type)
    {
        return value.to_owned();
    }
    if value.len() == 4 && value[..2].eq_ignore_ascii_case("b'") && value.ends_with('\'') {
        return value.to_ascii_lowercase();
    }
    quote_sql(value)
}

fn is_numeric(column_type: &str) -> bool {
    let lower = column_type.to_ascii_lowercase();
    [
        "int", "decimal", "float", "double", "bit", "bool", "numeric", "real",
    ]
    .iter()
    .any(|name| lower.contains(name))
}

fn format_extra(extra: &str) -> String {
    extra
        .split_whitespace()
        .filter(|part| !part.eq_ignore_ascii_case("DEFAULT_GENERATED"))
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn quote_sql(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub fn escape_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '`'
                | '*'
                | '_'
                | '{'
                | '}'
                | '['
                | ']'
                | '('
                | ')'
                | '#'
                | '+'
                | '.'
                | '!'
                | '|'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after_sale() -> ColumnMeta {
        ColumnMeta {
            schema: "oms".into(),
            table: "order_after_sale".into(),
            column: "order_after_sale_type".into(),
            column_type: "char(30)".into(),
            nullable: false,
            default_value: None,
            extra: String::new(),
            comment: "售后单类型 REFUND退款不退货 RETURN退货 EXCHANGE换货".into(),
            ordinal: 3,
            column_key: String::new(),
        }
    }

    fn column(
        name: &str,
        ordinal: u32,
        column_type: &str,
        nullable: bool,
        default_value: Option<&str>,
        extra: &str,
        column_key: &str,
        comment: &str,
    ) -> ColumnMeta {
        ColumnMeta {
            schema: "oms".into(),
            table: "order_after_sale".into(),
            column: name.into(),
            column_type: column_type.into(),
            nullable,
            default_value: default_value.map(str::to_owned),
            extra: extra.into(),
            comment: comment.into(),
            ordinal,
            column_key: column_key.into(),
        }
    }

    #[test]
    fn create_table_matches_the_table_hover_screenshot() {
        let table = TableMeta {
            schema: "oms".into(),
            table: "order_after_sale".into(),
            comment: "售后单".into(),
            create_options: "COLUMNAR=1".into(),
        };
        let columns = vec![
            column(
                "order_after_sale_id",
                1,
                "bigint unsigned",
                false,
                None,
                "auto_increment",
                "PRI",
                "",
            ),
            column("party_id", 2, "bigint", false, None, "", "", "业务组ID"),
            column(
                "order_after_sale_type",
                3,
                "char(30)",
                false,
                None,
                "",
                "",
                "售后单类型 REFUND退款不退货 RETURN退货 EXCHANGE换货",
            ),
            column(
                "sub_order_after_sale_type",
                4,
                "char(30)",
                true,
                Some("NONE"),
                "",
                "",
                "售后单子类型",
            ),
        ];
        let refs: Vec<&ColumnMeta> = columns.iter().collect();
        let ddl = build_create_table(&table, &refs);
        assert_eq!(
            ddl,
            "\
-- auto-generated definition
create table order_after_sale
(
    order_after_sale_id       bigint unsigned auto_increment
        primary key,
    party_id                  bigint                  not null comment '业务组ID',
    order_after_sale_type     char(30)                not null comment '售后单类型 REFUND退款不退货 RETURN退货 EXCHANGE换货',
    sub_order_after_sale_type char(30) default 'NONE' null comment '售后单子类型'
)"
        );
        let markdown = table_hover_markdown("pre", &table, &refs);
        assert!(markdown.contains("数据源: pre"));
        assert!(markdown.contains("架构: oms"));
        assert!(markdown.contains("表: order\\_after\\_sale"));
        assert!(markdown.contains("-- 售后单 COLUMNAR=1"));
        assert!(markdown.contains(&ddl));
    }

    #[test]
    fn ddl_matches_the_hover_screenshot() {
        assert_eq!(
            build_column_ddl(&after_sale()),
            "alter table order_after_sale\n    add order_after_sale_type char(30) not null comment '售后单类型 REFUND退款不退货 RETURN退货 EXCHANGE换货';"
        );
    }

    #[test]
    fn quotes_and_extra_are_included() {
        let mut meta = after_sale();
        meta.comment = "it's".into();
        meta.column_type = "INT UNSIGNED".into();
        meta.extra = "auto_increment".into();
        meta.default_value = Some("0".into());
        assert_eq!(
            build_column_ddl(&meta),
            "alter table order_after_sale\n    add order_after_sale_type int unsigned not null default 0 auto_increment comment 'it''s';"
        );
    }
}
