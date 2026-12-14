# 日志分析（log-viewer）

> 大日志文件分析：流式扫描、文本/正则过滤、行号窗口浏览（不受文件大小限制）

## 功能特性

- **流式架构**：逐行读取（256KB 缓冲），全程不缓存文件内容，内存占用与文件大小无关
  （GB 级文件秒级扫描）；区别于 text-diff 的 10MB 全量读取上限
- 文本/正则双模式过滤：大小写敏感开关、反选（输出不匹配行）、匹配统一走
  `regex::bytes` 字节级匹配（文本模式为转义字面量，memchr 加速）
- 匹配窗口分页：默认返回前 200 条（1-2000 可调），`match_offset` 分页浏览全部匹配，
  截断时明确标记
- 原始视图：按行号窗口浏览（起始行 + 行数），从匹配行点击可定位上下文
- 关键字高亮：文本模式大小写不敏感切分、正则模式 RegExp 切分；反选模式不高亮
- 超长行截断：单行超过 4096 字符展示截断（不影响统计）
- 最近文件：PluginStorage 记录最近 10 个（按路径去重、重新打开前移），移除/清空走确认弹窗
- 编码降级：非 UTF-8 行 `from_utf8_lossy` 兜底，\r\n 与末行无换行符均正确处理

## 使用方法

1. 左侧「打开文件」选择日志（.log/.txt 等），或点击最近文件（自动扫描）
2. 过滤栏选择模式、输入关键字，点「扫描」（或输入框回车）
3. 匹配结果 tab 分页浏览，点击行号行跳到原始视图定位上下文
4. 原始视图输入起始行跳转浏览

## 技术实现

### 后端（Rust）

- **模块结构**：`lib.rs`（入口/分发）+ `scan.rs`（流式扫描/行窗口）+ `storage.rs`（最近文件）
- **纯同步执行**：无异步 I/O，文件扫描直接跑在宿主 `spawn_blocking` 线程
  （宿主对 `handle_call` 有 **30s 硬超时**，常规 GB 级文件远低于该上限）
- **匹配器**：统一编译为 `regex::bytes::Regex`——文本模式 `regex::escape` 后构建
  （字面量匹配享受 memchr 加速），正则模式直接构建，大小写走 `case_insensitive` flag；
  空关键字 = 空正则（匹配所有行）
- **解码降级**：仅命中行做 `from_utf8_lossy`，无效字节序列不致命
- **handle_call 方法列表**：

| 方法 | 参数 | 返回值 |
|---|---|---|
| `scan_log` | `path, mode: text\|regex, keyword?, case_sensitive?, invert?, rows_limit?, match_offset?` | `{ result: { total_lines, total_matched, rows: [{n, text}], truncated, scan_ms, file_size }, recent }` |
| `read_lines` | `path, start?, count?` | `{ rows: [{n, text}], start, total_lines }` |
| `list_recent` / `remove_recent` / `clear_recent` | `path`（移除时） | `[RecentFile]` |

- **数据存储**：`PluginStorage("log-viewer", "log-viewer.json")`，最近 10 条
- **依赖库**：`regex 1`（bytes API）、`worktools-plugin-api`、`serde`/`serde_json`、
  `anyhow`、`tracing`

### 前端（React + TypeScript）

- **布局**：左最近文件（250px）/ 右主区（文件路径栏 + 过滤栏 + 统计条 + tabs + 行列表）
- **pluginAPI.call 调用列表**：`scan_log`（结果与最新最近一次带回）、`read_lines`、
  `list_recent`、`remove_recent`、`clear_recent`；`open_file_dialog` 选文件
- **规范落地**：全 `var(--xxx)` 令牌、确认弹窗（移除/清空最近）、表单 Enter 触发扫描、
  自定义宽度规则加 `.app` 前缀

## 测试

- **单元测试**：`cargo test -p log-viewer`（12 个）——过滤矩阵（文本/正则/大小写/反选/
  空关键字）、窗口 offset 与截断标记、非法正则干净报错、超长行截断、行号窗口、
  CRLF 与末行无换行、文件不存在报错
- **功能链路**：`node scripts/plugin-functest.mjs`——本地临时日志文件真实链路：
  函数链（过滤矩阵 + 截断 + 分页 + 最近文件记录）+ GUI 场景（点击最近文件自动扫描、
  关键字过滤、高亮与统计条断言、双主题截图）；未安装时自动部署、测后卸载并恢复存储
- **FFI 契约**：`plugin_api_version` = 2、`plugin_create` 导出

## 开发与调试

```bash
# Rust 后端
cargo check -p log-viewer
cargo test -p log-viewer

# 前端
cd plugins/log-viewer/frontend && npm run dev

# 完整构建 + 打包
cd plugins/log-viewer/frontend && npm run build
cargo build --release -p log-viewer
# 然后用 scripts/build-plugins.sh 一键打包（自动发现）
```

## 已知限制

- 单次扫描受宿主 30s 调用超时约束（常规 GB 级文件数秒完成；极端超大文件会超时中断）
- 匹配计数需全文件扫完（分页取窗口时同样全扫，GB 级约 1-3s/次）
- 不支持多文件联合搜索、时间线聚合统计、tail -f 实时跟踪（需扩展桥接推流，见 v2 方向）
- 无效 UTF-8 行按 lossy 降级显示（替换为 U+FFFD），不保留原始字节
