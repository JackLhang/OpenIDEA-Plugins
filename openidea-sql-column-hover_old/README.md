# SQL 列悬停

OpenIDEA 插件。在 PHP 或 SQL 里把鼠标停在列名上，卡片显示列注释和 ALTER 语句。停在表名或别名上，卡片显示表注释和建表语句：

```
数据源: pre
架构: oms
表: order_after_sale
列: order_after_sale_type
-- 售后单类型 REFUND退款不退货 RETURN退货 EXCHANGE换货

alter table order_after_sale
    add order_after_sale_type char(30) not null comment '售后单类型 REFUND退款不退货 RETURN退货 EXCHANGE换货';
```

`oas.order_after_sale_type` 会按当前语句的 `FROM` / `JOIN` 找到真实表。停在 `oas` 或 `order_after_sale` 上则显示整张表。表和列的信息来自 MySQL `information_schema`，缓存在本机，悬停和补全时都不再查库。

在 SQL 里输入列名时会弹出补全。`s.p` 按别名 `s` 找到 `shop`，只列出以 `p` 开头的列，右侧是表名、类型和注释：

```
party_id                  shop [bigint(20)] -- 业务组id
parent_shop_id            shop [bigint(20)] -- 父店铺id
pre_sale_supervisor_id    shop [bigint(20)] -- 售前主管
```

`s.` 列出这张表的全部列。没有别名时，用当前语句里出现过的表。选中后只插入列名，不会把 `s.` 再写一遍。

## 使用

1. 设置 › 插件 › 从磁盘安装插件…，选择这个文件夹。允许 `project.read`、`storage` 和 `process:php`。
2. 查找操作（`Ctrl+Shift+A`）里运行 **SQL 列悬停: 选择数据源**。选 `config.php` 里的 pre 环境连接，名称填 `pre`。
3. 运行 **SQL 列悬停: 刷新表结构**。
4. 在表名、别名或列名上悬停，例如 `oas` 或 `oas.order_after_sale_type`。写 SQL 时输入 `s.p` 会提示该表的列。改完插件后需要重新刷新一次，旧缓存里没有表注释。

这次增加了补全。设置里如果已经装过 0.1.0，需要先卸载，重启 OpenIDEA，再从这个文件夹安装。只点「从磁盘重新加载」不会登记新的补全能力。

表结构变了之后再刷新一次。密码只在本机由 PHP 读取 `config.php`，不会写进插件设置或悬停卡片。

开发时也可以：

```powershell
cargo test
cargo build --release --target wasm32-wasip2
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\wasm32-wasip2\release\plugin.wasm dist\plugin.wasm
openidea-plugin check
openidea-plugin link
```

改完代码后重新构建，再到 设置 › 插件 里对这个插件点 **从磁盘重新加载**。
