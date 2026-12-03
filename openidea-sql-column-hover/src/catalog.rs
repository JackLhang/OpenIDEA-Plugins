use std::collections::HashMap;

use crate::ddl::{ColumnMeta, TableMeta};
use crate::sql_ref::TableRef;

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    columns: Vec<ColumnMeta>,
    tables: Vec<TableMeta>,
    by_key: HashMap<String, usize>,
    by_table: HashMap<String, Vec<usize>>,
    by_column: HashMap<String, Vec<usize>>,
    table_by_key: HashMap<String, usize>,
    table_by_name: HashMap<String, Vec<usize>>,
}

impl Catalog {
    pub fn from_columns(columns: Vec<ColumnMeta>) -> Self {
        Self::new(columns, Vec::new())
    }

    pub fn new(columns: Vec<ColumnMeta>, tables: Vec<TableMeta>) -> Self {
        let mut catalog = Self {
            columns,
            tables,
            ..Self::default()
        };
        for (index, column) in catalog.columns.iter().enumerate() {
            catalog
                .by_key
                .insert(key(&column.schema, &column.table, &column.column), index);
            catalog
                .by_table
                .entry(table_key(&column.table, &column.column))
                .or_default()
                .push(index);
            catalog
                .by_column
                .entry(column.column.to_ascii_lowercase())
                .or_default()
                .push(index);
        }
        for (index, table) in catalog.tables.iter().enumerate() {
            catalog
                .table_by_key
                .insert(qualified(&table.schema, &table.table), index);
            catalog
                .table_by_name
                .entry(table.table.to_ascii_lowercase())
                .or_default()
                .push(index);
        }
        catalog
    }

    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }

    pub fn get(&self, schema: &str, table: &str, column: &str) -> Option<&ColumnMeta> {
        self.by_key
            .get(&key(schema, table, column))
            .map(|index| &self.columns[*index])
    }

    pub fn find_by_table(&self, table: &str, column: &str) -> Vec<&ColumnMeta> {
        let Some(indexes) = self.by_table.get(&table_key(table, column)).cloned() else {
            return Vec::new();
        };
        indexes
            .into_iter()
            .map(|index| &self.columns[index])
            .collect()
    }

    pub fn find_by_column(&self, column: &str) -> Vec<&ColumnMeta> {
        let Some(indexes) = self.by_column.get(&column.to_ascii_lowercase()).cloned() else {
            return Vec::new();
        };
        indexes
            .into_iter()
            .map(|index| &self.columns[index])
            .collect()
    }

    pub fn table(&self, schema: &str, table: &str) -> Option<&TableMeta> {
        self.table_by_key
            .get(&qualified(schema, table))
            .map(|index| &self.tables[*index])
    }

    pub fn tables_named(&self, table: &str) -> Vec<&TableMeta> {
        let Some(indexes) = self.table_by_name.get(&table.to_ascii_lowercase()).cloned() else {
            return Vec::new();
        };
        indexes
            .into_iter()
            .map(|index| &self.tables[index])
            .collect()
    }

    pub fn columns_of(&self, schema: &str, table: &str) -> Vec<&ColumnMeta> {
        let mut indexed: Vec<(usize, &ColumnMeta)> = self
            .columns
            .iter()
            .enumerate()
            .filter(|(_, column)| {
                column.schema.eq_ignore_ascii_case(schema)
                    && column.table.eq_ignore_ascii_case(table)
            })
            .collect();
        indexed.sort_by(|left, right| {
            left.1
                .ordinal
                .cmp(&right.1.ordinal)
                .then(left.0.cmp(&right.0))
        });
        indexed.into_iter().map(|(_, column)| column).collect()
    }

    pub fn columns_named(&self, table: &str) -> Vec<&ColumnMeta> {
        let mut indexed: Vec<(usize, &ColumnMeta)> = self
            .columns
            .iter()
            .enumerate()
            .filter(|(_, column)| column.table.eq_ignore_ascii_case(table))
            .collect();
        indexed.sort_by(|left, right| {
            left.1
                .ordinal
                .cmp(&right.1.ordinal)
                .then(left.0.cmp(&right.0))
        });
        indexed.into_iter().map(|(_, column)| column).collect()
    }
}

pub fn resolve_columns<'a>(
    parts: &[String],
    tables: &[TableRef],
    catalog: &'a Catalog,
) -> Vec<&'a ColumnMeta> {
    let Some(column) = parts.last() else {
        return Vec::new();
    };
    if parts.len() >= 3 {
        return one(catalog.get(&parts[parts.len() - 3], &parts[parts.len() - 2], column));
    }
    if parts.len() == 2 {
        let left = &parts[0];
        if let Some(table) = tables
            .iter()
            .find(|table| table.alias.as_ref().is_some_and(|alias| same(alias, left)))
        {
            return if let Some(schema) = &table.schema {
                one(catalog.get(schema, &table.table, column))
            } else {
                catalog
                    .find_by_table(&table.table, column)
                    .into_iter()
                    .take(3)
                    .collect()
            };
        }
        let named: Vec<_> = tables
            .iter()
            .filter(|table| same(&table.table, left))
            .collect();
        if !named.is_empty() {
            return dedupe(named.iter().flat_map(|table| {
                if let Some(schema) = &table.schema {
                    one(catalog.get(schema, &table.table, column))
                } else {
                    catalog.find_by_table(&table.table, column)
                }
            }))
            .into_iter()
            .take(3)
            .collect();
        }
        return catalog
            .find_by_table(left, column)
            .into_iter()
            .take(3)
            .collect();
    }

    let from_statement = dedupe(tables.iter().flat_map(|table| {
        if let Some(schema) = &table.schema {
            one(catalog.get(schema, &table.table, column))
        } else {
            catalog.find_by_table(&table.table, column)
        }
    }));
    if from_statement.len() == 1 {
        return from_statement;
    }
    if from_statement.len() > 1 {
        return from_statement.into_iter().take(3).collect();
    }
    let global = catalog.find_by_column(column);
    if global.len() == 1 {
        global
    } else {
        Vec::new()
    }
}

pub fn resolve_table<'a>(
    parts: &[String],
    tables: &[TableRef],
    catalog: &'a Catalog,
) -> Option<&'a TableMeta> {
    if parts.len() == 1 {
        let name = &parts[0];
        if let Some(table) = tables
            .iter()
            .find(|table| table.alias.as_ref().is_some_and(|alias| same(alias, name)))
        {
            return lookup_table(catalog, table);
        }
        if let Some(table) = tables.iter().find(|table| same(&table.table, name)) {
            return lookup_table(catalog, table);
        }
        let named = catalog.tables_named(name);
        return (named.len() == 1).then(|| named[0]);
    }
    if parts.len() == 2 {
        let (left, right) = (&parts[0], &parts[1]);
        if tables
            .iter()
            .any(|table| table.alias.as_ref().is_some_and(|alias| same(alias, left)))
        {
            return None;
        }
        if let Some(table) = catalog.table(left, right) {
            return Some(table);
        }
        if tables.iter().any(|table| same(&table.table, left)) {
            return None;
        }
        let named = catalog.tables_named(left);
        if named.len() == 1
            && catalog
                .get(&named[0].schema, &named[0].table, right)
                .is_none()
        {
            return Some(named[0]);
        }
    }
    None
}

pub fn referenced_table(parts: &[String], tables: &[TableRef]) -> Option<TableRef> {
    if parts.len() == 1 {
        let name = &parts[0];
        if let Some(table) = tables
            .iter()
            .find(|table| table.alias.as_ref().is_some_and(|alias| same(alias, name)))
        {
            return Some(table.clone());
        }
        if let Some(table) = tables.iter().find(|table| same(&table.table, name)) {
            return Some(table.clone());
        }
    }
    if parts.len() == 2 {
        let (left, right) = (&parts[0], &parts[1]);
        if tables
            .iter()
            .any(|table| table.alias.as_ref().is_some_and(|alias| same(alias, left)))
        {
            return None;
        }
        return tables
            .iter()
            .find(|table| {
                table.table.eq_ignore_ascii_case(right)
                    && table
                        .schema
                        .as_ref()
                        .is_some_and(|schema| schema.eq_ignore_ascii_case(left))
            })
            .cloned();
    }
    None
}

fn lookup_table<'a>(catalog: &'a Catalog, table: &TableRef) -> Option<&'a TableMeta> {
    if let Some(schema) = &table.schema {
        if let Some(found) = catalog.table(schema, &table.table) {
            return Some(found);
        }
    }
    let named = catalog.tables_named(&table.table);
    if named.len() == 1 {
        return Some(named[0]);
    }
    named.into_iter().find(|meta| {
        table
            .schema
            .as_ref()
            .is_some_and(|schema| same(schema, &meta.schema))
    })
}

fn one(meta: Option<&ColumnMeta>) -> Vec<&ColumnMeta> {
    meta.into_iter().collect()
}

fn dedupe<'a>(list: impl IntoIterator<Item = &'a ColumnMeta>) -> Vec<&'a ColumnMeta> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for meta in list {
        let key = key(&meta.schema, &meta.table, &meta.column);
        if seen.insert(key) {
            out.push(meta);
        }
    }
    out
}

fn key(schema: &str, table: &str, column: &str) -> String {
    format!(
        "{}.{}.{}",
        schema.to_ascii_lowercase(),
        table.to_ascii_lowercase(),
        column.to_ascii_lowercase()
    )
}

fn table_key(table: &str, column: &str) -> String {
    format!(
        "{}.{}",
        table.to_ascii_lowercase(),
        column.to_ascii_lowercase()
    )
}

fn qualified(schema: &str, table: &str) -> String {
    format!(
        "{}.{}",
        schema.to_ascii_lowercase(),
        table.to_ascii_lowercase()
    )
}

fn same(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ColumnMeta {
        ColumnMeta {
            schema: "oms".into(),
            table: "order_after_sale".into(),
            column: "order_after_sale_type".into(),
            column_type: "char(30)".into(),
            nullable: false,
            default_value: None,
            extra: String::new(),
            comment: "售后单类型".into(),
            ordinal: 1,
            column_key: String::new(),
        }
    }

    #[test]
    fn an_alias_finds_one_column() {
        let catalog = Catalog::from_columns(vec![sample()]);
        let tables = vec![TableRef {
            schema: Some("oms".into()),
            table: "order_after_sale".into(),
            alias: Some("oas".into()),
        }];
        let found = resolve_columns(
            &["oas".into(), "order_after_sale_type".into()],
            &tables,
            &catalog,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].table, "order_after_sale");
    }
}
