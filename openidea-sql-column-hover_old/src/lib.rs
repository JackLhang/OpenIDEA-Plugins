use openidea_plugin::host::{self, storage};
use openidea_plugin::hover::{Document, Hover, HoverProvider};
use openidea_plugin::providers::{CompletionItem, Providers};
use openidea_plugin::{
    Error, Invocation, PickItem, Plugin, Position, ProcessOutput, Project, Range, register_plugin,
};
use serde::{Deserialize, Serialize};

use crate::catalog::{Catalog, referenced_table, resolve_columns, resolve_table};
use crate::ddl::{ColumnMeta, TableMeta, hover_markdown, table_hover_markdown};
use crate::sql_ref::{extract_statement, is_sql_context, locate_column, parse_tables};

mod catalog;
mod complete;
mod ddl;
mod sql_ref;

const SCRIPT: &str = include_str!("../php/read-columns.php");
const CATALOG_NAME: &str = "catalog.json";

#[derive(Default)]
struct SqlColumnHover {
    catalog: Catalog,
    catalog_ready: bool,
}

impl SqlColumnHover {
    fn ensure_catalog(&mut self) {
        if self.catalog_ready {
            return;
        }
        self.catalog_ready = true;
        let Ok(dir) = host::fs::plugin_dir() else {
            return;
        };
        let Ok(text) = host::fs::read_file(&join_path(&dir, CATALOG_NAME)) else {
            return;
        };
        if let Ok(snapshot) = serde_json::from_str::<Snapshot>(&text) {
            self.catalog = Catalog::new(snapshot.columns, snapshot.tables);
        } else if let Ok(columns) = serde_json::from_str::<Vec<ColumnMeta>>(&text) {
            self.catalog = Catalog::from_columns(columns);
        }
    }

    fn pick_source(&mut self, ctx: &Invocation) -> Result<Option<String>, Error> {
        let project = ctx.project().ok_or("请先打开项目")?;
        let output = run_php(&project, &[config_path(&project)?, "list".to_owned()])?;
        let rows: Vec<PdoRow> = serde_json::from_str(output.stdout.trim())
            .map_err(|err| Error::Failed(format!("连接列表无法解析：{err}")))?;
        let items: Vec<PickItem> = rows
            .into_iter()
            .filter(|row| !row.host.is_empty() && (row.engine.is_empty() || row.engine == "mysql"))
            .map(|row| {
                PickItem::new(&row.key, &row.key)
                    .description(&format!("{} / {}", row.engine, row.database))
            })
            .collect();
        if items.is_empty() {
            return Err("config.php 里没有可用的 MySQL 连接".into());
        }
        let Some(key) = host::pick("选择数据源连接", &items)? else {
            return Err(Error::Cancelled);
        };
        let current = pref("dataSourceName", "pre");
        let Some(name) = host::input("悬停卡片上的数据源名称，例如 pre", Some(&current))?
        else {
            return Err(Error::Cancelled);
        };
        let name = name.trim();
        if name.is_empty() {
            return Err("名称不能为空".into());
        }
        storage::set("connectionKey", &key)?;
        storage::set("dataSourceName", name)?;
        Ok(Some(format!(
            "已选择数据源 {name}（{key}）。请再运行「SQL 列悬停: 刷新表结构」。"
        )))
    }

    fn refresh(&mut self, ctx: &Invocation) -> Result<Option<String>, Error> {
        let project = ctx.project().ok_or("请先打开项目")?;
        let key = pref("connectionKey", "");
        if key.is_empty() {
            return Err("请先运行「SQL 列悬停: 选择数据源」。".into());
        }
        let schemas = schema_list();
        let output = run_php(
            &project,
            &[config_path(&project)?, "columns".to_owned(), key, schemas],
        )?;
        let snapshot = parse_snapshot(&output.stdout)?;
        let table_count = snapshot.tables.len();
        let column_count = snapshot.columns.len();
        let json =
            serde_json::to_string(&snapshot).map_err(|err| Error::Failed(err.to_string()))?;
        let dir = host::fs::plugin_dir()?;
        host::fs::write_file(&join_path(&dir, CATALOG_NAME), &json)?;
        self.catalog = Catalog::new(snapshot.columns, snapshot.tables);
        self.catalog_ready = true;
        let source = pref("dataSourceName", "pre");
        Ok(Some(format!(
            "已读取数据源 {source} 的 {table_count} 张表、{column_count} 列。输入列名会提示，悬停可查看注释。"
        )))
    }
}

impl Plugin for SqlColumnHover {
    fn activate(&mut self, _ctx: &openidea_plugin::Context) -> Result<(), Error> {
        self.ensure_catalog();
        Ok(())
    }

    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        _arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        match id {
            "pick-source" => self.pick_source(ctx),
            "refresh" => self.refresh(ctx),
            other => Err(Error::NotFound(format!("unknown command {other}"))),
        }
    }
}

impl Providers for SqlColumnHover {
    fn completion(
        &mut self,
        doc: &openidea_plugin::providers::Document,
        at: Position,
        _trigger: Option<&str>,
    ) -> Vec<CompletionItem> {
        if doc.path.contains(".openidea-injected") {
            return Vec::new();
        }
        let language = doc.language.as_str();
        if !language.eq_ignore_ascii_case("php") && !language.eq_ignore_ascii_case("sql") {
            return Vec::new();
        }
        self.ensure_catalog();
        if self.catalog.is_empty() {
            return Vec::new();
        }
        complete::items(
            &doc.text,
            at.line,
            at.character,
            &self.catalog,
            language.eq_ignore_ascii_case("php"),
        )
    }
}

impl HoverProvider for SqlColumnHover {
    fn hover(&mut self, doc: &Document, at: Position) -> Option<Hover> {
        self.ensure_catalog();
        let source = pref("dataSourceName", "pre");
        let (markdown, start, end) =
            hover_at(&doc.text, at.line, at.character, &self.catalog, &source)?;
        let range = Range::new(Position::new(at.line, start), Position::new(at.line, end));
        Some(Hover::new(markdown).range(range))
    }
}

register_plugin!(SqlColumnHover, hover, providers);

fn hover_at(
    text: &str,
    line: u32,
    character: u32,
    catalog: &Catalog,
    source: &str,
) -> Option<(String, u32, u32)> {
    let row = line_text(text, line)?;
    let located = locate_column(row, character)?;
    let statement = statement_around(text, line);
    if !is_sql_context(&statement, &located.parts) {
        return None;
    }
    let tables = parse_tables(&statement);
    if catalog.is_empty() {
        let looks_like_schema = located.parts.len() >= 2
            || located.parts[0].contains('_')
            || referenced_table(&located.parts, &tables).is_some();
        if !looks_like_schema {
            return None;
        }
        return Some((
            "还没有表结构。请先运行「SQL 列悬停: 选择数据源」，再运行「SQL 列悬停: 刷新表结构」。"
                .to_owned(),
            located.start,
            located.end,
        ));
    }
    if located.hovered + 1 < located.parts.len() {
        let table_parts: Vec<String> = located.parts.iter().take(2).cloned().collect();
        if let Some(markdown) = table_markdown(source, &table_parts, &tables, catalog) {
            return Some((markdown, located.start, located.end));
        }
        if located.hovered == 0 {
            let qualifier = vec![located.parts[0].clone()];
            if let Some(markdown) = table_markdown(source, &qualifier, &tables, catalog) {
                return Some((markdown, located.start, located.end));
            }
        }
        return None;
    }
    if let Some(markdown) = table_markdown(source, &located.parts, &tables, catalog) {
        return Some((markdown, located.start, located.end));
    }
    let matches = resolve_columns(&located.parts, &tables, catalog);
    if matches.is_empty() {
        if located.parts.len() < 2 {
            return None;
        }
        let column = located.parts.last().map(String::as_str).unwrap_or("");
        return Some((
            format!(
                "数据源 {source} 中没有找到列 {column}。运行「SQL 列悬停: 刷新表结构」后再试。"
            ),
            located.start,
            located.end,
        ));
    }
    let mut markdown = String::new();
    for (index, meta) in matches.iter().enumerate() {
        if index > 0 {
            markdown.push_str("\n\n---\n\n");
        }
        markdown.push_str(&hover_markdown(source, meta));
    }
    Some((markdown, located.start, located.end))
}

fn statement_around(text: &str, line: u32) -> String {
    let start = line.saturating_sub(250);
    let end = line.saturating_add(120);
    let mut lines = Vec::new();
    for (index, row) in text.split('\n').enumerate() {
        let index = index as u32;
        if index < start {
            continue;
        }
        if index > end {
            break;
        }
        lines.push(row.trim_end_matches('\r').to_owned());
    }
    if lines.is_empty() {
        return String::new();
    }
    let cursor = (line - start) as usize;
    extract_statement(&lines, cursor.min(lines.len() - 1))
}

fn line_text(text: &str, line: u32) -> Option<&str> {
    text.split('\n')
        .nth(line as usize)
        .map(|row| row.trim_end_matches('\r'))
}

fn run_php(project: &Project, args: &[String]) -> Result<ProcessOutput, Error> {
    let script = script_path()?;
    let mut command = vec![script];
    command.extend(args.iter().cloned());
    let task = host::begin_task("SQL 列悬停", true);
    let output = match project.run_process("php", &command, None) {
        Ok(output) => output,
        Err(Error::Denied(_)) => {
            return Err(
                "需要允许 process:php，才能用本机 PHP 读取表结构。请在设置 › 插件中授予。".into(),
            );
        }
        Err(err) => return Err(err),
    };
    if task.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if output.status != Some(0) {
        let message = output
            .stderr
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("php 执行失败");
        return Err(Error::Failed(message.to_owned()));
    }
    Ok(output)
}

fn script_path() -> Result<String, Error> {
    let dir = host::fs::plugin_dir()?;
    let path = join_path(&dir, "read-columns.php");
    host::fs::write_file(&path, SCRIPT)?;
    Ok(path)
}

fn config_path(project: &Project) -> Result<String, Error> {
    Ok(join_path(
        &project.root()?,
        &pref("configFile", "config/config.php"),
    ))
}

fn schema_list() -> String {
    expand_saved_schemas(&pref("schemas", "oms,omsbrand,omssync,wmsclient"))
}

pub(crate) fn expand_saved_schemas(value: &str) -> String {
    let names: Vec<&str> = value
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    if names == ["oms", "omsbrand"] {
        "oms,omsbrand,omssync,wmsclient".to_owned()
    } else {
        value.to_owned()
    }
}

fn pref(key: &str, default: &str) -> String {
    if let Ok(Some(value)) = storage::get(key) {
        if !value.is_empty() {
            return value;
        }
    }
    host::setting_string(key)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default.to_owned())
}

fn table_markdown(
    source: &str,
    parts: &[String],
    tables: &[crate::sql_ref::TableRef],
    catalog: &Catalog,
) -> Option<String> {
    if let Some(meta) = resolve_table(parts, tables, catalog) {
        let columns = catalog.columns_of(&meta.schema, &meta.table);
        return Some(table_hover_markdown(source, meta, &columns));
    }
    let referenced = referenced_table(parts, tables)?;
    let columns = columns_for_reference(catalog, &referenced);
    if columns.is_empty() {
        return None;
    }
    let schema = referenced
        .schema
        .clone()
        .unwrap_or_else(|| columns[0].schema.clone());
    let meta = TableMeta {
        schema,
        table: referenced.table,
        comment: String::new(),
        create_options: String::new(),
    };
    Some(table_hover_markdown(source, &meta, &columns))
}

fn columns_for_reference<'a>(
    catalog: &'a Catalog,
    referenced: &crate::sql_ref::TableRef,
) -> Vec<&'a ColumnMeta> {
    if let Some(schema) = &referenced.schema {
        return catalog.columns_of(schema, &referenced.table);
    }
    let columns = catalog.columns_named(&referenced.table);
    let mut schemas = Vec::new();
    for column in &columns {
        if !schemas
            .iter()
            .any(|schema: &String| schema.eq_ignore_ascii_case(&column.schema))
        {
            schemas.push(column.schema.clone());
        }
    }
    if schemas.len() == 1 {
        columns
    } else {
        Vec::new()
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Snapshot {
    columns: Vec<ColumnMeta>,
    #[serde(default)]
    tables: Vec<TableMeta>,
}

fn parse_snapshot(stdout: &str) -> Result<Snapshot, Error> {
    let mut columns = Vec::new();
    let mut tables = Vec::new();
    let mut ended = false;
    let mut count = 0usize;
    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("#END ") {
            let declared: usize = rest
                .trim()
                .parse()
                .map_err(|_| Error::Failed("表结构结尾无法识别".into()))?;
            if declared != count {
                return Err(Error::Failed(format!(
                    "表结构数量不一致：声明 {declared}，实际 {count}"
                )));
            }
            ended = true;
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(line)
            .map_err(|err| Error::Failed(format!("表结构无法解析：{err}")))?;
        count += 1;
        let kind = value
            .get("kind")
            .and_then(|item| item.as_str())
            .unwrap_or("column");
        if kind == "table" {
            tables.push(
                serde_json::from_value(value)
                    .map_err(|err| Error::Failed(format!("表信息无法解析：{err}")))?,
            );
        } else {
            columns.push(
                serde_json::from_value(value)
                    .map_err(|err| Error::Failed(format!("列信息无法解析：{err}")))?,
            );
        }
    }
    if !ended {
        return Err("表结构被截断。请在设置里减少架构后再刷新。".into());
    }
    Ok(Snapshot { columns, tables })
}

fn join_path(dir: &str, name: &str) -> String {
    if dir.ends_with(['/', '\\']) {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

#[derive(Debug, Deserialize)]
struct PdoRow {
    key: String,
    host: String,
    engine: String,
    database: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ddl::build_column_ddl;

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

    #[test]
    fn hovering_the_screenshot_column_shows_the_alter_statement() {
        let text = "\
$sql = \"
    SELECT
        0 AS qty,
        (IFNULL(oas.refund_amount, 0)) AS real_refund_amount,
        oas.order_after_sale_type,
    FROM oms.order_info oi
    LEFT JOIN oms.order_after_sale oas ON oi.order_id = oas.oms_order_id
\";
";
        let line_no = text
            .lines()
            .position(|line| line.contains("oas.order_after_sale_type"))
            .unwrap() as u32;
        let row = text.lines().nth(line_no as usize).unwrap();
        let character = row.find("order_after_sale_type").unwrap() as u32 + 2;
        let catalog = Catalog::from_columns(vec![after_sale()]);
        let (markdown, _, _) = hover_at(text, line_no, character, &catalog, "pre").unwrap();
        assert!(markdown.contains("数据源: pre"));
        assert!(markdown.contains("架构: oms"));
        assert!(markdown.contains("表: order\\_after\\_sale"));
        assert!(markdown.contains("列: order\\_after\\_sale\\_type"));
        assert!(markdown.contains("-- 售后单类型 REFUND退款不退货 RETURN退货 EXCHANGE换货"));
        assert!(markdown.contains(&build_column_ddl(&after_sale())));
    }

    #[test]
    fn the_previous_schema_default_includes_the_new_databases() {
        assert_eq!(
            expand_saved_schemas("oms,omsbrand"),
            "oms,omsbrand,omssync,wmsclient"
        );
        assert_eq!(expand_saved_schemas("oms"), "oms");
        assert_eq!(
            expand_saved_schemas("oms,omsbrand,omssync,wmsclient"),
            "oms,omsbrand,omssync,wmsclient"
        );
    }

    #[test]
    fn column_output_requires_the_end_marker() {
        let line = serde_json::to_string(&after_sale()).unwrap();
        let parsed = parse_snapshot(&format!("{line}\n#END 1\n")).unwrap();
        assert_eq!(parsed.columns.len(), 1);
        assert_eq!(parsed.columns[0].column, "order_after_sale_type");
        assert!(parse_snapshot(&line).is_err());
    }

    #[test]
    fn hovering_a_table_alias_shows_the_create_statement() {
        let text = "\
$sql = \"
    FROM oms.order_info oi
    LEFT JOIN oms.order_after_sale oas ON oi.order_id = oas.oms_order_id
\";
";
        let line_no = text
            .lines()
            .position(|line| line.contains("order_after_sale oas"))
            .unwrap() as u32;
        let row = text.lines().nth(line_no as usize).unwrap();
        let character = row.find(" oas ").unwrap() as u32 + 1;
        let table = TableMeta {
            schema: "oms".into(),
            table: "order_after_sale".into(),
            comment: "售后单".into(),
            create_options: "COLUMNAR=1".into(),
        };
        let catalog = Catalog::new(vec![after_sale()], vec![table]);
        let (markdown, _, _) = hover_at(text, line_no, character, &catalog, "pre").unwrap();
        assert!(markdown.contains("数据源: pre"));
        assert!(markdown.contains("架构: oms"));
        assert!(markdown.contains("表: order\\_after\\_sale"));
        assert!(markdown.contains("-- 售后单 COLUMNAR=1"));
        assert!(markdown.contains("-- auto-generated definition"));
        assert!(markdown.contains("create table order_after_sale"));
        assert!(markdown.contains("order_after_sale_type"));
        assert!(!markdown.contains("列:"));
    }

    #[test]
    fn hovering_the_schema_name_shows_that_table() {
        let text = "SELECT app_key FROM omssync.shop_conf WHERE shop_nick=?\n";
        let line = text.lines().next().unwrap();
        let character = line.find("omssync").unwrap() as u32;
        let table = TableMeta {
            schema: "omssync".into(),
            table: "shop_conf".into(),
            comment: "店铺配置".into(),
            create_options: String::new(),
        };
        let mut column = after_sale();
        column.schema = "omssync".into();
        column.table = "shop_conf".into();
        column.column = "app_key".into();
        let catalog = Catalog::new(vec![column], vec![table]);
        let (markdown, _, _) = hover_at(text, 0, character, &catalog, "pre").unwrap();
        assert!(markdown.contains("架构: omssync"));
        assert!(markdown.contains("表: shop\\_conf"));
        assert!(markdown.contains("create table shop_conf"));
        assert!(markdown.contains("app_key"));
    }
}
