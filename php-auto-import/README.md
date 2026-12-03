# PHP Auto Import

输入类名时弹出补全：左边是短名，右边是命名空间。选中后，如果当前文件还没有对应的 `use`，会自动插入。

`OmsBrandCore` 实际在 `leqee\omsbrand\core\OmsBrandCore`。未导入时语言服务会把它当成当前命名空间下的类型。把光标放在类名里按 Ctrl+Space，选中 `OmsBrandCore`，文件顶部会出现：

```php
use leqee\omsbrand\core\OmsBrandCore;
```

鼠标停在类名上会显示这个路径。Alt+Enter 里也有 `Import leqee\omsbrand\core\OmsBrandCore`。

全局类没有对应的项目文件。在命名空间里写 `Exception` 时，补全和 Alt+Enter 会提示 `use Exception;`。`Error`、`RuntimeException`、`InvalidArgumentException`、`JsonException`、`PDOException` 以及其余 SPL 异常同样处理。

安装：设置 › 插件 › 从磁盘安装插件…，选择本文件夹，授予 `project.read`。
