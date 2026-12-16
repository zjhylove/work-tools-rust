import { useState, useEffect, useMemo } from "react";
import "./App.css";

declare global {
  interface Window {
    WorkTools: {
      toast: {
        success: (message: string) => void;
        error: (message: string) => void;
        info: (message: string) => void;
        warning: (message: string) => void;
      };
      FieldError: {
        show: (inputEl: HTMLElement, message: string) => void;
        clear: (inputEl: HTMLElement) => void;
        clearAll: (formEl: HTMLElement) => void;
      };
    };
  }
}
const WorkTools = window.WorkTools;

interface PasswordEntry {
  id: string;
  url: string | null;
  service: string;
  username: string;
  /** 解密失败时为 null（配合 decrypt_failed 标记），绝不回退为密文 */
  password: string | null;
  decrypt_failed?: boolean;
  created_at: string;
  updated_at: string;
}

interface UiField {
  type: string;
  label: string;
  key: string;
  placeholder?: string;
  inputType?: string;
  required?: boolean;
  minLength?: number;
  pattern?: string;
}

// 列表密度（舒适/紧凑，持久化到 localStorage）
type Density = "comfortable" | "compact";
const DENSITY_STORAGE_KEY = "password-manager.density";

const readStoredDensity = (): Density => {
  try {
    return localStorage.getItem(DENSITY_STORAGE_KEY) === "compact"
      ? "compact"
      : "comfortable";
  } catch {
    return "comfortable";
  }
};

// 开发环境日志工具
const devLog = (...args: unknown[]) => {
  if (import.meta.env.DEV) {
    // eslint-disable-next-line no-console
    console.log(...args);
  }
};

const devError = (...args: unknown[]) => {
  if (import.meta.env.DEV) {
    // eslint-disable-next-line no-console
    console.error(...args);
  }
};

function App() {
  const [entries, setEntries] = useState<PasswordEntry[]>([]);
  const [viewMode, setViewMode] = useState<"list" | "form">("list");
  const [selectedEntry, setSelectedEntry] = useState<PasswordEntry | null>(
    null,
  );
  const [visiblePasswords, setVisiblePasswords] = useState<
    Record<string, boolean>
  >({});
  const [searchQuery, setSearchQuery] = useState("");
  const [isEditMode, setIsEditMode] = useState(false);
  const [isLoading, setIsLoading] = useState(false);
  const [formData, setFormData] = useState<Record<string, string>>({});
  const [formErrors, setFormErrors] = useState<Record<string, string>>({});
  const [showDeleteConfirm, setShowDeleteConfirm] = useState(false);
  const [density, setDensity] = useState<Density>(readStoredDensity);

  // 切换列表密度并持久化
  const changeDensity = (next: Density) => {
    setDensity(next);
    try {
      localStorage.setItem(DENSITY_STORAGE_KEY, next);
    } catch {
      // localStorage 不可用时仅本次会话生效
    }
  };

  // Escape 关闭确认弹窗
  useEffect(() => {
    if (!showDeleteConfirm) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setShowDeleteConfirm(false); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [showDeleteConfirm]);

  // 定义密码管理器的表单字段
  const passwordFormFields: UiField[] = [
    {
      type: "input",
      label: "服务名称",
      key: "service",
      placeholder: "例如: Google, GitHub",
      required: true,
      minLength: 1,
    },
    {
      type: "input",
      label: "用户名",
      key: "username",
      placeholder: "用户名或邮箱",
      required: true,
      minLength: 1,
    },
    {
      type: "input",
      label: "密码",
      key: "password",
      placeholder: "输入密码",
      required: true,
      minLength: 1,
      inputType: "password",
    },
    {
      type: "input",
      label: "网站链接",
      key: "url",
      placeholder: "https://example.com (可选)",
      required: false,
    },
    {
      type: "button",
      label: "保存",
      key: "submit",
    },
  ];

  // 加载密码列表
  const loadPasswords = async () => {
    setIsLoading(true);
    try {
      devLog("开始加载密码列表...");
      const result = (await window.pluginAPI?.call(
        "password-manager",
        "list_passwords",
        {},
      )) as PasswordEntry[];
      devLog("密码列表加载成功,条目数:", result.length);
      setEntries(result || []);
      return true;
    } catch (err) {
      devError("加载密码失败:", err);
      WorkTools.toast.error("加载密码列表失败");
      return false;
    } finally {
      setIsLoading(false);
    }
  };

  // 初始化
  useEffect(() => {
    const init = async () => {
      devLog("PasswordManager 组件挂载,开始初始化...");
      await loadPasswords();
      devLog("PasswordManager 初始化完成");
      devLog("当前条目数:", entries.length);
    };
    init();
  }, []);

  // 使用 useMemo 优化过滤性能
  const filteredEntries = useMemo(() => {
    const query = searchQuery.toLowerCase().trim();
    if (!query) return entries;

    return entries.filter(
      (entry) =>
        entry.service.toLowerCase().includes(query) ||
        entry.username.toLowerCase().includes(query) ||
        (entry.url && entry.url.toLowerCase().includes(query)),
    );
  }, [entries, searchQuery]);

  // 添加新密码
  const handleAddNew = async () => {
    setSelectedEntry(null);
    setIsEditMode(false);
    setFormData({});
    setFormErrors({});
    setViewMode("form");
  };

  // 选择条目编辑
  const handleSelectEntry = async (entry: PasswordEntry) => {
    setSelectedEntry(entry);
    setIsEditMode(true);
    setFormData({
      service: entry.service,
      username: entry.username,
      password: entry.password ?? "",
      url: entry.url || "",
    });
    setFormErrors({});
    setViewMode("form");
  };

  // 删除密码
  const handleDeletePassword = async (id: string) => {
    try {
      await window.pluginAPI?.call("password-manager", "delete_password", {
        id,
      });
      await loadPasswords();
    } catch (err) {
      devError("删除密码失败:", err);
      WorkTools.toast.error("删除密码失败");
    }
  };

  // 切换密码可见性
  const togglePasswordVisibility = (entryId: string) => {
    setVisiblePasswords((prev) => ({
      ...prev,
      [entryId]: !prev[entryId],
    }));
  };

  // 复制密码 (带降级方案)
  const copyPassword = async (password: string) => {
    try {
      // 优先使用现代 Clipboard API
      if (navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(password);
      } else {
        // 降级方案: 使用传统方法
        // eslint-disable-next-line deprecation/deprecation
        const textarea = document.createElement("textarea");
        textarea.value = password;
        textarea.style.position = "fixed";
        textarea.style.opacity = "0";
        document.body.appendChild(textarea);
        textarea.select();

        // eslint-disable-next-line deprecation/deprecation
        const successful = document.execCommand("copy");
        document.body.removeChild(textarea);

        if (!successful) {
          throw new Error("execCommand failed");
        }
      }
      WorkTools.toast.success("密码已复制");
    } catch (err) {
      devError("复制失败:", err);
      WorkTools.toast.error("复制失败,请手动复制");
    }
  };

  // 打开 URL
  const handleOpenUrl = async (url: string) => {
    try {
      // 优先使用 pluginAPI.open_url (通过 Tauri shell 插件)
      if (window.pluginAPI?.open_url) {
        await window.pluginAPI.open_url(url);
      } else {
        // 降级处理:使用 window.open
        window.open(url, "_blank");
      }
    } catch (err) {
      devError("打开链接失败:", err);
      // 最终降级处理
      try {
        window.open(url, "_blank");
      } catch (fallbackErr) {
        devError("降级打开链接也失败:", fallbackErr);
      }
    }
  };

  // 验证单个字段
  const validateField = (field: UiField, value: string): string | null => {
    if (field.required && !value.trim()) {
      return `${field.label}不能为空`;
    }
    if (field.minLength && value.length < field.minLength) {
      return `${field.label}至少需要 ${field.minLength} 个字符`;
    }
    // 使用 URL API 验证 URL
    if (field.key === "url" && value) {
      try {
        new URL(value);
      } catch {
        return "请输入有效的 URL (例如: https://example.com)";
      }
    }
    return null;
  };

  // 表单字段变化
  const handleFieldChange = (key: string, value: string, field: UiField) => {
    setFormData((prev) => ({ ...prev, [key]: value }));

    // 实时验证
    const error = validateField(field, value);
    setFormErrors((prev) => {
      const newErrors = { ...prev };
      if (error) {
        newErrors[key] = error;
      } else {
        delete newErrors[key];
      }
      return newErrors;
    });
  };

  // 表单是否有效
  const isFormValid = () => {
    // 检查所有字段
    for (const field of passwordFormFields) {
      if (field.type === "input") {
        const value = formData[field.key] || "";
        const error = validateField(field, value);
        if (error) {
          return false;
        }
      }
    }

    return true;
  };

  // 处理表单提交
  const handleAction = async (actionKey: string) => {
    if (actionKey === "submit") {
      try {
        const data = formData;
        const isEdit = isEditMode;

        // 安全检查:确保必要的字段存在
        if (!data.service || !data.username || !data.password) {
          WorkTools.toast.warning("请填写所有必填字段");
          return;
        }

        const entry: PasswordEntry = {
          id: isEdit && selectedEntry ? selectedEntry.id : crypto.randomUUID(),
          url: data.url || null,
          service: data.service,
          username: data.username,
          password: data.password,
          created_at:
            isEdit && selectedEntry
              ? selectedEntry.created_at
              : new Date().toISOString(),
          updated_at: new Date().toISOString(),
        };

        // 根据是否是编辑模式调用不同的方法
        if (isEdit && selectedEntry) {
          // 更新现有密码
          await window.pluginAPI?.call("password-manager", "update_password", {
            id: entry.id,
            service: entry.service,
            username: entry.username,
            password: entry.password,
            url: entry.url,
          });
        } else {
          // 添加新密码
          await window.pluginAPI?.call("password-manager", "add_password", {
            service: entry.service,
            username: entry.username,
            password: entry.password,
            url: entry.url,
          });
        }
        await loadPasswords();
        setViewMode("list");
        setSelectedEntry(null);
        setIsEditMode(false);
        setFormData({});
        setFormErrors({});
      } catch (err) {
        devError("保存密码失败:", err);
        WorkTools.toast.error("保存密码失败");
      }
    }
  };

  const handleExportPasswords = async () => {
    try {
      if (!window.pluginAPI) {
        throw new Error("pluginAPI 未初始化");
      }

      const dir = await window.pluginAPI.open_folder_dialog("选择导出目录");
      if (!dir) return;

      const result = (await window.pluginAPI.call(
        "password-manager",
        "export_passwords",
        {},
      )) as { data: string };

      if (!result || !result.data) {
        throw new Error("插件返回数据格式错误: " + JSON.stringify(result));
      }

      const filename = `passwords-backup-${new Date().toISOString().split("T")[0]}.json`;
      const filePath = `${dir.replace(/\\/g, "/")}/${filename}`;
      await window.pluginAPI.write_file(filePath, result.data);

      WorkTools.toast.success(`密码已导出到 ${filePath}`);
    } catch (err) {
      WorkTools.toast.error("导出失败: " + (err as Error).message);
    }
  };

  // 安全移除 DOM 元素的辅助函数
  const safeRemoveChild = (element: HTMLElement) => {
    try {
      if (element && element.parentNode) {
        element.parentNode.removeChild(element);
      }
    } catch (err) {
      // 忽略移除错误，元素可能已经被移除
      devError("移除元素失败:", err);
    }
  };

  // 导入密码 (带确认和预览)
  const handleImportPasswords = async () => {
    try {
      const input = document.createElement("input");
      input.type = "file";
      input.accept = "application/json";
      input.style.position = "absolute";
      input.style.left = "-9999px";
      input.style.visibility = "hidden";

      input.onchange = async (e) => {
        const file = (e.target as HTMLInputElement).files?.[0];
        if (!file) {
          safeRemoveChild(input);
          return;
        }

        try {
          WorkTools.toast.info("正在读取文件...");
          const text = await file.text();

          // 预览导入内容
          let preview;
          try {
            WorkTools.toast.info("正在解析文件格式...");
            const parsed = JSON.parse(text);

            // 支持两种格式：
            // 1. 旧格式：直接是数组 [{"id": "...", "service": "...", ...}]
            // 2. 新格式：{"entries": [{"id": "...", "service": "...", ...}]}
            if (Array.isArray(parsed)) {
              preview = parsed;
            } else if (parsed.entries && Array.isArray(parsed.entries)) {
              preview = parsed.entries;
            } else {
              throw new Error("无效的格式");
            }
          } catch (err) {
            WorkTools.toast.error("导入失败: 文件格式不正确 - " + (err as Error).message);
            safeRemoveChild(input);
            return;
          }

          const count = preview.length;

          if (count === 0) {
            WorkTools.toast.warning("文件中没有密码条目");
            safeRemoveChild(input);
            return;
          }

          WorkTools.toast.info(`找到 ${count} 个密码，正在导入...`);

          // 直接导入，不使用 confirm
          try {
            await window.pluginAPI?.call("password-manager", "import_passwords", {
              data: text,
            });
            await loadPasswords();
            WorkTools.toast.success(`已成功导入 ${count} 个密码`);
          } catch (err) {
            WorkTools.toast.error("导入失败: " + (err as Error).message);
          }
        } finally {
          // 安全清理 DOM 元素
          safeRemoveChild(input);
        }
      };

      document.body.appendChild(input);
      input.click();
    } catch (err) {
      devError("导入失败:", err);
      WorkTools.toast.error("导入失败: " + (err as Error).message);
    }
  };

  return (
    <div className="password-manager">
      {/* 加载状态 */}
      {isLoading && (
        <div className="loading-overlay">
          <div className="loading-spinner">加载中...</div>
        </div>
      )}

      {/* 列表视图 */}
      {viewMode === "list" && (
        <div
          className={`password-list-container${density === "compact" ? " compact" : ""}`}
        >
          {/* 工具栏 */}
          <div className="toolbar">
            <div className="toolbar-actions">
              <button
                className="wt-btn wt-btn--primary"
                onClick={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  handleAddNew();
                }}
              >
                ➕ 新建
              </button>
              <button
                className="wt-btn wt-btn--secondary"
                onClick={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  handleImportPasswords();
                }}
              >
                📥 导入
              </button>
              <button
                className="wt-btn wt-btn--secondary"
                onClick={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  handleExportPasswords();
                }}
              >
                📤 导出
              </button>
            </div>
            <div className="toolbar-search-row">
              <input
                type="text"
                className="search-input"
                placeholder="🔍 搜索密码..."
                value={searchQuery}
                onInput={(e) =>
                  setSearchQuery((e.target as HTMLInputElement).value)
                }
              />
              <button
                className={`wt-btn wt-btn--sm ${density === "comfortable" ? "wt-btn--primary" : "wt-btn--ghost"}`}
                onClick={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  changeDensity("comfortable");
                }}
                title="舒适模式：默认行高"
                aria-pressed={density === "comfortable"}
              >
                舒适
              </button>
              <button
                className={`wt-btn wt-btn--sm ${density === "compact" ? "wt-btn--primary" : "wt-btn--ghost"}`}
                onClick={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  changeDensity("compact");
                }}
                title="紧凑模式：压缩行高，隐藏密码掩码"
                aria-pressed={density === "compact"}
              >
                紧凑
              </button>
            </div>
          </div>

          {/* 密码列表 */}
          <div className="password-list">
            {filteredEntries.length === 0 ? (
              <div className="empty-state">
                <div className="empty-icon">📭</div>
                <div className="empty-text">
                  {searchQuery ? "没有找到匹配的密码" : "还没有保存的密码"}
                </div>
              </div>
            ) : (
              filteredEntries.map((entry) => (
                <div key={entry.id} className="password-item">
                  <div className="password-item-info">
                    <div className="password-item-service">{entry.service}</div>
                    <div className="password-item-username">
                      {entry.username}
                    </div>
                    <div className="password-item-password">
                      {visiblePasswords[entry.id]
                        ? (entry.password ?? "⚠ 解密失败")
                        : "••••••••"}
                    </div>
                  </div>
                  <div className="password-item-actions">
                    <button
                      className="wt-btn wt-btn--ghost wt-btn--sm"
                      onClick={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        togglePasswordVisibility(entry.id);
                      }}
                      title={
                        visiblePasswords[entry.id] ? "隐藏密码" : "显示密码"
                      }
                      aria-label={
                        visiblePasswords[entry.id] ? "隐藏密码" : "显示密码"
                      }
                      role="button"
                    >
                      {visiblePasswords[entry.id] ? "🙈" : "👁️"}
                    </button>
                    <button
                      className="wt-btn wt-btn--ghost wt-btn--sm"
                      onClick={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        if (entry.password == null) {
                          WorkTools.toast.error("该条目解密失败，无法复制");
                          return;
                        }
                        copyPassword(entry.password);
                      }}
                      title="复制密码"
                      aria-label="复制密码"
                      role="button"
                    >
                      📋
                    </button>
                    {entry.url && (
                      <button
                        className="wt-btn wt-btn--ghost wt-btn--sm"
                        onClick={(e) => {
                          e.preventDefault();
                          e.stopPropagation();
                          if (entry.url) {
                            handleOpenUrl(entry.url);
                          }
                        }}
                        title="打开链接"
                        aria-label="打开链接"
                        role="button"
                      >
                        🔗
                      </button>
                    )}
                    <button
                      className="wt-btn wt-btn--ghost wt-btn--sm"
                      onClick={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        handleSelectEntry(entry);
                      }}
                      title="编辑"
                      aria-label="编辑密码"
                      role="button"
                    >
                      ✏️
                    </button>
                    <button
                      className="wt-btn wt-btn--sm danger-outline"
                      onClick={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        setSelectedEntry(entry);
                        setShowDeleteConfirm(true);
                      }}
                      title="删除"
                      aria-label="删除密码"
                      role="button"
                    >
                      🗑️
                    </button>
                  </div>
                </div>
              ))
            )}
          </div>

          {/* 底部统计 */}
          <div className="list-footer">
            共 {entries.length} 个密码
            {searchQuery !== "" && (
              <span> / 显示 {filteredEntries.length} 个结果</span>
            )}
          </div>
        </div>
      )}

      {/* 表单视图 */}
      {viewMode === "form" && (
        <div className="password-form-container">
          <div className="form-header">
            <h2>{isEditMode ? "编辑密码" : "新建密码"}</h2>
            <button
              className="wt-btn wt-btn--secondary"
              onClick={(e) => {
                e.preventDefault();
                e.stopPropagation();
                setViewMode("list");
                setSelectedEntry(null);
                setIsEditMode(false);
                setFormData({});
                setFormErrors({});
              }}
            >
              <span style={{ fontSize: 18, lineHeight: 1 }}>×</span> 返回列表
            </button>
          </div>

          {passwordFormFields.map((field) => (
            <div key={field.key} className="form-field">
              {field.type === "input" && (
                <div>
                  <label className="wt-form-label">{field.label}</label>
                  <input
                    type={field.inputType || "text"}
                    placeholder={field.placeholder}
                    value={formData[field.key] || ""}
                    className={`wt-form-input ${formErrors[field.key] ? "wt-form-input--error" : ""}`}
                    onInput={(e) =>
                      handleFieldChange(
                        field.key,
                        (e.target as HTMLInputElement).value,
                        field,
                      )
                    }
                  />
                  {formErrors[field.key] && (
                    <div className="wt-field-error">{formErrors[field.key]}</div>
                  )}
                </div>
              )}
              {field.type === "button" && (
                <button
                  className="wt-btn wt-btn--primary"
                  disabled={!isFormValid()}
                  onClick={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                    handleAction(field.key);
                  }}
                >
                  {isEditMode ? "💾 更新密码" : field.label}
                </button>
              )}
            </div>
          ))}

          {selectedEntry && (
            <div className="form-meta">
              <div className="meta-label">创建时间</div>
              <div className="meta-value">
                {new Date(selectedEntry.created_at).toLocaleString()}
              </div>
            </div>
          )}
        </div>
      )}

      {/* 删除确认对话框 */}
      {showDeleteConfirm && selectedEntry && (
        <div className="wt-modal-overlay" onClick={() => setShowDeleteConfirm(false)}>
          <div className="wt-modal" onClick={(e) => e.stopPropagation()}>
            <h3>确认删除</h3>
            <p>确定要删除 "{selectedEntry.service}" 的密码吗?</p>
            <div className="wt-modal-footer">
              <button
                className="wt-btn wt-btn--danger"
                onClick={async (e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  await handleDeletePassword(selectedEntry.id);
                  setShowDeleteConfirm(false);
                  setSelectedEntry(null);
                }}
              >
                删除
              </button>
              <button
                className="wt-btn wt-btn--secondary"
                onClick={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  setShowDeleteConfirm(false);
                  setSelectedEntry(null);
                }}
              >
                取消
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

export default App;
