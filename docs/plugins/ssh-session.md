# SSH 会话（ssh-session）

> 服务器命令执行（持久会话终端）：连接管理（密码/私钥）、同一 shell 内连续执行命令、命令历史（非交互）

## 功能特性

- 连接管理：多连接保存切换（密码 / 私钥文件两种认证），凭据经主密钥 AES-256-GCM 加密
  （密钥在系统凭据库），测试连接、编辑（凭据留空即保留原密文）、删除（连带关闭其会话）
- **持久会话终端**：选定连接 → 打开会话 → 同一 shell 通道内连续执行多条命令，
  cd/env 状态跨命令保留；提示符实时显示远端工作目录（`user@host:/tmp$`），
  会话闲置时左侧连接列表打绿点、点击自动重新绑定
- 终端式交互：Enter 执行（中文输入法组合态不误触）、`↑`/`↓` 翻本会话命令历史
  （最近 100 条）、`Ctrl+L` 清屏；点击日志任意处焦点回到输入行
- 输出语义：成功零打扰（无 `exit 0` 噪音），非零退出码红色高亮、超时/截断显式警告
- 会话生命周期：闲置 10 分钟自动回收；远端 `exit` 或断线自动检测并提示重新打开；
  会话随应用重启销毁（重开页面自动检测恢复绑定）
- 无 PTY：无回显/提示符干扰，输出干净；交互式程序（vim/top）不可用，
  无法中断运行中命令（`\x03` 无效）；持续输出类命令会挂到超时
- 超时控制：连接 10s、命令默认 25s（1-25s 可调，受宿主 30s 调用上限约束），
  非阻塞轮询实现，超时可干净返回并保留已收输出（timed_out 标记）
- 输出捕获：stdout/stderr 合并输出（终端语义，`handle_extended_data(Merge)`），
  UTF-8 降级，超过 512KB 截断标记
- 非阻塞协议：libssh2 非阻塞模式下所有包间往返调用（开通道/shell/取退出码/关闭）
  WouldBlock(-37) 轮询重试；命令以 `echo <marker>=$?` + `echo <pwdmark>=$PWD`
  双标记行定界（退出码 + 工作目录），行完整才判定，防半截误判
- 配置类错误快失败：私钥文件不存在先于 TCP 连接校验
- 命令历史：最近 50 条（含非零退出码），点击回填到终端输入行，删除/清空确认弹窗
- 错误消息脱敏：输出/报错中不出现明文凭据

## 使用方法

1. 左侧「+ 添加」创建连接（名称/主机/端口/用户名/认证方式），可先「测试连接」
2. 点选连接 → 点「打开会话」；该连接已有活会话时点击即自动绑定（列表绿点标识）
3. 终端内连续输入命令（cd/env 保留），Enter 执行；历史面板点击回填命令
4. 「关闭会话」结束；切换连接时若当前有会话会弹确认

## 技术实现

### 后端（Rust）

- **SSH 库**：`ssh2 0.9`（libssh2 绑定，与 k8s-forward 同库同构建路径）
- **会话建立**：`TcpStream::connect_timeout`(10s) → handshake → 认证（密码
  `userauth_password` / 私钥 `userauth_pubkey_file`）→ `set_blocking(false)`
- **非阻塞轮询**：`nb_call` 辅助统一处理 WouldBlock 重试（20ms 间隔，deadline 到期
  干净返回）；读循环只在空转时休眠（有数据连读）；EOF 双确认退出
- **持久会话协议**：`echo __WT_<nonce>_<seq>=$?` 结束标记（行完整才判定，防半截
  数字误判）；就绪探针吞掉登录横幅；复用会话失败不自动重跑命令（防非幂等命令
  重复执行），报错提示重开；续行符结尾的命令直接拒绝（会吞标记导致挂起）
- **纯同步执行**：无异步 I/O，跑在宿主 `spawn_blocking` 线程
  （宿主 30s 硬超时 → 本插件执行超时上限 25s）
- **凭据加密**：共享 `worktools_plugin_api::crypto::MasterKey`
  （服务名 `com.zj.worktools.ssh-session`），secret 恒为密文，对外一律脱敏；
  传输复用池以「主机|端口|用户|认证类型|凭据哈希」为指纹，凭据变更自动失效
- **handle_call 方法列表**：

| 方法 | 参数 | 返回值 |
|---|---|---|
| `test_connection` | 连接对象（明文凭据，扁平参数不落盘） | `{ ok, message }` |
| `save_connection` | 连接对象（新增 id 留空；凭据留空 = 保留原密文） | 脱敏后的连接 |
| `list_connections` | 无 | `[脱敏连接]` |
| `delete_connection` | `id` | `{ removed }`（同时关闭该连接的 shell 会话） |
| `open_shell` | `connection_id` | `{ session_id, reused, connection_name, username, host, cwd }` |
| `run_shell_cmd` | `session_id, command, timeout_ms?` | `{ result: { output, exit_code, cwd, duration_ms, timed_out, truncated }, history }` |
| `close_shell` | `session_id` | `{ closed }` |
| `list_shells` | 无 | `[活会话元信息]` |
| `list_history` / `delete_history` / `clear_history` | `id`（删除时） | `[CommandHistoryEntry]` |

- **数据存储**：`PluginStorage("ssh-session", "ssh-session.json")`
- **依赖库**：`ssh2 0.9`、`worktools-plugin-api`、`serde`/`serde_json`、`anyhow`、`tracing`

### 前端（React + TypeScript）

- **布局**：三栏——左连接管理（250px，活会话绿点标识）/ 中持久会话终端
  （提示符行内嵌输入框 + 滚动日志：命令/输出/系统提示/错误四类行，自动滚底）/
  右命令历史（260px，点击回填终端输入行）
- **pluginAPI.call 调用列表**：`open_shell`、`run_shell_cmd`、
  `close_shell`、`list_shells`（恢复会话绑定 + 连接列表打点）、`list_connections`、
  `save_connection`、`delete_connection`、`test_connection`、`list_history`、
  `delete_history`、`clear_history`
- **规范落地**：全 `var(--xxx)` 令牌、`wt-btn`/`wt-form-input`/`wt-modal` 组件体系、
  表单逐字段校验（失焦触发）、操作反馈走 `WorkTools.toast`、删除/清空走确认弹窗

## 测试

- **单元测试**：`cargo test -p ssh-session`（6 个）——加密往返与错误密钥、历史增删截断、
  脱敏、auth_type serde 往返（默认端口 22）
- **功能链路**：`node scripts/plugin-functest.mjs`——连接 CRUD、脱敏、编辑留空保留密文、
  死端口/私钥缺失/空命令干净报错、失败执行不记历史；GUI 场景（空表单校验、保存连接、
  死端口执行错误 toast、双主题截图）；未安装时自动部署、测后卸载
- **FFI 契约**：`plugin_api_version` = 2、`plugin_create` 导出
- **真实执行链路**：本机无 sshd，自动测试覆盖到错误路径为止；真实远程执行需手动验证
  （对接任意可连 SSH 服务器）

## 开发与调试

```bash
# Rust 后端
cargo check -p ssh-session
cargo test -p ssh-session

# 前端
cd plugins/ssh-session/frontend && npm run dev

# 完整构建 + 打包
cd plugins/ssh-session/frontend && npm run build
cargo build --release -p ssh-session
# 然后用 scripts/build-plugins.sh 一键打包（自动发现）
```

## 已知限制

- **持久会话模式**（非交互）：不支持交互式程序（vim/top）、密码 sudo；
  运行中的命令无法中断（无 PTY，`\x03` 无效），超时后残余输出会混入下一条结果
- 命令超时上限 25s（宿主 30s 硬超时）；输出上限 512KB（截断标记）
- 不校验服务器主机指纹（libssh2 默认接受任意 host key）——内网工具定位，
  严格校验需维护 known_hosts（v2 方向）
- 不支持交互式密码 sudo；Windows 远程主机需运行 OpenSSH Server
- 私钥仅支持文件路径方式（不支持粘贴私钥内容；PuTTY .ppk 格式需转换）
