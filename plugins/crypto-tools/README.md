# crypto-tools 加密编码工具

常用加密 / 签名 / 编码算法计算插件。算法清单对齐 [jyshare.com/crypto](https://www.jyshare.com/crypto/) 全部 29 种（外加 URL 编解码），输出与 [CryptoJS 4.2.0](https://github.com/brix/crypto-js) 逐字节互通。

## 架构

- **后端**: `src/lib.rs`，Rust + WebCrypto 系 crate（`md-5` / `sha1` / `sha2` / `sha3` / `ripemd` / `hmac` / `pbkdf2` / `aes` / `des` / `cbc` / `base64` / `percent-encoding` / `getrandom`），cdylib 插件，导出 `plugin_create()`。
- **前端**: `frontend/` (React + Vite)，构建输出到 `assets/`，经 `window.pluginAPI.call("crypto-tools", "compute", params)` 调用后端。
- Rabbit / RabbitLegacy / RC4 为手写实现（无现成 crate），从 CryptoJS 源码忠实移植，测试向量逐字节比对通过。

## 算法清单

| 分组 | 算法 id | 说明 |
|---|---|---|
| 对称加密 | `aes` | AES-CBC(256) + PKCS7，密码派生 | key |
| | `des` | DES-CBC(64) + PKCS7 |
| | `tripledes` | 3DES-CBC(192) + PKCS7 |
| | `rc4` | RC4 流密码，密码派生 32 字节 key |
| | `rc4drop` | RC4，丢弃前 192 个密钥流字（= 768 字节，CryptoJS 默认 `drop: 192`） |
| | `rabbit` | Rabbit 流密码（16 字节 key） |
| | `rabbitlegacy` | Rabbit 旧版密钥序（不交换字节序） |
| 摘要 | `md5` / `sha1` / `sha224` / `sha256` / `sha384` / `sha512` / `sha3` / `ripemd160` | `sha3` = Keccak-512（CryptoJS `SHA3` 默认，非标准 SHA3-512） |
| HMAC | `hmacmd5` / `hmacsha1` / `hmacsha224` / `hmacsha256` / `hmacsha384` / `hmacsha512` | 需提供密钥 |
| 密钥派生 | `pbkdf2` | PBKDF2-HMAC-SHA256，128 位输出，可配迭代次数（默认 250000） |
| | `evpkdf` | OpenSSL `EVP_BytesToKey`（MD5 循环） |
| 编码 | `url_encode` / `url_decode` | 空格编码为 `%20`（RFC 3986 非保留字符全转义） |
| | `base64` | 标准 Base64（带填充） |
| | `base64url` | URL 安全 Base64（`-` `_`，无填充） |
| | `hex` | 文本 ↔ UTF-8 字节的十六进制 |
| | `latin1` | 单字节映射，超出 0xFF 报错 |
| | `utf8` | 与 `hex` 同支路（jyshare 语义） |
| | `utf16` | UTF-16 大端字节序 |

## compute 接口

前后端共用同一参数签名（无参必填项除外均可选）：

```
compute(algorithm, input, key?, uppercase?, decode?, iterations?)
```

| 参数 | 类型 | 说明 |
|---|---|---|
| `algorithm` | string | 必填，上表 id |
| `input` | string | 必填，输入文本 |
| `key` | string | 对称加密=密码；HMAC=密钥；PBKDF2/EvpKDF=盐值；摘要/编码忽略 |
| `uppercase` | bool | hex 类输出（摘要/HMAC/KDF/hex/latin1/utf8/utf16）大写 |
| `decode` | bool | 对称加密=解密；可逆编码（url/base64/base64url/hex/latin1/utf8/utf16）=解码；url_encode 传 `true` 即解码 |
| `iterations` | u32 | 仅 `pbkdf2`，1–10,000,000，默认 250000 |

返回 `{ "output": string }`；错误经 `method_error!` 抛出，前端显示在结果下方。

### 示例

```json
{ "algorithm": "md5",            "input": "abc" }                                 // → 900150983cd24fb0d6963f7d28e17f72
{ "algorithm": "aes",            "input": "你好", "key": "Demo-Password" }        // → U2FsdGVkX1...(加密)
{ "algorithm": "aes",            "input": "<上一步输出>", "key": "Demo-Password", "decode": true }  // → 你好
{ "algorithm": "pbkdf2",         "input": "password", "key": "salt", "iterations": 250000 }         // → 485fb4210c882c6b3b412edb8363f111
{ "algorithm": "hmacsha256",     "input": "abc", "key": "k" }                    // → 64 位 hex
{ "algorithm": "base64",         "input": "你好" }                               // → 5L2g5aW9
{ "algorithm": "base64",         "input": "5L2g5aW9", "decode": true }           // → 你好
{ "algorithm": "hex",            "input": "abc", "uppercase": true }             // → 616263
{ "algorithm": "url_encode",     "input": "a b&c=1" }                            // → a%20b%26c%3D1
```

## 互通性（CryptoJS）

- **对称加密**: OpenSSL 旧格式封装 `Base64("Salted__" ‖ 盐(8) ‖ 密文)`，与 `CryptoJS.AES.encrypt(text, password).toString()` 完全一致（含随机盐，每次结果不同；解密需同密码）。
- **key 派生**: `EVP_BytesToKey` + MD5（`CryptoJS.evp_kdf` / OpenSSL `-md md5` 语义）。
- **兔子家族**: Rabbit / RabbitLegacy 与 `CryptoJS.Rabbit` / `CryptoJS.RabbitLegacy` 逐字节一致（默认 16 字节 key + 8 字节随机 IV）。
- **编码**: utf16 默认大端；base64url 无填充。

## 验证

```bash
cargo test -p crypto-tools        # 9 项：与 CryptoJS 参照向量逐字节比对 + OpenSSL 全链路往返 + 错误密码拒绝
node scripts/plugin-functest.mjs --no-build   # 含 crypto-tools 14 项真实链路断言
```

参照向量生成脚本见 `target/tmp/vecgen/`（`crypto-js@4.2.0`）。

## 前端交互

- 页头右侧**算法下拉**（5 分组：对称加密 / 摘要 / HMAC / 密钥派生 / 编码），标题随算法变化。
- **密钥栏按算法动态显隐**：对称加密=「密码/密钥」、HMAC=「密钥」、KDF=「盐值 Salt」，摘要/编码不显示。
- **方向切换**：对称加密（加密/解密）、可逆编码（编码/解码）；「结果作为输入」把输出填回输入并自动翻转到逆向，便于往返。
- **Hex 大写** 开关仅对 hex 类输出算法显示；**迭代次数** 仅 PBKDF2 显示。
- 输入变化实时计算（200ms 防抖），结果可一键复制到系统剪贴板。