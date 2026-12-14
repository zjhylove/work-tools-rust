# CSV/Excel 工具（csv-excel）

> 表格数据工具：CSV/XLSX 预览、CSV↔JSON 互转、CSV→SQL、大文件无损拆分

## 功能特性

- CSV 流式预览：分隔符自动嗅探（`,`/`;`/`\t`/`|`，样本 8KB 计数优先逗号）、引号字段规范解析、
  500 行展示上限（可调 2000）、总行数完整统计
- XLSX/XLS/ODS 预览：calamine 读取，工作表切换（≤100MB，xlsx 需整册加载）
- CSV → JSON：对象数组（表头为键，空值 → null，上限 1 万行）
- CSV → SQL：INSERT 语句（值 `''` 转义、空值 → NULL、表名/列名反引号包裹、表名校验）
- JSON → CSV：对象数组粘贴转 CSV（列取所有 key 首见顺序，csv crate 规范转义，LF 行尾）
- 大文件无损拆分：按原始字节行拆分（输出与输入逐字节一致），每片可选携带表头，
  命名 `xxx.part001.csv`，分片数上限 1000 防误操作

## 使用方法

1. 输入或「选择文件」（.csv/.xlsx/.xls/.ods），xlsx 时选择工作表，CSV 调分隔符/表头
2. 「加载预览」查看表格
3. 切换 tab：「转 JSON」「转 SQL」（填目标表名）、「JSON→CSV」（粘贴数组）、
   「拆分」（设每片行数与输出目录），生成后复制

## 技术实现

### 后端（Rust）

- **模块结构**：`lib.rs`（入口/分发）+ `csvx.rs`（解析封装/分隔符嗅探）+ `preview.rs`
  （CSV 流式 + XLSX）+ `convert.rs`（三种转换）+ `split.rs`（无损行拆分）
- **CSV 解析**：`csv` crate（RFC4180 规范），流式 `records()` 逐条，
  嗅探读样本统计候选分隔符出现次数（平票保持首个候选，逗号优先）
- **XLSX**：`calamine 0.29`（`Reader` trait——0.29 起由 OpenWorkbook 改名），
  整册加载带 100MB 上限；`Data::to_string()` 通用取值
- **拆分**：纯字节行拆分（`read_until` 原样写回），不做 CSV 规范化重写
- **handle_call 方法列表**：

| 方法 | 参数 | 返回值 |
|---|---|---|
| `preview_csv` | `path, delimiter?=auto, has_header?=true, rows_limit?` | `{ kind, headers, rows, total_rows, truncated, delimiter_used, duration_ms, file_size, sheets: [] }` |
| `preview_xlsx` | `path, sheet?, rows_limit?` | 同上（`sheets` 为全部工作表名） |
| `csv_to_json` / `csv_to_sql` | `path, delimiter?, has_header?, rows_limit?(, table)` | `{ output, rows, columns, truncated }` |
| `json_to_csv` | `json, delimiter?` | 同上 |
| `split_csv` | `path, lines_per_file, output_dir?, has_header?` | `{ files, total_data_lines }` |

- **依赖库**：`csv 1.3`、`calamine 0.29`、`rust_xlsxwriter 0.79`（仅 dev，xlsx 夹具）、
  `tempfile`（dev）；注意 sqlx 系 optional crate 教训——calamine 为直接依赖，无透传问题

### 前端（React + TypeScript）

- **布局**：文件路径栏 + 选项栏（分隔符/表头/工作表）+ 五 tab
  （预览 / 转 JSON / 转 SQL / JSON→CSV / 拆分），转换输出 textarea + 复制
- **pluginAPI.call 调用列表**：`preview_csv`、`preview_xlsx`、`csv_to_json`、`csv_to_sql`、
  `json_to_csv`、`split_csv`；`open_file_dialog` / `open_folder_dialog`
- **规范落地**：全 `var(--xxx)` 令牌、表名必填校验走 `WorkTools.FieldError`、
  操作反馈走 `WorkTools.toast`、自定义宽度规则加 `.app` 前缀

## 测试

- **单元测试**：`cargo test -p csv-excel`（14 个）——分隔符嗅探（平票/无候选/显式/拒绝）、
  CSV 预览（引号字段/截断/统计）、xlsx 夹具读写往返（rust_xlsxwriter 造册 → calamine 断言，
  含 sheet 参数与错误表）、JSON/SQL 转换（转义/NULL/非法表名/行上限）、JSON→CSV
  （往返/非数组/空数组拒绝）、拆分（带表头/无表头/空文件/缺失文件）
- **功能链路**：`node scripts/plugin-functest.mjs`——本地临时 CSV 真实链路：
  函数链（嗅探预览/引号字段/JSON 与 SQL 转换/拆分分片带表头/错误路径）+
  GUI 场景（路径输入驱动预览表格断言、双主题截图）；未安装时自动部署、测后卸载
- **FFI 契约**：`plugin_api_version` = 2、`plugin_create` 导出

## 开发与调试

```bash
# Rust 后端
cargo check -p csv-excel
cargo test -p csv-excel

# 前端
cd plugins/csv-excel/frontend && npm run dev

# 完整构建 + 打包
cd plugins/csv-excel/frontend && npm run build
cargo build --release -p csv-excel
# 然后用 scripts/build-plugins.sh 一键打包（自动发现）
```

## 已知限制

- JSON→CSV 仅接受扁平对象数组（嵌套值 JSON 字符串化）；CSV→JSON 空值统一转 null
  （与空字符串不可区分）
- 转换上限 1 万行（桥接全量回传）；预览上限 2000 行
- 拆分为原始行拆分：不校验各分片内 CSV 引号完整性（跨行引号字段会被切开——
  规范上多行字段应整体保留，见 v2 方向：基于 csv crate 的记录级拆分）
- XLSX 预览为整册加载（100MB 上限），不支持流式
- 不支持写 XLSX 输出（rust_xlsxwrite 已在 dev-deps，v2 可加 CSV→XLSX 转换）
