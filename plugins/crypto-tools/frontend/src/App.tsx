import { useState, useEffect, useRef } from "react";
import "./App.css";

// 引导脚本注入的全局桥（与其它插件一致）
declare global {
  interface Window {
    pluginAPI: { call: (pluginId: string, method: string, params: any) => Promise<any> };
    WorkTools: { toast: { success(m: string): void; error(m: string): void } };
  }
}

interface AlgoItem { id: string; label: string }

const GROUPS: { label: string; items: AlgoItem[] }[] = [
  {
    label: "哈希",
    items: [
      { id: "md5", label: "MD5" },
      { id: "sha1", label: "SHA-1" },
      { id: "sha256", label: "SHA-256" },
      { id: "sha512", label: "SHA-512" },
    ],
  },
  {
    label: "HMAC 签名",
    items: [
      { id: "hmac_md5", label: "HMAC-MD5" },
      { id: "hmac_sha1", label: "HMAC-SHA1" },
      { id: "hmac_sha256", label: "HMAC-SHA256" },
      { id: "hmac_sha512", label: "HMAC-SHA512" },
    ],
  },
  {
    label: "编码转换",
    items: [
      { id: "url_encode", label: "URL 编码" },
      { id: "url_decode", label: "URL 解码" },
      { id: "base64_encode", label: "Base64 编码" },
      { id: "base64_decode", label: "Base64 解码" },
      { id: "hex_encode", label: "Hex 编码" },
      { id: "hex_decode", label: "Hex 解码" },
    ],
  },
];

const ALL_ALGOS: AlgoItem[] = GROUPS.flatMap((g) => g.items);
const NEEDS_KEY = (a: string) => a.startsWith("hmac_");
const HEX_CASE = (a: string) =>
  ["md5", "sha1", "sha256", "sha512", "hmac_md5", "hmac_sha1", "hmac_sha256", "hmac_sha512", "hex_encode"].includes(a);
const REVERSE: Record<string, string> = {
  url_encode: "url_decode",
  url_decode: "url_encode",
  base64_encode: "base64_decode",
  base64_decode: "base64_encode",
  hex_encode: "hex_decode",
  hex_decode: "hex_encode",
};
// 实例演示样例（体现编码类算法效果的中英文混合串）
const SAMPLE_INPUT = "你好 world 123";
// HMAC 演示密钥
const SAMPLE_KEY = "secret";

function App() {
  const [algorithm, setAlgorithm] = useState("md5");
  const [input, setInput] = useState("");
  const [key, setKey] = useState("");
  const [uppercase, setUppercase] = useState(false);
  const [output, setOutput] = useState("");
  const [error, setError] = useState("");
  const timer = useRef<ReturnType<typeof setTimeout>>();

  // 统一计算入口
  const doCompute = async () => {
    if (!input) {
      setOutput("");
      setError("");
      return;
    }
    try {
      const params: Record<string, unknown> = { algorithm, input };
      if (NEEDS_KEY(algorithm)) params.key = key;
      if (HEX_CASE(algorithm)) params.uppercase = uppercase;
      const r = await window.pluginAPI.call("crypto-tools", "compute", params);
      setOutput(String(r?.output ?? ""));
      setError("");
    } catch (e) {
      setOutput("");
      setError(
        String(e)
          .replace(/^Error:\s*/, "")
          .replace(/^插件方法调用失败:\s*/, "")
      );
    }
  };

  // 实时计算：输入/算法/密钥/大小写任一变化后 200ms 防抖触发
  useEffect(() => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(doCompute, 200);
    return () => {
      if (timer.current) clearTimeout(timer.current);
    };
  }, [input, algorithm, key, uppercase]);

  const copyOutput = async () => {
    if (!output) return;
    try {
      await navigator.clipboard.writeText(output);
      window.WorkTools.toast.success("已复制到剪贴板");
    } catch {
      window.WorkTools.toast.error("复制失败");
    }
  };

  // 结果作为输入：把输出填回输入；可逆算法同时切到逆向算法（编码↔解码一步到位）
  const resultToInput = () => {
    if (!output) return;
    const rev = REVERSE[algorithm];
    setInput(output);
    if (rev) setAlgorithm(rev);
  };

  const clearAll = () => {
    setInput("");
    setOutput("");
    setError("");
  };

  const loadSample = () => {
    setInput(SAMPLE_INPUT);
    if (NEEDS_KEY(algorithm) && !key) setKey(SAMPLE_KEY);
  };

  const currentLabel = ALL_ALGOS.find((i) => i.id === algorithm)?.label ?? algorithm;

  return (
    <div className="crypto-tools">
      {/* 页头：标题 + 算法下拉切换（参考 jyshare 展示方式） */}
      <div className="page-header">
        <h1>🔐 {currentLabel}工具</h1>
        <select
          className="algo-select"
          value={algorithm}
          onChange={(e) => setAlgorithm(e.target.value)}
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
          placeholder="输入需要处理的文本..."
          spellCheck={false}
        />

        {/* 密码 / 密钥（常驻，HMAC 算法使用） */}
        <div className="key-field">
          <label htmlFor="hmac-key">密码 / 密钥</label>
          <input
            id="hmac-key"
            type="text"
            value={key}
            onInput={(e) => setKey((e.target as HTMLInputElement).value)}
            placeholder={NEEDS_KEY(algorithm) ? "输入密码或 HMAC 密钥" : "仅 HMAC 算法使用"}
            spellCheck={false}
          />
        </div>

        {/* 操作按钮行 */}
        <div className="action-row">
          <button className="wt-btn wt-btn--primary action-btn" onClick={doCompute} disabled={!input}>
            计算
          </button>
          <button className="wt-btn wt-btn--secondary action-btn" onClick={loadSample}>
            实例演示
          </button>
          <button className="wt-btn wt-btn--secondary action-btn" onClick={clearAll} disabled={!input && !output}>
            清空
          </button>
        </div>

        {/* 处理结果 */}
        <div className="io-label-row output-row">
          <span className="io-label">处理结果</span>
          <div className="output-actions">
            {HEX_CASE(algorithm) && (
              <label className="hex-case">
                <input
                  type="checkbox"
                  checked={uppercase}
                  onChange={(e) => setUppercase(e.target.checked)}
                />
                Hex 大写
              </label>
            )}
            <button className="wt-btn wt-btn--secondary action-btn" onClick={resultToInput} disabled={!output} title="把输出填回输入（可逆算法自动切换到逆向算法）">
              结果作为输入
            </button>
            <button className="wt-btn wt-btn--primary action-btn" onClick={copyOutput} disabled={!output}>
              复制
            </button>
          </div>
        </div>
        <textarea className="io-output" value={output} readOnly placeholder="处理结果..." spellCheck={false} />
        {error && <div className="io-error">! {error}</div>}
      </div>
    </div>
  );
}

export default App;
