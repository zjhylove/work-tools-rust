# SQL 控制台（sql-console）

> 数据库查询控制台：只读 SQL 执行、结果表格、查询历史（MySQL / PostgreSQL）

## 功能特性

- 只读 SQL 执行：**双保险只读防护**——前端关键词白名单（SELECT/SHOW/DESCRIBE/DESC/EXPLAIN/WITH）
  + 后端 READ ONLY 事务（`START TRANSACTION READ ONLY` / `BEGIN READ ONLY`），
  即使白名单被绕过（如 PostgreSQL `WITH ... DELETE`），写操作也会被服务端拒绝
- 连接管理：多连接保存切换（MySQL/PostgreSQL），密码经主密钥 AES-256-GCM 加密存储
  （密钥在系统凭据库，绝不落盘明文），连接测试、编辑（密码留空即保留原密码）、删除
- 结果表格：列头（describe 取得，0 行结果也有表头）、行数/耗时元信息、500 行展示上限
  （1-2000 可调，超出截断标记）、NULL 灰色斜体、单元格悬停全文
- 值解码保真：整数/浮点→数值，DATETIME/TIMESTAMP→可读文本，DECIMAL→字符串保精度，
  JSON/JSONB→结构化，UUID→字符串，二进制→base64，解码失败降级占位文本不致命
- 查询历史：最近 50 条（只记成功查询），点击回填 SQL，单条删除/清空（确认弹窗）
- 防护细节：多语句拒绝（引号感知扫描）、`INTO OUTFILE/DUMPFILE` 拒绝、
  连接错误消息脱敏口令、查询超时（默认 30s，1s-300s 可调）

## 使用方法

1. 左侧「+ 添加」创建连接（名称/类型/主机/端口/数据库/用户名/密码），可先「测试连接」
2. 点选连接（蓝色高亮为当前连接），中间输入 SQL，Ctrl+Enter 或点「运行」
3. 下方结果表格查看；右侧查询历史点击回填 SQL

## 技术实现

### 后端（Rust）

- **模块结构**：`lib.rs`（入口/分发）+ `crypto.rs`（主密钥加密）+ `storage.rs`（连接/历史存储）
  + `database/`（`mod.rs` 只读守卫与调度、`mysql.rs`、`postgres.rs` 执行器）
- **异步桥接**：`worktools_plugin_api::runtime::shared()` 共享运行时 `block_on`
- **密码加密**：复用共享 `worktools_plugin_api::crypto::MasterKey`
  （服务名 `com.zj.worktools.sql-console`，与 db-doc 隔离），存储值恒为密文，对外一律脱敏
- **连接池**：每次查询建一次性池（max_connections=1，acquire 6s，连接 8s 超时），
  用后销毁；READ ONLY 事务 + 显式 ROLLBACK，超时/异常时连接关闭即回滚
- **值解码**（MySQL 按列类型名分发）：⚠ sqlx-mysql 的整数 `Decode` **不校验列类型**
  （按缓冲裸读），盲试链会把 VARCHAR/DATETIME 误读成整数——必须按
  `type_info().name()`（如 `VARCHAR`/`DATETIME`/`BIGINT UNSIGNED`）定向后再解码；
  PostgreSQL 的 Decode 严格校验类型，尝试链即可
- **handle_call 方法列表**：

| 方法 | 参数 | 返回值 |
|---|---|---|
| `test_connection` | 连接对象（明文口令，扁平参数不落盘） | `{ ok, message }` |
| `save_connection` | 连接对象（新增 id 留空；密码留空 = 保留原密文） | 脱敏后的连接 |
| `list_connections` | 无 | `[脱敏连接]` |
| `delete_connection` | `id` | `{ removed }` |
| `run_query` | `connection_id, sql, rows_limit?, timeout_ms?` | `{ result: { columns, rows, rows_returned, truncated, duration_ms }, history }` |
| `list_history` / `delete_history` / `clear_history` | `id`（删除时） | `[QueryHistoryEntry]` |

- **依赖库**：`sqlx 0.8`（mysql+postgres+rustls+chrono+uuid+rust_decimal+json，与 db-doc 同版本）、
  `tokio 1.0`、`rust_decimal`（PG NUMERIC，sqlx 的 optional crate 不透传须直接声明）、
  `futures-util`（流式取行 TryStreamExt）、`uuid`、`chrono`、`urlencoding`、`base64`

### 前端（React + TypeScript）

- **布局**：三栏——左连接管理（250px）/ 中 SQL 编辑器 + 结果卡 / 右查询历史（260px）
- **pluginAPI.call 调用列表**：`run_query`（结果与最新历史一次带回）、`list_connections`、
  `save_connection`、`delete_connection`、`test_connection`、`list_history`、
  `delete_history`、`clear_history`
- **规范落地**：全 `var(--xxx)` 令牌、`wt-btn`/`wt-form-input`/`wt-modal` 组件体系、
  表单逐字段校验（失焦触发，`WorkTools.FieldError`）、结果走 `WorkTools.toast`、
  删除/清空走确认弹窗；自定义宽度规则加 `.app` 前缀

## 测试

- **单元测试**：`cargo test -p sql-console`（12 个）——只读守卫（放行/拒绝/OUTFILE/注释/
  引号感知多语句）、连接串构建（口令 URL 编码）、脱敏、历史增删截断、加密往返与错误密钥
- **功能链路**：`node scripts/plugin-functest.mjs`——依赖便携 MariaDB 真实链路
  （缺失自动跳过）；函数链断言真实查询/DATETIME 与 VARCHAR 解码正确性/只读拒绝/
  数据未变/历史管理；GUI 场景驱动真实控件执行查询并断言结果表格；
  未安装时自动部署、测后卸载并恢复注册表与历史文件
- **FFI 契约**：`plugin_api_version` = 2、`plugin_create` 导出

## 开发与调试

```bash
# Rust 后端
cargo check -p sql-console
cargo test -p sql-console

# 前端
cd plugins/sql-console/frontend && npm run dev

# 完整构建 + 打包
cd plugins/sql-console/frontend && npm run build
cargo build --release -p sql-console
# 然后用 scripts/build-plugins.sh 一键打包（自动发现）
```

## 已知限制

- v1 仅支持只读查询，不支持写操作（写入需求需后续放开开关）
- 单语句执行（不支持多语句批处理与存储过程 CALL）
- 结果展示上限 2000 行，超出截断（`truncated` 标记）
- PostgreSQL 真实链路未纳入自动测试（本机无 PG 实例；与 MySQL 共享同一执行框架，
  方言差异仅在连接串、事务语句与类型解码分支）
- 不支持 SSH 隧道连接、SSL 连接参数配置（局域网直连场景）
- 查询历史只记 SQL/连接名/行数/耗时，不记结果集
