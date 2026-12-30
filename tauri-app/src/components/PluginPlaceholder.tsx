import { useEffect, useMemo, useRef, useState, type RefObject } from "react";
import { invoke } from "@tauri-apps/api/core";
import bootstrapJs from "../styles/bootstrap.js?raw";
import hostPluginCss from "../styles/plugin-ui.css?raw";
import tokensCss from "../styles/tokens.css?raw";

/**
 * macOS 走 srcDoc 回退：WKWebView 对「自定义协议 + sandbox iframe」的外部
 * 脚本子资源按跨源/不安全请求拦截（版本相关，Intel Mac 实测白屏零日志，
 * 见 wry#1778 / tauri#12767 / tauri#3543）。srcDoc 全内联后没有子资源请求，
 * 彻底绕开该类拦截；Windows/Linux 保持协议伺服不变。
 */
const IS_MAC = /Macintosh/i.test(navigator.userAgent);

interface PluginPlaceholderProps {
  pluginId: string;
  setSelectedPlugin: (pluginId: string | null) => void;
  theme: "light" | "dark";
}

/**
 * 插件资产基础 URL：
 * - Windows/Android: http://wtplugin.localhost（Tauri 自定义协议的 http 形态）
 * - macOS/Linux: wtplugin://localhost
 * 宿主文档协议形态与之一致，直接据此推导。
 */
function pluginBaseUrl(): string {
  return window.location.protocol === "http:"
    ? "http://wtplugin.localhost"
    : "wtplugin://localhost";
}

/**
 * 宿主侧请求桥：插件 iframe 在 sandbox（无 same-origin）内无法访问宿主与
 * Tauri IPC，通过 postMessage（wt-plugin → 宿主 invoke → wt-host 回包，
 * reqId 匹配）完成全部宿主调用。这是插件唯一的宿主通道。
 */
function usePluginApiBridge(frameRef: RefObject<HTMLIFrameElement | null>) {
  useEffect(() => {
    const handler = async (event: MessageEvent) => {
      const d = event.data as {
        source?: string;
        reqId?: number;
        action?: string;
        args?: Record<string, unknown>;
      } | null;
      if (!d || d.source !== "wt-plugin" || typeof d.reqId !== "number" || !d.action) return;

      // 只服务本 pane 的 iframe。宿主为每个缓存的插件 pane 各挂一个全局
      // message 监听，若不校验来源，一条请求会被所有 pane 的桥重复执行
      // （表现为导出时叠出 N 层目录选择框、文件被重复写 N 次）。
      if (event.source !== frameRef.current?.contentWindow) return;

      const reply = (ok: boolean, data?: unknown, error?: string) =>
        (event.source as Window | null)?.postMessage(
          { source: "wt-host", reqId: d.reqId, ok, data, error },
          "*",
        );

      try {
        const args = d.args ?? {};
        let data: unknown;
        switch (d.action) {
          case "call":
            data = await invoke("call_plugin_method", {
              pluginId: args.pluginId,
              method: args.method,
              params: args.params ?? {},
            });
            break;
          case "get_plugin_config":
            data = await invoke("get_plugin_config", { pluginId: args.pluginId });
            break;
          case "set_plugin_config":
            data = await invoke("set_plugin_config", { pluginId: args.pluginId, config: args.config ?? {} });
            break;
          case "open_url":
            data = await invoke("open_url", { url: args.url });
            break;
          case "open_folder_dialog":
            data = await invoke("open_folder_dialog", { title: args.title });
            break;
          case "open_file_dialog":
            data = await invoke("open_file_dialog", { title: args.title, filters: args.filters });
            break;
          case "write_file":
            data = await invoke("write_file", { path: args.path, content: args.content });
            break;
          default:
            reply(false, undefined, `未知操作: ${d.action}`);
            return;
        }
        reply(true, data);
      } catch (e) {
        reply(false, undefined, e instanceof Error ? e.message : String(e));
      }
    };

    window.addEventListener("message", handler);
    return () => window.removeEventListener("message", handler);
  }, []);
}

export default function PluginPlaceholder({
  pluginId,
  setSelectedPlugin,
  theme,
}: PluginPlaceholderProps) {
  const [error, setError] = useState("");
  const [ready, setReady] = useState(false); // 探测通过，允许加载 iframe
  const [frameLoaded, setFrameLoaded] = useState(false); // iframe onLoad 完成
  const [srcDoc, setSrcDoc] = useState(""); // macOS 回退：内联装配的插件文档
  const frameRef = useRef<HTMLIFrameElement>(null);
  usePluginApiBridge(frameRef);

  // 初始主题通过 URL 参数进入插件文档（协议伺服，无内联脚本）；
  // 运行时切换走宿主 postMessage 广播（引导脚本已监听）。
  // theme 绝不能进 src 的依赖 —— 否则切主题会重载 iframe、丢失插件状态。
  const themeRef = useRef(theme);
  themeRef.current = theme;

  useEffect(() => {
    let cancelled = false;
    setReady(false);
    setFrameLoaded(false);
    setError("");
    setSrcDoc("");

    (async () => {
      try {
        const exists = await invoke<boolean>("plugin_asset_exists", {
          pluginId,
          assetPath: "assets/index.html",
        });
        if (cancelled) return;
        if (!exists) {
          setError(
            `插件 "${pluginId}" 未安装或资源不完整\n\n请先通过插件商店安装插件包。`,
          );
          return;
        }

        if (IS_MAC) {
          // srcDoc 内联装配：read_plugin_asset 相对 assets 根；main.js/styles.css
          // 可缺失（纯静态插件如 hrms-kit），index.html 由 exists 探测保证
          const read = async (p: string) =>
            await invoke<string>("read_plugin_asset", {
              pluginId,
              assetPath: p,
            }).catch(() => "");
          const [html, mainJs, stylesCss] = await Promise.all([
            read("index.html"),
            read("main.js"),
            read("styles.css"),
          ]);
          if (cancelled) return;
          if (!html) {
            setError(
              `插件 "${pluginId}" 未安装或资源不完整\n\n请先通过插件商店安装插件包。`,
            );
            return;
          }
          // vite 产物形态：外链 module 脚本与样式表各一处，全部内联。
          // main.js 里若出现 </script> 会截断文档，转义（字符串字面量中语义等价）
          const escapeClose = (s: string) => s.split("</script>").join("<\\/script>");
          const strippedHtml = html
            .split('<script type="module" crossorigin src="./main.js"></script>')
            .join("")
            .replace(/<link rel="stylesheet"[^>]*styles\.css[^>]*>/g, "");
          const assembled =
            strippedHtml +
            `<style>${hostPluginCss}\n${tokensCss}\n${stylesCss}</style>` +
            `<script>document.documentElement.dataset.theme="${themeRef.current}";</script>` +
            `<script>${escapeClose(bootstrapJs)}</script>` +
            (mainJs ? `<script type="module">${escapeClose(mainJs)}</script>` : "");
          setSrcDoc(assembled);
          setReady(true);
          return;
        }

        setReady(true);
      } catch (err) {
        if (cancelled) return;
        console.error("[PluginPlaceholder] 插件资产探测失败:", err);
        setError(
          `插件 "${pluginId}" 加载失败\n\n错误详情: ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
      }
    })();

    return () => { cancelled = true; };
  }, [pluginId]);

  const src = useMemo(
    () =>
      ready
        ? `${pluginBaseUrl()}/${pluginId}/assets/index.html?theme=${themeRef.current}`
        : undefined,
    [ready, pluginId],
  );

  if (error) {
    return (
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          alignItems: "center",
          justifyContent: "center",
          height: "100%",
          padding: 40,
          maxWidth: 520,
          margin: "0 auto",
          textAlign: "center",
        }}
      >
        <div
          style={{
            width: 56,
            height: 56,
            borderRadius: "50%",
            background: "var(--error-light, #fef2f2)",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            marginBottom: 16,
            fontSize: 24,
          }}
        >
          !
        </div>
        <h2 style={{ margin: "0 0 8px", fontSize: 17, fontWeight: 600 }}>
          插件加载失败
        </h2>
        <pre
          style={{
            textAlign: "left",
            background: "var(--bg-secondary, #f8f9fa)",
            padding: 16,
            borderRadius: "var(--radius-md, 8px)",
            fontSize: 13,
            color: "var(--text-secondary, #6b7280)",
            whiteSpace: "pre-wrap",
            width: "100%",
            margin: "12px 0",
            fontFamily: "inherit",
          }}
        >
          {error}
        </pre>
        <button
          onClick={() => setSelectedPlugin(null)}
          style={{
            padding: "8px 20px",
            background: "var(--accent, #0066ff)",
            color: "white",
            border: "none",
            borderRadius: "var(--radius-md, 8px)",
            cursor: "pointer",
            fontSize: 14,
            fontWeight: 500,
            fontFamily: "inherit",
          }}
        >
          返回
        </button>
      </div>
    );
  }

  return (
    <div style={{ position: "relative", width: "100%", height: "100%" }}>
      {ready && (
        <iframe
          key={`plugin-iframe-${pluginId}`}
          ref={frameRef}
          src={IS_MAC ? undefined : src}
          srcDoc={IS_MAC ? srcDoc : undefined}
          // sandbox：允许脚本（插件本体），不给 allow-same-origin ——
          // 插件文档为不透明源，无法触及宿主 DOM/localStorage/Tauri IPC
          sandbox="allow-scripts"
          // 委托剪贴板写权限（密码管理器等插件的复制功能）
          allow="clipboard-write"
          title={`Plugin: ${pluginId}`}
          onLoad={() => setFrameLoaded(true)}
          style={{
            width: "100%",
            height: "100%",
            border: "none",
            display: "block",
            background: "var(--bg-primary, #fff)",
          }}
        />
      )}
      {!frameLoaded && (
        <div
          style={{
            position: "absolute",
            inset: 0,
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            justifyContent: "center",
            gap: 16,
            color: "var(--text-tertiary, #9ca3af)",
            background: "var(--bg-primary, #fff)",
          }}
        >
          <div className="plugin-spinner" />
          <span style={{ fontSize: 14 }}>正在加载插件...</span>
        </div>
      )}
    </div>
  );
}
