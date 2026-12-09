import { useState, useEffect, useRef } from "react";
import "./App.css";

// 引导脚本注入的全局桥（与其它插件一致）
declare global {
  interface Window {
    pluginAPI: { call: (pluginId: string, method: string, params: any) => Promise<any> };
    WorkTools: { toast: { success(m: string): void; error(m: string): void } };
  }
}

interface AlgoItem { id: string; label: string; sample?: string; keySample?: string }

// 算法清单与 jyshare.com/crypto 对齐（外加 URL 编解码）
const GROUPS: { label: string; items: AlgoItem[] }[] = [
  {
    label: "对称加密",
    items: [
      { id: "aes", label: "AES", sample: "会议纪要：周五 15:00", keySample: "Demo-Password" },
      { id: "des", label: "DES", sample: "DES legacy demo", keySample: "Demo-Password" },
      { id: "tripledes", label: "TripleDES", sample: "TripleDES demo", keySample: "Demo-Password" },
      { id: "rc4", label: "RC4", sample: "RC4 legacy demo 中文", keySample: "Demo-RC4-Password" },
      { id: "rc4drop", label: "RC4Drop", sample: "RC4Drop 丢弃 768 字节测试", keySample: "Demo-RC4Drop-Password" },
      { id: "rabbit", label: "Rabbit", sample: "Rabbit round-trip 中文", keySample: "Demo-Rabbit-Password" },
      { id: "rabbitlegacy", label: "RabbitLegacy", sample: "RabbitLegacy 旧版兼容测试", keySample: "Demo-Rabbit-Password" },
    ],
  },
  {
    label: "摘要",
    items: [
      { id: "md5", label: "MD5", sample: "The quick brown fox jumps over the lazy dog" },
      { id: "sha1", label: "SHA-1", sample: "The quick brown fox jumps over the lazy dog" },
      { id: "sha224", label: "SHA-224", sample: "The quick brown fox jumps over the lazy dog" },
      { id: "sha256", label: "SHA-256", sample: "The quick brown fox jumps over the lazy dog" },
      { id: "sha384", label: "SHA-384", sample: "The quick brown fox jumps over the lazy dog" },
      { id: "sha512", label: "SHA-512", sample: "The quick brown fox jumps over the lazy dog" },
      { id: "sha3", label: "SHA-3 / Keccak", sample: "The quick brown fox jumps over the lazy dog" },
      { id: "ripemd160", label: "RIPEMD-160", sample: "The quick brown fox jumps over the lazy dog" },
    ],
  },
  {
    label: "HMAC",
    items: [
      { id: "hmacmd5", label: "HMAC-MD5", sample: "The quick brown fox jumps over the lazy dog", keySample: "key" },
      { id: "hmacsha1", label: "HMAC-SHA1", sample: "The quick brown fox jumps over the lazy dog", keySample: "key" },
      { id: "hmacsha224", label: "HMAC-SHA224", sample: "The quick brown fox jumps over the lazy dog", keySample: "key" },
      { id: "hmacsha256", label: "HMAC-SHA256", sample: "The quick brown fox jumps over the lazy dog", keySample: "key" },
      { id: "hmacsha384", label: "HMAC-SHA384", sample: "The quick brown fox jumps over the lazy dog", keySample: "key" },
      { id: "hmacsha512", label: "HMAC-SHA512", sample: "The quick brown fox jumps over the lazy dog", keySample: "key" },
    ],
  },
  {
    label: "密钥派生",
    items: [
      { id: "pbkdf2", label: "PBKDF2", sample: "password", keySample: "salt" },
      { id: "evpkdf", label: "EvpKDF", sample: "password", keySample: "1234567890abcdef" },
    ],
  },
  {
    label: "编码",
    items: [
      { id: "url_encode", label: "URL 编码", sample: "你好 world?a=1&b=2" },
      { id: "url_decode", label: "URL 解码", sample: "%E4%BD%A0%E5%A5%BD%20world%3Fa%3D1%26b%3D2" },
      { id: "base64", label: "Base64", sample: "你好，Runoob！" },
      { id: "base64url", label: "Base64URL", sample: "中文与 emoji 😀" },
      { id: "hex", label: "Hex", sample: "Hello 中文" },
      { id: "latin1", label: "Latin1", sample: "Hello Café" },
      { id: "utf8", label: "UTF-8 字节", sample: "你好，UTF-8 😀" },
      { id: "utf16", label: "UTF-16 字节", sample: "中文与 emoji 😀" },
    ],
  },
];

const ALL_ALGOS: AlgoItem[] = GROUPS.flatMap((g) => g.items);
const findAlgo = (id: string) => ALL_ALGOS.find((a) => a.id === id);

// 密钥栏动态语义：对称加密=密码、HMAC=密钥、KDF=盐值；摘要/编码不显示
type KeyKind = "password" | "hmac" | "salt" | null;
function keyKind(id: string): KeyKind {
  if (id.startsWith("hmac")) return "hmac";
  if (["pbkdf2", "evpkdf"].includes(id)) return "salt";
  if (["aes", "des", "tripledes", "rc4", "rc4drop", "rabbit", "rabbitlegacy"].includes(id)) return "password";
  return null;
}
const KEY_LABEL: Record<Exclude<KeyKind, null>, string> = {
  password: "密码 / 密钥",
  hmac: "密钥",
  salt: "盐值 Salt",
};

// 方向切换：对称加密（加密/解密）、可逆编码（编码/解码）；URL 编解码自身即方向
type DirKind = "cipher" | "codec" | null;
function dirKind(id: string): DirKind {
  if (["aes", "des", "tripledes", "rc4", "rc4drop", "rabbit", "rabbitlegacy"].includes(id)) return "cipher";
  if (["base64", "base64url", "hex", "latin1", "utf8", "utf16"].includes(id)) return "codec";
  return null;
}

// hex 输出类算法提供大小写切换
const HEX_CASE = (a: string) =>
  ["md5", "sha1", "sha224", "sha256", "sha384", "sha512", "sha3", "ripemd160",
   "hmacmd5", "hmacsha1", "hmacsha224", "hmacsha256", "hmacsha384", "hmacsha512",
   "pbkdf2", "evpkdf", "hex", "latin1", "utf8", "utf16"].includes(a);

// 结果作为输入的逆向方向
function reverseOf(id: string): string | null {
  const dk = dirKind(id);
  if (dk) return id; // 同算法翻转方向
  if (id === "url_encode") return "url_decode";
  if (id === "url_decode") return "url_encode";
  return null;
}

function App() {
  const [algorithm, setAlgorithm] = useState("md5");
  const [input, setInput] = useState("");
  const [key, setKey] = useState("");
  const [uppercase, setUppercase] = useState(false);
  const [decode, setDecode] = useState(false); // cipher=解密, codec=解码
  const [iterations, setIterations] = useState("250000");
  const [output, setOutput] = useState("");
  const [error, setError] = useState("");
  const [computing, setComputing] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout>>();
  // 在途请求序号：只允许最后一次发起的计算落地，防止迟到响应覆盖新状态
  const seqRef = useRef(0);

  const kk = keyKind(algorithm);
  const dk = dirKind(algorithm);
  const isPbkdf2 = algorithm === "pbkdf2";

  const doCompute = async () => {
    const seq = ++seqRef.current;
    if (!input) {
      setOutput("");
      setError("");
      setComputing(false);
      return;
    }
    setComputing(true);
    try {
      const params: Record<string, unknown> = { algorithm, input };
      if (kk) params.key = key;
      if (dk || algorithm.startsWith("url_")) {
        // url_ 编解码自身即方向；codec/cipher 用 decode 参数
        params.decode = algorithm.startsWith("url_") ? algorithm === "url_decode" : decode;
      }
      if (HEX_CASE(algorithm)) params.uppercase = uppercase;
      if (isPbkdf2) params.iterations = Math.max(1, parseInt(iterations) || 250000);
      const r = await window.pluginAPI.call("crypto-tools", "compute", params);
      if (seq !== seqRef.current) return; // 迟到的旧请求，丢弃
      setOutput(String(r?.output ?? ""));
      setError("");
    } catch (e) {
      if (seq !== seqRef.current) return;
      setOutput("");
      setError(
        String(e)
          .replace(/^Error:\s*/, "")
          .replace(/^插件方法调用失败:\s*/, "")
      );
    } finally {
      if (seq === seqRef.current) setComputing(false);
    }
  };

  // 实时计算：任一输入变化后 200ms 防抖触发
  useEffect(() => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(doCompute, 200);
    return () => {
      if (timer.current) clearTimeout(timer.current);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [input, algorithm, key, uppercase, decode, iterations]);

  const copyOutput = async () => {
    if (!output) return;
    try {
      await navigator.clipboard.writeText(output);
      window.WorkTools.toast.success("已复制到剪贴板");
    } catch {
      window.WorkTools.toast.error("复制失败");
    }
  };

  // 结果作为输入：输出填回输入并切换到逆向方向
  const resultToInput = () => {
    if (!output) return;
    const rev = reverseOf(algorithm);
    if (!rev) return;
    setInput(output);
    if (rev === algorithm) setDecode(!decode);
    else setAlgorithm(rev);
  };

  const clearAll = () => {
    setInput("");
    setOutput("");
    setError("");
  };

  const loadSample = () => {
    const a = findAlgo(algorithm);
    setInput(a?.sample ?? "");
    if (kk && a?.keySample && !key) setKey(a.keySample);
  };

  const current = findAlgo(algorithm);
  const currentLabel = current?.label ?? algorithm;
  const reversible = dk !== null || algorithm.startsWith("url_");

  return (
    <div className="crypto-tools">
      {/* 页头：标题随算法变化 + 算法下拉（分组） */}
      <div className="page-header">
        <h1>🔐 {currentLabel}工具</h1>
        <select
          className="algo-select"
          value={algorithm}
          onChange={(e) => {
            const next = e.target.value;
            if (next !== algorithm) {
              // 立即清空旧算法残留，避免防抖窗口内旧输出/错误被复制或作为输入
              setOutput("");
              setError("");
            }
            setAlgorithm(next);
            setDecode(false);
          }}
          title="切换算法"
        >
          {GROUPS.map((g) => (
            <optgroup key={g.label} label={g.label}>
              {g.items.map((item) => (
                <option key={item.id} value={item.id}>
                  {item.label}
                </option>
              ))}
            </optgroup>
          ))}
        </select>
      </div>

      <div className="content-body">
        {/* 输入内容 */}
        <div className="io-label-row">
          <span className="io-label">输入内容</span>
          <span className="io-meta">{input.length} 字符</span>
        </div>
        <textarea
          className="io-input"
          value={input}
          onInput={(e) => setInput((e.target as HTMLTextAreaElement).value)}
          placeholder={decode ? "输入密文 / 编码后的内容..." : "输入需要处理的文本..."}
          spellCheck={false}
        />

        {/* 动态密钥栏（按算法显隐） + 方向切换 + 迭代次数 */}
        <div className="options-row">
          {kk && (
            <div className="key-field">
              <label htmlFor="algo-key">{KEY_LABEL[kk]}</label>
              <input
                id="algo-key"
                type="text"
                value={key}
                onInput={(e) => setKey((e.target as HTMLInputElement).value)}
                placeholder={kk === "password" ? "输入密码（OpenSSL 旧格式，与 CryptoJS 互通）" : kk === "hmac" ? "输入 HMAC 密钥" : "输入盐值（文本）"}
                spellCheck={false}
              />
            </div>
          )}
          {dk && (
            <div className="dir-toggle">
              {dk === "cipher" ? (
                <>
                  <button className={`dir-btn ${!decode ? "active" : ""}`} onClick={() => setDecode(false)}>加密</button>
                  <button className={`dir-btn ${decode ? "active" : ""}`} onClick={() => setDecode(true)}>解密</button>
                </>
              ) : (
                <>
                  <button className={`dir-btn ${!decode ? "active" : ""}`} onClick={() => setDecode(false)}>编码</button>
                  <button className={`dir-btn ${decode ? "active" : ""}`} onClick={() => setDecode(true)}>解码</button>
                </>
              )}
            </div>
          )}
          {isPbkdf2 && (
            <div className="key-field">
              <label htmlFor="pbkdf2-iters">迭代次数</label>
              <input
                id="pbkdf2-iters"
                type="number"
                min={1}
                value={iterations}
                onInput={(e) => setIterations((e.target as HTMLInputElement).value)}
              />
            </div>
          )}
        </div>

        {/* 操作按钮行 */}
        <div className="action-row">
          <button className="wt-btn wt-btn--primary action-btn" onClick={doCompute} disabled={!input || computing}>
            {computing && <span className="wt-spinner" />}
            {computing ? "计算中..." : "计算"}
          </button>
          <button className="wt-btn wt-btn--secondary action-btn" onClick={loadSample}>实例演示</button>
          <button className="wt-btn wt-btn--secondary action-btn" onClick={clearAll} disabled={!input && !output}>清空</button>
        </div>

        {/* 处理结果 */}
        <div className="io-label-row output-row">
          <span className="io-label">处理结果</span>
          <div className="output-actions">
            {HEX_CASE(algorithm) && (
              <label className="hex-case">
                <input type="checkbox" checked={uppercase} onChange={(e) => setUppercase(e.target.checked)} />
                Hex 大写
              </label>
            )}
            {reversible && (
              <button
                className="wt-btn wt-btn--secondary action-btn"
                onClick={resultToInput}
                disabled={!output}
                title="把输出填回输入并切换到逆向方向"
              >
                结果作为输入
              </button>
            )}
            <button className="wt-btn wt-btn--primary action-btn" onClick={copyOutput} disabled={!output}>复制</button>
          </div>
        </div>
        <textarea className="io-output" value={output} readOnly placeholder="处理结果..." spellCheck={false} />
        {error && <div className="io-error">! {error}</div>}
      </div>
    </div>
  );
}

export default App;
