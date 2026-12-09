# SQL 着色

OpenIDEA 插件。PHP 字符串里识别出的 SQL 会注入为 `sql`，由 sqls 着色并提供补全。`.sql` 文件本身就是 SQL，不再注入。

平时两层颜色：

- 关键字用深色主题里的蓝色（函数声明色）
- 表名用深色主题里的紫色（属性色，#c77dbb），盖在字符串的绿色上面

鼠标悬停在某段 SQL 上时，按 PhpStorm Light 配色重绘这段（需 OpenIDEA ≥ 0.1.53 / API 1.17）：

- 关键字 `#0000ff`
- 表名 / schema `#b4530b`
- 列名 / 别名 `#0070c1`
- 字符串 `#a31515`

移开后恢复平时着色。

别名、列名和字符串里的文字保持原样。`FROM oms.order_after_sale oas` 里，`oms` 和 `order_after_sale` 是表名，`oas` 不是。

## 使用

1. 设置 › 插件 › 从磁盘安装插件…，选择这个文件夹。
2. 打开 PHP 或 SQL 文件。SQL 语句会按上面的颜色显示。

OpenIDEA 只能使用当前配色方案里的颜色，插件不能写死色值。默认深色方案下，关键字是蓝色，表名是紫色。

同一个文件里，OpenIDEA 最多给 sqls / 嵌入着色建 32 个注入文档。插件会先合并 `" . "` 拼接，超限时再合并 `$a = "..."; $b = "` 这类赋值间隙；带 `function` / `{` 的方法间隙尽量不合并，这样方法里 SQL 前面的 PHP 关键词补全还能用。

开发时：

```powershell
cargo test
cargo build --release --target wasm32-wasip2
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\wasm32-wasip2\release\plugin.wasm dist\plugin.wasm
```

这次清单增加了 `injections`。改完后需要卸掉插件，重启 OpenIDEA，再从这个文件夹安装。只点「从磁盘重新加载」不会刷新清单，sqls 不会启动。
