# Vue Template Highlight

OpenIDEA 插件。JavaScript / TypeScript 里 Vue 的 `template:` 字符串会按 HTML 高亮（标签、属性、属性值分开上色），`${...}` 仍是 JavaScript。效果对应 PhpStorm 里 Options API 的 `template` 属性。

OpenIDEA 自己只给带标签的模板上色，例如 `` html`...` ``、`` css`...` ``。下面这种写法不会：

```js
const Page = {
  template: `
    <div class="jlu-page">
      <Tabs v-model="orderType"></Tabs>
    </div>
  `,
}
```

这个插件补上这一段。

## 安装

插件已经装进本机 OpenIDEA：

`%APPDATA%\ai.l0ng.openidea\plugins\omsbrand.vue-template-highlight`

重新打开 OpenIDEA（或在查找操作里运行 Reload Plugins），再打开那个 `.js` 文件。`template:` 里的标签、属性和属性值会按 HTML 分开上色。

源码在 `E:\web\openidea-vue-template-highlight`。要重新编译：

需要 Rust（rustup，1.85 或更新）。在源码目录：

```powershell
cargo install --locked --git https://github.com/l0ng-ai/openidea --tag v0.1.40 ide-host --bin openidea-plugin
cargo test
openidea-plugin build
openidea-plugin link
```

然后在 OpenIDEA 里：

1. 设置 → 插件。这个插件在「Linked for development」下，状态是需要授权。
2. 选中它，点「Review Permissions」，允许运行。插件不申请额外权限：编辑器把文件内容传进来，插件只返回要上色的范围。
3. 重新打开那个 `.js` / `.ts` 文件。`template:` 里的标签会按 HTML 上色。

改完代码后执行 `openidea-plugin build`，再到设置 → 插件里对这个插件点「Reload from disk」。

没有 `openidea-plugin` 命令时，可以手工编译：

```powershell
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\wasm32-wasip2\release\vue_template_highlight.wasm dist\plugin.wasm
```

然后在设置 → 插件的齿轮菜单里选「从磁盘安装插件…」，选中本目录。

插件按 API 1.4 构建，OpenIDEA 0.1.40 及之后的版本可以加载。

## 缩进参考线

PhpStorm 那张图里的缩进线是淡色的。OpenIDEA 如果开了彩虹缩进参考线，每一层会是一种很亮的颜色。要对齐那张图：设置 → 编辑器 → 常规 → 外观，关掉「彩虹缩进参考线」，保留「显示缩进参考线」。

## 类名上的波浪线

`jlu-page`、`clearable` 下面的黄色波浪线是拼写检查，把字符串里的词当成了错词。设置 → 编辑器 → 检查 → 校对，关掉拼写检查。装上这个插件之后，这些词不再是一整段 JavaScript 字符串，波浪线通常会一起消失。
