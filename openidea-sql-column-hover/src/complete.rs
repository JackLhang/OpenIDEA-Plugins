use std::collections::HashSet;

use openidea_plugin::providers::{CompletionItem, CompletionKind};
use openidea_plugin::{Position, Range};

use crate::catalog::Catalog;
use crate::ddl::ColumnMeta;
use crate::sql_ref::{FieldPrefix, TableRef, extract_statement, field_prefix, is_sql_context, parse_tables};

const MAX_ITEMS: usize = 200;

pub fn items(text: &str, line: u32, character: u32, catalog: &Catalog) -> Vec<CompletionItem> {
    let Some(row) = text
        .split('\n')
        .nth(line as usize)
        .map(|row| row.trim_end_matches('\r'))
    else {
        return Vec::new();
    };
    let Some(prefix) = field_prefix(row, character) else {
        return Vec::new();
    };
    if prefix.qualifiers.is_empty() && prefix.prefix.is_empty() {
        return Vec::new();
    }
    let statement = statement_at(text, line);
    let tables = parse_tables(&statement);
    if !in_sql(&statement, &prefix, &tables, catalog) {
        return Vec::new();
    }
    columns_matching(catalog, &tables, &prefix.qualifiers, &prefix.prefix)
        .into_iter()
        .take(MAX_ITEMS)
        .map(|column| completion_item(line, &prefix, column))
        .collect()
}

fn completion_item(line: u32, prefix: &FieldPrefix, column: &ColumnMeta) -> CompletionItem {
    let mut item = CompletionItem::new(&column.column, CompletionKind::Field);
    item.detail = Some(field_detail(column));
    item.replace = Some(Range::new(
        Position::new(line, prefix.replace_start),
        Position::new(line, prefix.replace_end),
    ));
    item.sort_text = Some(format!(
        "{:05}-{}",
        column.ordinal,
        column.column.to_ascii_lowercase()
    ));
    item.filter_text = Some(column.column.clone());
    item
}

pub fn field_detail(column: &ColumnMeta) -> String {
    if column.comment.is_empty() {
        format!("{} [{}]", column.table, column.column_type)
    } else {
        format!(
            "{} [{}] -- {}",
            column.table, column.column_type, column.comment
        )
    }
}

fn in_sql(statement: &str, prefix: &FieldPrefix, tables: &[TableRef], catalog: &Catalog) -> bool {
    if is_sql_context(statement, &[]) {
        return true;
    }
    !resolve_targets(&prefix.qualifiers, tables, catalog).is_empty()
}

fn statement_at(text: &str, line: u32) -> String {
    let lines: Vec<String> = text
        .split('\n')
        .map(|row| row.trim_end_matches('\r').to_owned())
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let cursor = (line as usize).min(lines.len() - 1);
    extract_statement(&lines, cursor)
}

fn columns_matching<'a>(
    catalog: &'a Catalog,
    tables: &[TableRef],
    qualifiers: &[String],
    prefix: &str,
) -> Vec<&'a ColumnMeta> {
    let targets = resolve_targets(qualifiers, tables, catalog);
    if targets.is_empty() {
        return Vec::new();
    }
    let prefix = prefix.to_ascii_lowercase();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (schema, table) in targets {
        let columns = if let Some(schema) = schema {
            catalog.columns_of(&schema, &table)
        } else {
            catalog.columns_named(&table)
        };
        for column in columns {
            if !prefix.is_empty() && !column.column.to_ascii_lowercase().starts_with(&prefix) {
                continue;
            }
            let key = format!(
                "{}.{}.{}",
                column.schema.to_ascii_lowercase(),
                column.table.to_ascii_lowercase(),
                column.column.to_ascii_lowercase()
            );
            if seen.insert(key) {
                out.push(column);
            }
        }
    }
    out.truncate(MAX_ITEMS);
    out
}

fn resolve_targets(
    qualifiers: &[String],
    tables: &[TableRef],
    catalog: &Catalog,
) -> Vec<(Option<String>, String)> {
    if qualifiers.len() >= 2 {
        let schema = qualifiers[qualifiers.len() - 2].clone();
        let table = qualifiers[qualifiers.len() - 1].clone();
        return vec![(Some(schema), table)];
    }
    if qualifiers.len() == 1 {
        let name = &qualifiers[0];
        let alias_hits: Vec<&TableRef> = tables
            .iter()
            .filter(|table| {
                table
                    .alias
                    .as_ref()
                    .is_some_and(|alias| alias.eq_ignore_ascii_case(name))
            })
            .collect();
        let chosen: Vec<&TableRef> = if !alias_hits.is_empty() {
            alias_hits
        } else {
            tables
                .iter()
                .filter(|table| table.table.eq_ignore_ascii_case(name))
                .collect()
        };
        if !chosen.is_empty() {
            return chosen
                .into_iter()
                .map(|table| (table.schema.clone(), table.table.clone()))
                .collect();
        }
        return catalog
            .tables_named(name)
            .into_iter()
            .take(4)
            .map(|table| (Some(table.schema.clone()), table.table.clone()))
            .collect();
    }
    tables
        .iter()
        .map(|table| (table.schema.clone(), table.table.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, comment: &str, ordinal: u32) -> ColumnMeta {
        ColumnMeta {
            schema: "oms".into(),
            table: "shop".into(),
            column: name.into(),
            column_type: "bigint(20)".into(),
            nullable: false,
            default_value: None,
            extra: String::new(),
            comment: comment.into(),
            ordinal,
            column_key: String::new(),
        }
    }

    fn shop() -> Catalog {
        Catalog::from_columns(vec![
            column("id", "主键", 1),
            column("party_id", "业务组id", 2),
            column("parent_shop_id", "父店铺id", 3),
            column("pre_sale_supervisor_id", "售前主管", 4),
        ])
    }

    #[test]
    fn alias_prefix_matches_the_screenshot() {
        let sql = "SELECT s.p\nFROM shop s\n";
        let found = items(sql, 0, 10, &shop());
        assert_eq!(
            found
                .iter()
                .map(|item| item.label.as_str())
                .collect::<Vec<_>>(),
            vec!["party_id", "parent_shop_id", "pre_sale_supervisor_id"]
        );
        assert_eq!(
            found[0].detail.as_deref(),
            Some("shop [bigint(20)] -- 业务组id")
        );
        assert_eq!(
            found[1].detail.as_deref(),
            Some("shop [bigint(20)] -- 父店铺id")
        );
        assert_eq!(
            found[2].detail.as_deref(),
            Some("shop [bigint(20)] -- 售前主管")
        );
        assert_eq!(found[0].insert_text, "party_id");
        assert_eq!(found[0].filter_text.as_deref(), Some("party_id"));
        let replace = found[0].replace.unwrap();
        assert_eq!(replace.start.character, 9);
        assert_eq!(replace.end.character, 10);
    }

    #[test]
    fn a_bare_prefix_uses_tables_in_the_statement() {
        let sql = "SELECT p FROM shop s";
        let found = items(sql, 0, 8, &shop());
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].label, "party_id");
    }

    #[test]
    fn a_dot_with_no_letters_lists_the_alias_table() {
        let sql = "SELECT s.\nFROM shop s";
        let found = items(sql, 0, 9, &shop());
        assert_eq!(found.len(), 4);
        assert_eq!(found[0].label, "id");
    }

    #[test]
    fn schema_and_table_narrow_the_columns() {
        let sql = "SELECT oms.shop.p FROM oms.shop";
        let found = items(sql, 0, 17, &shop());
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].label, "party_id");
    }

    #[test]
    fn php_outside_a_query_is_not_completed() {
        let sql = "echo $row;";
        assert!(items(sql, 0, 9, &shop()).is_empty());
    }
}
