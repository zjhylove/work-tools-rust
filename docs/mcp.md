# Work Tools MCP 服务器

`work-tools-mcp` 是宿主 crate（`tauri-app/src-tauri`）内的第二个 bin target：一个
headless 的 **AI MCP 服务器**（stdio 传输）。它复用 GUI 宿主的 `PluginManager` 加载
`~/.worktools/plugins` 的同一批插件 DLL（凭据走同一 keyring 存储），让 AI 客户端
（omp / Claude Code / Cursor 等）直接调用 Work Tools 的能力。

**核心场景**：本地集成调试时，经 SSH 把远端中间件（MySQL/Redis 等）与 K8s Service
转发到本地端口——本地启动的服务连 `127.0.0.1:<local_port>`，或走 HTTP 代理按域名
访问远端真实服务，完成端到端集成测试。

## 构建

```bash
cargo build --release --bin work-tools-mcp
# 产物：target/release/work-tools-mcp.exe（控制台程序，管道 stdio）
```

## 总开关（GUI ✦「AI 接入」弹窗）

弹窗顶部的「MCP 服务」开关是**硬闸门**，状态存 `~/.worktools/config/mcp-switch.json`（`{"enabled":bool}`）。
开关只管 Work Tools 自己的 MCP 服务，**与任何 AI 客户端的注册/配置完全解耦**：

- **开启**：`work-tools-mcp.exe` 正常服务——**已按下方任一方式配置了本 MCP 的客户端**即可使用。
- **关闭**：MCP 程序**启动即拒绝**（exit 2，stderr 提示去 GUI 开启）；**运行中的会话 ≤5s 内优雅退出**
  （卸载全部插件、隧道关闭）——对已配置/已挂载的任何客户端同样生效。闸门在 exe 内，客户端侧配置无法绕过。
- **未配置本 MCP 的客户端与该开关无关**（开关对它没有意义）。
- 默认关闭（闸门文件缺失 = 关）。重新开启后，客户端需重连（omp `o2ctl mcp reconnect work-tools` 或重启会话）。

## 客户端注册

### omp

```bash
o2ctl mcp mount work-tools -- D:\Project\Rust\work-tools-rust\target\release\work-tools-mcp.exe
```

### Claude Code

```bash
claude mcp add work-tools -- D:\Project\Rust\work-tools-rust\target\release\work-tools-mcp.exe
```

### Cursor（`.cursor/mcp.json`）

```json
{
  "mcpServers": {
    "work-tools": {
      "command": "D:\\Project\\Rust\\work-tools-rust\\target\\release\\work-tools-mcp.exe"
    }
  }
}
```

## 工作流：转发远端服务到本地

```
AI                              MCP 进程
 │ wt_ssh_connect                │ 连接 SSH（自动恢复该连接已存的转发规则）
 │ wt_forward(远端主机, 端口)     │ 建隧道，返回 rule.local_port
 │                               │ 本地服务 ⇄ 127.0.0.1:local_port ⇄ SSH ⇄ 远端服务
 │ wt_sql_query / wt_redis_*     │ 本地工具连 127.0.0.1:local_port 即可查询
 │ wt_http_request 127.0.0.1:…   │ 或经 wt_proxy_start 的域名代理访问
 │ wt_stop_forward / 断开        │ 隧道关闭
```

**隧道生命周期 = MCP 进程生命周期**：stdio EOF（AI 客户端断开会话）→ 进程退出 →
本实例内全部隧道关闭。会话级隧道是预期行为，不是缺陷。转发规则持久化在
`k8s-forward.json`，下次 `wt_ssh_connect` 时自动恢复。

## 工具总览（44 个）

### P0 — 转发 / 代理 / 发现（k8s-forward）

| 工具 | 作用 |
|---|---|
| `wt_kuboard_status` / `wt_kuboard_login` / `wt_kuboard_mfa` | Kuboard 登录态 / 登录（默认 use_saved 用 GUI 存储凭据）/ MFA |
| `wt_list_clusters` / `wt_list_namespaces` / `wt_list_services` / `wt_list_nodes` | 集群发现（Service 的 ports[].port、Node IP 供转发用） |
| `wt_list_ssh_connections` / `wt_add_ssh_connection` | SSH 连接配置列表 / 新增（密码仅首次配置传入） |
| `wt_ssh_connect` / `wt_ssh_disconnect` | 连接（自动恢复转发规则）/ 断开 |
| `wt_forward` | 手动隧道：`remote_host:remote_port → 127.0.0.1:local_port`（0=自动） |
| `wt_forward_service` | K8s Service（NodePort 模式）转发到本地 |
| `wt_list_forwards` / `wt_list_forward_rules` | 活跃隧道 / 持久化规则 |
| `wt_stop_forward` / `wt_remove_forward_rule` | 停隧道并删规则 / 删规则并停隧道 |
| `wt_proxy_start` / `wt_proxy_stop` / `wt_proxy_status` | 本地 HTTP 反向代理（K8s 规则自动注册域名映射） |
| `wt_list_proxy_mappings` / `wt_update_proxy_mapping` | 域名映射查询 / 修改 |

### P1 — SSH 执行 / SQL 只读 / Redis 只读

| 工具 | 作用 |
|---|---|
| `wt_ssh_exec` | SSH 持久会话执行命令（同连接保留 cwd/env） |
| `wt_ssh_list_connections` | ssh-session 连接列表（脱敏） |
| `wt_sql_list_connections` / `wt_sql_query` | SQL 连接列表 / **只读**查询（SELECT/SHOW/DESC/EXPLAIN/WITH 白名单 + READ ONLY 事务） |
| `wt_redis_list_connections` / `wt_redis_connect` | Redis 连接列表 / 连接（密码自动从存储还原，AI 零凭据） |
| `wt_redis_scan` / `wt_redis_key_info` / `wt_redis_get` / `wt_redis_search` | SCAN / 键信息 / 按类型读值 / 值搜索 |

### P2 — HTTP 调试 / 数据库文档 / 对象存储只读

| 工具 | 作用 |
|---|---|
| `wt_http_request` | 发 HTTP 请求（可打 `127.0.0.1:<隧道端口>` 验证转发链路） |
| `wt_dbdoc_list_connections` / `wt_dbdoc_list_tables` / `wt_dbdoc_table_info` / `wt_dbdoc_export` | 数据库 schema 查询与文档导出（密码恒置 null） |
| `wt_oss_list_connections` / `wt_oss_list_buckets` / `wt_oss_list_objects` / `wt_oss_download` | 对象存储只读（AK/SK 永不出现在结果中） |

### P3 — hrms 契约门禁 / 单测直跑（hrms-kit）

薄包装 managed-skills 的 Python 脚本（`tc-contract-gate`、`tc-contract-scaffold`、`tc-hrms-junit`）；脚本以 `--json` 模式运行，
MCP 层只返回单行紧凑 JSON（FAIL/WARN 列表、失败用例摘要），不把脚本过程日志灌进 AI 上下文。
插件配置（repo / jdk8 / python / scripts_dir / junit_module）存 `~/.worktools/history/plugins/hrms-kit.json`，
GUI 侧可在「hrms 契约工具」面板查看与修改。

| 工具 | 作用 |
|---|---|
| `wt_hrms_contract_gate` | 契约 docx/md ↔ 代码（Api 路由 / DTO 字段 / 必传 / 正则 / 嵌套类 / 错误码）↔ DDL/PO 实体三方检查。参数 `contracts`（路径或目录）`ddl` 可选。返回 `{ok, fail[], warn[], pass_count, contracts, ddl_tables}`，`ok=false` 即有漂移 |
| `wt_hrms_junit_run` | 纯单测 JUnit4 直跑（JUnitCore，绕过 surefire skip 与 test-classes 污染）。参数 `tests`（类全名或 .java 路径）`module` 默认 hrms-game-store。返回 `{ok, summary, tests_run, failures[{test,trace}], log_tail}` |
| `wt_hrms_contract_scaffold` | 契约 → 骨架代码（DTO / Api 接口方法 / Controller / Service；复用优先）。参数 `contracts`（路径或目录）`apply`（默认 false=dry-run）`out`（输出目录）`names`（按方法名覆盖类名）。返回 `{ok, mode, written, contracts:[{title,methods,new_files,reused,appends,codes,todos}]}` |

> 注意：宿主单次插件调用上限 30s（子进程超时钳 25-28s）。首次运行若需 `mvn -o compile` / 生成
> 依赖 classpath 可能超时，返回结构化超时错误（`ok:false, error`），重试一次或先在仓库手动预热即可。

## 只读 / 安全边界

- **凭据永不进 AI 上下文**：redis `get_saved_password`、object-storage `get_connection`
  等方法不暴露；db-doc `list_connections` 的 password 在 MCP 层置 null；Kuboard 登录
  默认 `use_saved`（密码仅在服务端内存中转）。
- **SQL 强制只读**：插件侧关键词白名单 + 服务端 `READ ONLY` 事务双保险；`DELETE` 等
  语句直接报错（`isError:true`）。
- **不暴露写方法**：redis 全部写命令、sql-console 的连接管理写方法、object-storage
  上传/删除、k8s-forward 的配置重置/导入等均不在工具列表中。
- 插件未安装时 `tools/list` 仍全量列出（schema 静态注册），调用时返回插件错误。

## 与 GUI 的关系

- **各自独立进程**：GUI 与 MCP 同时运行时各自加载插件 DLL，互不依赖；SSH/转发状态
  不共享（两边可同时连同一台 SSH 服务器）。
- **本地端口冲突**：两边同时占用同一 local_port 会在后启动方报错（透传给 AI，换
  `local_port` 重试即可）。
- **规则文件 last-write-wins**：`~/.worktools/history/plugins/k8s-forward.json` 由两边
  共享——MCP 会话期间避免在 GUI 里编辑转发规则。
- **编译器 ABI**：MCP exe 与插件 DLL 必须同 rustc 构建（与 GUI 宿主相同的铁律；
  混用会 0xC0000005）。

## 已知限制

- 宿主单次插件调用硬上限 **30s**：`wt_sql_query` / `wt_http_request` 的 `timeout_ms`
  在 MCP 层 clamp 到 ≤30000，`wt_ssh_exec` ≤25000（ssh-session 插件自身钳制）。
  超长 SQL 会失败——用 `rows_limit` 控制数据量。
- `wt_oss_list_objects` 无翻页 token；`truncated:true` 表示截断，用更窄的 `prefix`。
- 大输出限制均在插件内建：ssh exec 512KB、HTTP body 2MiB、SQL 行数 2000。

## 实现位置

| 文件 | 职责 |
|---|---|
| `tauri-app/src-tauri/src/bin/mcp.rs` | 进程入口：加载插件、SSH 保活轮询、serve、优雅退出 |
| `tauri-app/src-tauri/src/mcp/mod.rs` | stdio 主循环（逐行 JSON-RPC，EOF 退出） |
| `tauri-app/src-tauri/src/mcp/protocol.rs` | JSON-RPC 2.0 协议层（initialize/tools/list/tools/call/ping） |
| `tauri-app/src-tauri/src/mcp/tools.rs` | 41 工具注册表 + 参数塑形（P0/P1/P2） |

协议实现为手写最小 stdio JSON-RPC（零新依赖）；不引入 rmcp。
