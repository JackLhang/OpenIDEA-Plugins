# PHP Instance Goto

OpenIDEA 插件。在 `Class::getInstance()->method()` / `getSlaveInstance()` 上跳到这个类真正的方法。同一条链后面的调用按返回类型继续跳，例如 `getInstance('oms')->selectInTable()->addCondition()->queryForRows()`。

`ModelForOmsMainMasterSlavePairTrait::getInstance()` 的注解是 `@return ArkDatabaseTableCoreModel`，运行时却是 `return new $className(...)`。所以下面这行会被语言服务标成 **Undefined method 'initData'**，定义其实在 `NaiveJobTaskLogModel::initData`：

```php
NaiveJobTaskLogModel::getInstance()->initData(static::class, 'Goods', $partyId);
```

光标放在方法名上按 **Ctrl+B**（Go to Definition），或点该行行号槽的箭头，会打开对应方法。方法在父类或 `use` 的 trait 上时也会继续往上找。

## 构建并链接

需要 Rust（`rustup target add wasm32-wasip2` 会在构建时自动补上）。

依赖的 SDK 是 OpenIDEA `v0.1.49` 的 `sdk/rust/openidea-plugin`，已放在 `third_party/openidea-plugin`（`Cargo.toml` 里用 path）。能访问 GitHub 时可以改回 quickstart 的 git 依赖：

```toml
openidea-plugin = { git = "https://github.com/l0ng-ai/openidea", tag = "v0.1.49" }
```

```sh
cargo test
cargo install --locked --git https://github.com/l0ng-ai/openidea --tag v0.1.49 ide-host --bin openidea-plugin
openidea-plugin build
openidea-plugin link
```

`dist/plugin.wasm` 已经构建好。在 OpenIDEA 里用 设置 › 插件 › 从磁盘安装插件…，选这个文件夹。给 **PHP Instance Goto** 授予 `project.read`。之后改代码再构建时，在查找操作里运行「重新加载插件」。没有 `openidea-plugin` 命令时，用上面的 `cargo build --release --target wasm32-wasip2`，把 `target/wasm32-wasip2/release/openidea_plugin_php_instance_goto.wasm` 复制成 `dist/plugin.wasm`。

开发循环：改 `src/lib.rs` → `openidea-plugin build` → 重新加载插件。
