# 加密编码工具（crypto-tools）

> 常用加密 / 签名 / 编码算法计算：哈希、HMAC、对称加密、密钥派生、URL/Base64/Hex 编码。算法清单对齐 [jyshare.com/crypto](https://www.jyshare.com/crypto/) 全部 29 种（外加 URL 编解码），输出与 [CryptoJS 4.2.0](https://github.com/brix/crypto-js) 逐字节互通。

## 功能特性

- **31 项算法**，下拉框按 5 分组展示：对称加密（7）、摘要（8）、HMAC（6）、密钥派生（2）、编码（8，含 URL 编解码 2）
- **动态密钥栏**：密钥输入框随所选算法自动切换语义与显隐——对称加密显示「密码/密钥」、HMAC 显示「密钥」、PBKDF2/EvpKDF 显示「盐值 Salt」，摘要与编码不显示
- **方向切换**：对称加密支持 加密/解密，可逆编码支持 编码/解码，一键往返
- **结果作为输入**：把输出填回输入框并自动翻转到逆向方向，方便解密/解码往返
- **Hex 大写开关**：摘要、HMAC、KDF 及字节类编码输出可切换大写
- **PBKDF2 迭代次数**：可自定义（默认 250000，最小值 1；非数字输入回退默认值）
- **实时计算**：输入变化 200ms 防抖自动计算，结果一键复制到系统剪贴板
- **实例演示 / 清空**：每种算法带示例输入与示例密钥

## 使用方法

1. **选择算法** — 页面右上角下拉框按分组选择；标题随算法变化（如「🔐 AES工具」）
2. **输入内容** — 输入要处理的文本；解密/解码时输入密文（如 `U2FsdGVkX1...` 或 base64）
3. **密钥栏** — 按算法提示输入密码（对称）、密钥（HMAC）或盐值（KDF）；摘要/编码无需密钥
4. **方向切换** — 对称加密点「加密/解密」，编码点「编码/解码」
5. **计算** — 结果实时显示在下方；可用「结果作为输入」自动翻转方向做往返验证
6. **复制** — 点击「复制」将结果写入系统剪贴板

### 常见用例

| 场景 | 算法 | 步骤 |
|------|------|------|
| 文件校验 | `MD5` / `SHA-256` | 输入内容 → 复制小写摘要；可勾选「Hex 大写」 |
| HMAC 签名 | `HMAC-SHA256` | 输入内容 + 密钥 → 得到 64 位 hex |
| 密码派生 | `PBKDF2` | 输入密码 + 盐值 → 调整迭代次数（如 250000） |
| 文本加密 | `AES` | 输入明文 + 密码 → 加密得 `U2FsdGVkX1...`；解密时粘贴该串 + 同密码 |
| Web 传参 | `URL 编码` | 输入含 `&`、`=`、空格、中文的文本 → 编码后放入 URL |
| 存储字节 | `Base64` / `Hex` | 中文等内容编码为 ASCII 安全形式 |

### 与 CryptoJS 互通

- 对称加密采用 OpenSSL 旧格式封装：`Base64("Salted__" + 8字节盐 + 密文)`，与 `CryptoJS.AES.encrypt(text, password).toString()` 完全一致。因每次加密使用随机盐，**同一明文的两次加密结果不同**，解密只需密码正确即可
- `SHA-3` = Keccak-512（CryptoJS `SHA3` 默认输出长度，非标准 SHA3-512）
- 编码互转：`utf8` 与 `hex` 同语义（jyshare 约定）；`utf16` 默认大端；`base64url` 无填充

## 技术实现

### 后端（Rust）

**模块结构**：
- `src/lib.rs` — 插件主入口，实现 Plugin trait；约 800 行，纯函数计算、无状态、无持久化

**核心设计**：
- `CryptoTools` 为 unit-like struct（空结构体），所有方法即算即返
- 对称加密统一走 `openssl_seal` / `openssl_open`：密码经 `EVP_BytesToKey`（MD5 循环）派生 key+iv，块密码用 CBC + PKCS7 填充，流密码自反
- Rabbit / RabbitLegacy 由 CryptoJS `rabbit.js` 忠实移植（手写实现，无现成 crate）
- RC4 / RC4Drop 手写 KSA+PRGA（RC4Drop 丢弃前 192 个密钥流字 = 768 字节，CryptoJS 默认语义）
- 所有输出与 CryptoJS 参照向量逐字节比对验证

**handle_call 方法列表**：

| 方法 | 参数 | 返回值 | 说明 |
|------|------|--------|------|
| `compute` | `{algorithm: string, input: string, key?: string, uppercase?: bool, decode?: bool, iterations?: u32}` | `{output: string}` | 统一计算入口，算法 id 见下表 |

**算法清单（`algorithm` 取值）**：

| 分组 | 算法 |
|------|------|
| 对称加密 | `aes` `des` `tripledes` `rc4` `rc4drop` `rabbit` `rabbitlegacy` |
| 摘要 | `md5` `sha1` `sha224` `sha256` `sha384` `sha512` `sha3` `ripemd160` |
| HMAC | `hmacmd5` `hmacsha1` `hmacsha224` `hmacsha256` `hmacsha384` `hmacsha512` |
| 密钥派生 | `pbkdf2` `evpkdf` |
| 编码 | `url_encode` `url_decode` `base64` `base64url` `hex` `latin1` `utf8` `utf16` |

参数约定：
- `key` — 对称加密=密码；HMAC=密钥；PBKDF2/EvpKDF=盐值；摘要/编码忽略；HMAC/对称缺 key 时返回明确错误
- `decode` — 对称加密=解密；可逆编码=解码（`url_encode` 传 `true` 即解码）
- `uppercase` — 对 hex 类输出生效
- `iterations` — 仅 `pbkdf2` 使用

**错误处理**：
- 参数缺失与参数类型错误区分提示（如「缺少 input 参数」vs「input 参数类型错误：应为字符串」）
- 解密填充校验失败返回「解密失败：<底层错误>」（错误密码可被检测，而非静默输出乱码）
- Base64 解码前过滤全部 ASCII 空白，多行/折行输入可正常解码
- 错误消息均为中文描述（缺失参数、类型错误、解密失败等），便于定位问题

**数据存储**：无。所有操作为即时计算，不持久化任何数据。

**依赖的外部库**：

| crate | 用途 |
|-------|------|
| `worktools-plugin-api` | Plugin trait |
| `md-5` `sha1` `sha2` `sha3` `ripemd` | 摘要算法 |
| `hmac` | HMAC |
| `pbkdf2` | PBKDF2 密钥派生 |
| `aes` `des` `cbc` | 块密码 |
| `base64` | Base64 / Base64URL |
| `percent-encoding` | URL 编解码 |
| `getrandom` | OpenSSL 随机盐 |

### 前端（React + TypeScript）

**组件结构**：

```
App.tsx
├── page-header           -- 横幅：算法标题 + 分组下拉选择器（5 个 optgroup）
└── content-body
    ├── io-label-row      -- 「输入内容」标签 + 字符计数
    ├── textarea.io-input -- 输入文本框
    ├── options-row       -- 动态密钥栏（按算法显隐）/ 方向切换按钮组 / PBKDF2 迭代次数
    ├── action-row        -- 计算（带 loading 态）/ 实例演示 / 清空
    └── output-section
        ├── 处理结果行      -- Hex 大写开关 / 结果作为输入 / 复制
        ├── textarea.io-output -- 输出文本框
        └── io-error      -- 错误提示
```

**关键机制**：
- **动态密钥栏**：`keyKind(id)` 按算法返回 `password` / `hmac` / `salt` / `null`，驱动密钥框的显隐、标签与占位文案
- **方向切换**：`dirKind(id)` 返回 `cipher` / `codec` / `null`；对称加密显示 加密/解密，可逆编码显示 编码/解码，摘要/HMAC/KDF/URL 不显示
- **在途请求保护**：`seqRef` 序号守卫确保只有最后一次发起的计算落地，迟到响应不覆盖新状态；计算期间按钮禁用并显示 spinner
- **实时计算**：输入/算法/密钥/方向/迭代任一变化，200ms 防抖后自动调用后端
- **结果作为输入**：`reverseOf(id)` 返回逆向算法（同算法翻方向，或 url_encode↔url_decode 换算法），输出填回输入并自动翻转

**pluginAPI.call 调用**：所有计算走 `window.pluginAPI.call("crypto-tools", "compute", params)` 桥接后端，前端不实现任何算法逻辑。

**前端依赖**：React 18 + TypeScript + Vite，无第三方运行时依赖。

## 开发与调试

```bash
# Rust 后端
cargo check -p crypto-tools                # 类型检查
cargo test -p crypto-tools                  # 9 项测试：与 CryptoJS 参照向量逐字节比对

# 前端
cd plugins/crypto-tools/frontend
npm run dev                                  # 启动 Vite 开发服务器
npm run build                                # TypeScript 检查 + 构建到 assets/

# 全链路
node scripts/plugin-functest.mjs --no-build  # crypto-tools 16 项真实链路断言
```

## 已知限制

- `sha3` 为 Keccak-512（CryptoJS `SHA3` 语义），与标准 FIPS 202 SHA3-512 输出不同，不可混用
- 对称加密仅支持密码口令模式（OpenSSL 旧格式），不支持直接指定 key/iv 的 raw 加密
- 每次加密使用随机盐，同一明文的密文结果不同（解密不受影响）
- `latin1` 编码遇超出单字节范围（>0xFF）的字符会报错
- 无非对称加密（RSA/ECC）、签名验签类算法；如需要可后续扩展