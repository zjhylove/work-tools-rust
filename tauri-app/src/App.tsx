import { useState, useEffect, useCallback, useMemo, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { pinyin } from "pinyin-pro";
import PluginStore from "./components/PluginStore";
import PluginPlaceholder from "./components/PluginPlaceholder";
import ErrorBoundary from "./components/ErrorBoundary";
import LogViewer from "./components/LogViewer";
import McpGuide from "./components/McpGuide";
import { devError, devLog } from "./utils/logger";
import { isTauri } from "./utils/env";
import "./components/host-toast.css";
import {
  IconTerminal,
  IconPackage,
  IconX,
  IconCode,
  IconSearch,
  IconSun,
  IconMoon,
  IconSparkles,
} from "./components/icons";
import type { PluginInfo } from "./types/plugin";

// 侧边栏分类固定展示顺序（与插件 manifest.json 的 category 取值对应）
const CATEGORY_ORDER = ["通用工具", "数据库", "网络运维", "安全"];
// manifest 未标注 category 时的兜底分组名
const UNCATEGORIZED_LABEL = "其他";
// 中文拼音序比较器（排序与分组共用一个实例）
const ZH_COLLATOR = new Intl.Collator("zh-Hans-CN");

// 生成拼音检索串：全拼（缺省）/ 首字母（pattern="first"），无声调；
// 混合文本中非中文按原样保留，仅保留字母数字
function pinyinKeys(text: string, pattern?: "first"): string {
  const arr = pinyin(text, {
    pattern,
    toneType: "none",
    type: "array",
    nonZh: "consecutive",
  });
  return arr.join("").toLowerCase().replace(/[^a-z0-9]/g, "");
}

// Must match const EVENT_PLUGINS_READY in lib.rs
const EVENT_PLUGINS_READY = "plugins-ready";

const safeInvoke = async <T,>(
  command: string,
  args?: Record<string, unknown>,
): Promise<T> => {
  try {
    return await invoke<T>(command, args);
  } catch (error) {
    devError("Invoke error:", error);
    throw error;
  }
};

export default function App() {
  const [plugins, setPlugins] = useState<PluginInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [selectedPlugin, setSelectedPlugin] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const searchRef = useRef<HTMLInputElement>(null);
  // 聚焦并全选插件搜索框（Ctrl+K / iframe 中继 / 清空按钮共用）
  const focusSearch = useCallback(() => {
    searchRef.current?.focus();
    searchRef.current?.select();
  }, []);
  const [visitedPlugins, setVisitedPlugins] = useState<string[]>([]);
  const [showLogs, setShowLogs] = useState(false);
  const [showPluginMarket, setShowPluginMarket] = useState(false);
  const [showMcpGuide, setShowMcpGuide] = useState(false);
  const [theme, setTheme] = useState<"light" | "dark">(() => {
    const stored = localStorage.getItem("theme");
    return stored === "dark" ? "dark" : "light";
  });

  const loadPlugins = useCallback(async () => {
    try {
      if (!isTauri()) {
        const mockPlugins: PluginInfo[] = [
          {
            id: "password-manager",
            name: "密码管理器",
            description: "本地安全存储和管理密码",
            version: "1.0.0",
            icon: "🔐",
            category: "安全",
          },
          {
            id: "auth",
            name: "双因素验证",
            description: "TOTP 双因素认证",
            version: "1.0.0",
            icon: "🔢",
            category: "安全",
          },
        ];
        setPlugins(mockPlugins);
        setSelectedPlugin((prev) => prev ?? mockPlugins[0].id);
        setVisitedPlugins((prev) => (prev.length === 0 ? [mockPlugins[0].id] : prev));
        return;
      }

      const installedPlugins = await safeInvoke<PluginInfo[]>(
        "get_installed_plugins",
      );

      if (!Array.isArray(installedPlugins)) {
        devError("get_installed_plugins 返回了非预期类型:", typeof installedPlugins);
        return;
      }

      devLog(`加载了 ${installedPlugins.length} 个插件`);
      setPlugins(installedPlugins);

      if (installedPlugins.length === 0) {
        setSelectedPlugin(null);
        setVisitedPlugins([]);
      } else {
        const ids = installedPlugins.map((p) => p.id);
        setSelectedPlugin((prev) =>
          prev && ids.includes(prev) ? prev : ids[0],
        );
        setVisitedPlugins((prev) => {
          const valid = prev.filter((id) => ids.includes(id));
          return valid.length > 0 ? valid : [ids[0]];
        });
      }
    } catch (error) {
      devError("加载插件失败:", error);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadPlugins();
    if (!isTauri()) return;

    const p = listen(EVENT_PLUGINS_READY, () => {
      devLog("收到 plugins-ready 事件");
      loadPlugins();
    });

    return () => { p.then((fn) => fn()); };
  }, [loadPlugins]);

  // OS 拖放文件 → 转发真实路径给当前可见的插件 iframe。
  // Tauri 拖放事件携带绝对路径（浏览器 drop 事件拿不到），宿主是唯一中转。
  useEffect(() => {
    if (!isTauri()) return;

    const p = listen<string[]>("wt-file-drop", (e) => {
      const paths = e.payload;
      document.querySelectorAll("iframe").forEach((fr) => {
        // 只转发给可见 pane（隐藏的插件不响应拖放）
        if (!fr.offsetParent) return;
        fr.contentWindow?.postMessage(
          { source: "wt-host", type: "file-drop", paths },
          "*"
        );
      });
    });

    return () => { p.then((fn) => fn()); };
  }, []);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    document.querySelectorAll("iframe").forEach((iframe) => {
      iframe.contentWindow?.postMessage({ type: "theme", theme }, "*");
    });
    if (isTauri()) {
      invoke("set_window_theme", { theme }).catch((e) =>
        devError("set_window_theme failed:", e),
      );
    }
  }, [theme]);

  // Ctrl/Cmd+K 聚焦插件搜索；Esc 清空搜索或失焦
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        focusSearch();
      } else if (
        e.key === "Escape" &&
        document.activeElement === searchRef.current
      ) {
        if (search) {
          setSearch("");
        } else {
          searchRef.current?.blur();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [search, focusSearch]);

  // 插件 iframe 内的 Ctrl/Cmd+K 中继（plugin_assets.rs 引导脚本转发）：
  // 焦点在 iframe 内时 keydown 不冒泡到宿主窗口，只能经 postMessage 送回
  useEffect(() => {
    const onMsg = (e: MessageEvent) => {
      const d = e.data as
        | { source?: string; type?: string; key?: string }
        | null
        | undefined;
      if (
        d &&
        d.source === "wt-plugin" &&
        d.type === "wt-shortcut" &&
        d.key === "k"
      ) {
        focusSearch();
      }
    };
    window.addEventListener("message", onMsg);
    return () => window.removeEventListener("message", onMsg);
  }, [focusSearch]);

  const MAX_CACHED = 5;

  // 显示顺序固定：按显示名拼音排序（zh locale = 拼音序），与后端加载/哈希顺序无关
  const sortedPlugins = useMemo(
    () =>
      [...plugins].sort(
        (a, b) =>
          ZH_COLLATOR.compare(a.name, b.name) || a.id.localeCompare(b.id),
      ),
    [plugins],
  );

  // 拼音检索索引：名称/描述各生成全拼 + 首字母串（无声调，仅字母数字）
  const pinyinIndex = useMemo(
    () =>
      new Map(
        plugins.map((p) => [
          p.id,
          {
            nameFull: pinyinKeys(p.name),
            nameInitials: pinyinKeys(p.name, "first"),
            descFull: pinyinKeys(p.description),
            descInitials: pinyinKeys(p.description, "first"),
          },
        ]),
      ),
    [plugins],
  );

  // 侧边栏搜索：名称/描述/ID + 全拼 + 首字母，不区分大小写
  const filteredPlugins = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return sortedPlugins;
    return sortedPlugins.filter((p) => {
      const py = pinyinIndex.get(p.id);
      return (
        p.name.toLowerCase().includes(q) ||
        p.description.toLowerCase().includes(q) ||
        p.id.toLowerCase().includes(q) ||
        (!!py &&
          (py.nameFull.includes(q) ||
            py.nameInitials.includes(q) ||
            py.descFull.includes(q) ||
            py.descInitials.includes(q)))
      );
    });
  }, [sortedPlugins, pinyinIndex, search]);

  // 分类分组：已知分类按固定顺序，未知/未标注分类按组名拼音序排最后
  const groupedPlugins = useMemo(() => {
    const groups = new Map<string, PluginInfo[]>();
    for (const p of filteredPlugins) {
      const cat = p.category?.trim() || UNCATEGORIZED_LABEL;
      const arr = groups.get(cat);
      if (arr) arr.push(p);
      else groups.set(cat, [p]);
    }
    const ordered = [...groups.entries()].sort(([a], [b]) => {
      const ia = CATEGORY_ORDER.indexOf(a);
      const ib = CATEGORY_ORDER.indexOf(b);
      if (ia !== -1 && ib !== -1) return ia - ib;
      if (ia !== -1) return -1;
      if (ib !== -1) return 1;
      return ZH_COLLATOR.compare(a, b);
    });
    const flatIndex = new Map<string, number>();
    let i = 0;
    for (const [, items] of ordered) {
      for (const p of items) flatIndex.set(p.id, i++);
    }
    return { ordered, flatIndex };
  }, [filteredPlugins]);

  const openPlugin = (pluginId: string) => {
    devLog("打开插件:", pluginId);
    setSelectedPlugin(pluginId);
    setVisitedPlugins((prev) => {
      const idx = prev.indexOf(pluginId);
      if (idx !== -1) {
        return [...prev.slice(0, idx), ...prev.slice(idx + 1), pluginId];
      }
      if (prev.length >= MAX_CACHED) {
        return [...prev.slice(1), pluginId];
      }
      return [...prev, pluginId];
    });
  };

  const toggleTheme = () => {
    setTheme((prev) => {
      const next = prev === "light" ? "dark" : "light";
      localStorage.setItem("theme", next);
      return next;
    });
  };

  return (
    <div className="app-container">
      <aside className="sidebar">
        <div className="sidebar-search">
          <IconSearch size={15} />
          <input
            ref={searchRef}
            type="text"
            className="sidebar-search-input"
            placeholder="搜索插件… Ctrl+K"
            title="支持名称/描述/ID/全拼/首字母，如 mmglq"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            spellCheck={false}
          />
          {search && (
            <button
              className="sidebar-search-clear"
              title="清空搜索"
              onClick={() => {
                setSearch("");
                focusSearch();
              }}
            >
              <IconX size={13} />
            </button>
          )}
        </div>
        <nav className="sidebar-list">
          {loading
            ? Array.from({ length: 6 }).map((_, i) => (
                <div key={`skel-${i}`} className="sidebar-item sidebar-skeleton">
                  <div className="sidebar-item-icon skeleton-shimmer" />
                  <div className="sidebar-item-body">
                    <span className="skeleton-line skeleton-line--name skeleton-shimmer" />
                    <span className="skeleton-line skeleton-line--desc skeleton-shimmer" />
                  </div>
                </div>
              ))
            : groupedPlugins.ordered.length === 0
              ? <div className="sidebar-empty">未找到匹配的插件</div>
              : groupedPlugins.ordered.map(([cat, items]) => (
                <div key={cat} className="sidebar-group">
                  <div className="sidebar-group-title">{cat}</div>
                  {items.map((plugin) => (
                    <div
                      key={plugin.id}
                      className={`sidebar-item sidebar-item--reveal${selectedPlugin === plugin.id ? " active" : ""}`}
                      title={plugin.description}
                      role="button"
                      tabIndex={0}
                      onClick={() => openPlugin(plugin.id)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          openPlugin(plugin.id);
                        }
                      }}
                      style={{
                        animationDelay: `${(groupedPlugins.flatIndex.get(plugin.id) ?? 0) * 40}ms`,
                      }}
                    >
                      <div className="sidebar-item-icon">
                        <span className="emoji">{plugin.icon}</span>
                      </div>
                      <div className="sidebar-item-body">
                        <span className="sidebar-item-name">{plugin.name}</span>
                        <span className="sidebar-item-desc">{plugin.description}</span>
                      </div>
                    </div>
                  ))}
                </div>
              ))}
        </nav>

        <div className="sidebar-footer">
          <button
            className="sidebar-footer-btn sidebar-footer-btn--accent"
            title="AI 接入（MCP）使用指南"
            onClick={() => setShowMcpGuide(true)}
          >
            <IconSparkles size={20} />
          </button>
          <button
            className="sidebar-footer-btn"
            title="系统日志"
            onClick={() => setShowLogs(true)}
          >
            <IconTerminal size={20} />
          </button>
          <button
            className="sidebar-footer-btn"
            title={theme === "light" ? "切换暗色主题" : "切换亮色主题"}
            onClick={toggleTheme}
          >
            {theme === "light" ? <IconMoon size={20} /> : <IconSun size={20} />}
          </button>
          <button
            className="sidebar-footer-btn"
            title="插件市场"
            onClick={() => setShowPluginMarket(true)}
          >
            <IconPackage size={20} />
          </button>
        </div>
      </aside>

      <main className="content-area">
        {loading ? (
          <div className="app-loading">
            <div className="app-loading-logo">
              <IconCode size={36} />
            </div>
            <div className="app-loading-bar-track">
              <div className="app-loading-bar" />
            </div>
          </div>
        ) : (
          <>
            {visitedPlugins.map((pluginId) => (
              <div
                key={pluginId}
                className={`content-pane${pluginId === selectedPlugin ? "" : " content-pane--hidden"}`}
              >
                <ErrorBoundary>
                  <PluginPlaceholder
                    pluginId={pluginId}
                    setSelectedPlugin={setSelectedPlugin}
                    theme={theme}
                  />
                </ErrorBoundary>
              </div>
            ))}

            {!selectedPlugin && (
              <div className="welcome-screen">
                <div className="welcome-icon">
                  <IconCode size={36} />
                </div>
                <h2 className="welcome-title">欢迎使用 Work Tools</h2>
                <p className="welcome-subtitle">
                  请从左侧选择一个插件开始使用
                </p>
              </div>
            )}
          </>
        )}
      </main>

      {showLogs && <LogViewer onClose={() => setShowLogs(false)} />}

      {showMcpGuide && <McpGuide onClose={() => setShowMcpGuide(false)} />}

      {showPluginMarket && (
        <div className="market-overlay" onClick={() => setShowPluginMarket(false)}>
          <div className="market-modal" onClick={(e) => e.stopPropagation()}>
            <div className="market-header">
              <h3>插件市场</h3>
              <button
                className="market-close"
                onClick={() => setShowPluginMarket(false)}
              >
                <IconX size={18} />
              </button>
            </div>
            <div className="market-body">
              <PluginStore onPluginsChange={loadPlugins} />
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
