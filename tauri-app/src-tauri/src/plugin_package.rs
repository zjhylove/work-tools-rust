//! # 插件包管理
//!
//! 处理 `.wtplugin.zip` 格式的插件包：解析、验证、安装。
//!
//! ## 插件包格式
//! ```text
//! plugin.zip
//! ├── manifest.json          # 插件元数据（必须）
//! ├── libplugin.dll/.so/.dylib # 动态库（按平台）
//! └── assets/                # 前端资源
//!     ├── index.html
//!     ├── main.js
//!     └── styles.css
//! ```
//!
//! ## Rust 知识点
//! - `zip` crate: 读取 ZIP 归档文件
//! - `Cursor`: 将字节数组包装为实现了 Read + Seek 的类型
//! - `cfg!`: 编译时条件判断，用于跨平台文件选择

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::path::Path;
use zip::ZipArchive;

/// 插件包最大体积（压缩后字节）
const MAX_PACKAGE_BYTES: usize = 256 * 1024 * 1024;
/// 包内最大条目数
const MAX_ENTRIES: usize = 10_000;
/// 解压后累计大小上限（防 zip bomb）
const MAX_TOTAL_UNCOMPRESSED: u64 = 1024 * 1024 * 1024;
/// 可选校验和清单文件名（行格式同 sha256sum 输出：`<hex>␠␠<相对路径>`）
const CHECKSUM_FILE: &str = "checksums.sha256";

/// 插件包结构
/// 包含已解析的 manifest 和原始的 ZIP 字节数据
/// 保留原始字节是因为后续需要多次读取（解压 + 验证）
pub struct PluginPackage {
    pub manifest: PluginManifest,
    /// 原始 ZIP 数据，保留以便多次解析
    archive_data: Vec<u8>,
}

/// 插件清单（manifest.json 的结构）
///
/// ## Rust 知识点: serde 属性
/// - `#[serde(default)]`: 反序列化时如果字段缺失，使用 Default::default()
/// - `#[serde(rename_all = "camelCase")]`: 支持 camelCase JSON 字段名
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,          // 唯一标识，如 "password-manager"
    pub name: String,        // 显示名称
    pub description: String, // 功能描述
    pub version: String,     // 版本号
    #[serde(default)]
    pub icon: Option<String>, // 图标
    #[serde(default)]
    pub author: Option<String>, // 作者
    #[serde(default)]
    pub homepage: Option<String>, // 项目主页
    #[serde(default)]
    pub min_app_version: Option<String>, // 最低应用版本要求
    #[serde(default)]
    pub license: Option<String>, // 许可证
    /// 可选分类（侧边栏分组展示）。由宿主从 manifest 读取注入列表接口，
    /// 故意不放进 shared/types::PluginInfo —— 那会改变跨 dylib 的结构体布局（FFI ABI），
    /// 旧插件 DLL 与新宿主混用会直接崩溃
    #[serde(default)]
    pub category: Option<String>,
    pub files: PlatformFiles, // 各平台的动态库文件配置
    pub assets: AssetsConfig, // 前端资源配置
    #[serde(default)]
    pub permissions: Vec<String>, // 权限列表
    #[serde(default)]
    pub screenshots: Vec<String>, // 截图列表
}

/// 各平台动态库文件配置
///
/// 因为不同平台的动态库文件名不同：
/// - Windows: `password_manager.dll`
/// - macOS: `libpassword_manager.dylib`
/// - Linux: `libpassword_manager.so`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatformFiles {
    #[serde(default)]
    pub macos: Option<String>,
    #[serde(default)]
    pub linux: Option<String>,
    #[serde(default)]
    pub windows: Option<String>,
}

impl PluginManifest {
    /// 获取当前平台对应的动态库文件名
    /// `cfg!` 在编译时求值，其他平台的分支会被优化掉
    pub fn get_library_filename(&self) -> Option<&String> {
        if cfg!(target_os = "macos") {
            self.files.macos.as_ref()
        } else if cfg!(target_os = "linux") {
            self.files.linux.as_ref()
        } else if cfg!(target_os = "windows") {
            self.files.windows.as_ref()
        } else {
            None
        }
    }

    /// 验证 manifest 是否满足当前平台的要求
    ///
    /// 检查必要字段（id, name, version）是否非空，以及当前平台是否有对应的动态库配置。
    /// 返回第一个发现的验证错误。
    pub fn validate(&self) -> Result<()> {
        if self.id.trim().is_empty() {
            anyhow::bail!("manifest.id 不能为空");
        }
        if self.name.trim().is_empty() {
            anyhow::bail!("manifest.name 不能为空");
        }
        if self.version.trim().is_empty() {
            anyhow::bail!("manifest.version 不能为空");
        }
        if self.get_library_filename().is_none() {
            let platform = if cfg!(target_os = "macos") {
                "macos"
            } else if cfg!(target_os = "linux") {
                "linux"
            } else if cfg!(target_os = "windows") {
                "windows"
            } else {
                "unknown"
            };
            anyhow::bail!("manifest.files.{} 未配置当前平台的动态库文件名", platform);
        }
        Ok(())
    }
}

/// 前端资源配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetsConfig {
    /// 入口 HTML 文件名，例如 "index.html"
    pub entry: String,
    #[serde(default)]
    pub icon: Option<String>,
}

impl PluginPackage {
    /// 从 ZIP 文件路径加载插件包
    pub fn from_zip(zip_path: &Path) -> Result<Self> {
        let zip_data = std::fs::read(zip_path).context("读取插件包文件失败")?;
        Self::from_zip_bytes(&zip_data)
    }

    /// 从 ZIP 字节数据加载插件包
    ///
    /// ## Rust 知识点: Cursor
    /// `Cursor::new(data)` 将字节数组包装为一个实现了 `Read` + `Seek` trait 的类型。
    /// 这使得我们可以像操作文件一样操作内存中的数据。
    pub fn from_zip_bytes(data: &[u8]) -> Result<Self> {
        // 上限防护：超大包直接拒绝（zip bomb 的第一步防线）
        if data.len() > MAX_PACKAGE_BYTES {
            anyhow::bail!(
                "插件包过大（{} 字节，上限 {} 字节）",
                data.len(),
                MAX_PACKAGE_BYTES
            );
        }

        // `Cursor` 允许在内存中的字节数组上进行文件操作
        let cursor = Cursor::new(data);
        let mut archive = ZipArchive::new(cursor).context("解析 ZIP 文件失败")?;

        if archive.len() > MAX_ENTRIES {
            anyhow::bail!(
                "插件包条目过多（{} 个，上限 {} 个）",
                archive.len(),
                MAX_ENTRIES
            );
        }

        // 从 ZIP 中读取 manifest.json
        // `by_name` 在 ZIP 条目中按文件名查找
        let manifest_file = archive
            .by_name("manifest.json")
            .context("插件包中未找到 manifest.json")?;

        // `from_reader` 直接从 ZIP 条目流中反序列化 JSON
        let manifest: PluginManifest =
            serde_json::from_reader(manifest_file).context("解析 manifest.json 失败")?;
        manifest.validate().context("manifest.json 验证失败")?;

        Ok(Self {
            manifest,
            archive_data: data.to_vec(), // 保存原始数据供后续使用
        })
    }

    /// 安装插件到指定目录
    /// 将 ZIP 中的所有文件解压到 `plugin_dir`
    ///
    /// ## Rust 知识点: 泛型方法
    /// `ZipArchive::new(cursor)` — cursor 的类型由参数推断。
    /// 也可以写成 `ZipArchive::new::<Cursor<&[u8]>>(cursor)` 但通常不需要。
    pub fn install(&self, plugin_dir: &Path) -> Result<()> {
        tracing::info!("安装插件到: {:?}", plugin_dir);

        let cursor = Cursor::new(&self.archive_data);
        let mut archive = ZipArchive::new(cursor)?;

        // 确保目标目录存在
        std::fs::create_dir_all(plugin_dir).context("创建插件目录失败")?;

        // 逐条目解压，防止 ZIP Slip 路径穿越攻击
        let canonical_dir = plugin_dir
            .canonicalize()
            .context("无法解析插件目录绝对路径")?;

        let mut total_uncompressed: u64 = 0;
        let mut checksum_data: Option<String> = None;

        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .with_context(|| format!("读取 ZIP 条目 {} 失败", i))?;

            // enclosed_name() 拒绝以 /.. 或 .. 开头的条目
            let Some(enclosed) = entry.enclosed_name() else {
                anyhow::bail!("插件包包含非法路径条目 (ZIP Slip): {}", entry.name());
            };

            let target = canonical_dir.join(enclosed);

            // 验证解压目标仍在插件目录内
            if !target.starts_with(&canonical_dir) {
                anyhow::bail!("插件包包含路径穿越条目: {} -> {:?}", entry.name(), target);
            }

            // 累计解压大小上限（zip bomb 防线：压缩包小、解压巨大）
            total_uncompressed = total_uncompressed.saturating_add(entry.size());
            if total_uncompressed > MAX_TOTAL_UNCOMPRESSED {
                anyhow::bail!(
                    "插件包解压后总量超限（> {} 字节），疑似 zip bomb",
                    MAX_TOTAL_UNCOMPRESSED
                );
            }

            if entry.is_dir() {
                std::fs::create_dir_all(&target)
                    .with_context(|| format!("创建目录 {:?} 失败", target))?;
            } else {
                // 捕获可选校验和清单的内容
                if entry.name() == CHECKSUM_FILE {
                    let mut buf = String::new();
                    if std::io::Read::read_to_string(&mut entry, &mut buf).is_ok() {
                        checksum_data = Some(buf);
                    }
                }
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("创建父目录 {:?} 失败", parent))?;
                }
                let mut out = std::fs::File::create(&target)
                    .with_context(|| format!("创建文件 {:?} 失败", target))?;
                std::io::copy(&mut entry, &mut out)
                    .with_context(|| format!("写入文件 {:?} 失败", target))?;
            }
        }

        // 可选校验和验证：包内附带 checksums.sha256 时校验动态库完整性
        if let Some(data) = checksum_data {
            self.verify_checksums(&canonical_dir, &data)?;
        }

        tracing::info!("插件 {} 安装成功", self.manifest.id);
        Ok(())
    }

    /// 校验包内可选的 checksums.sha256（格式同 sha256sum 输出）。
    /// 只校验当前平台的动态库；清单缺失或未列出动态库时跳过（可选机制）。
    fn verify_checksums(&self, plugin_dir: &Path, content: &str) -> Result<()> {
        use sha2::{Digest, Sha256};

        let Some(lib_name) = self.manifest.get_library_filename() else {
            return Ok(());
        };
        let expected = content
            .lines()
            .filter_map(|line| {
                // sha256sum 行格式：`<hex>␠␠<文件名>`
                let (hex, path) = line.split_once("  ")?;
                if path.trim().eq_ignore_ascii_case(lib_name) {
                    Some(hex.trim().to_ascii_lowercase())
                } else {
                    None
                }
            })
            .next();
        let Some(expected) = expected else {
            tracing::debug!("checksums.sha256 未列出动态库，跳过校验");
            return Ok(());
        };

        let lib_path = plugin_dir.join(lib_name);
        let bytes = std::fs::read(&lib_path)
            .with_context(|| format!("读取动态库失败: {:?}", lib_path))?;
        let actual = hex::encode(Sha256::digest(&bytes));
        if actual != expected {
            anyhow::bail!(
                "动态库 SHA256 校验不匹配（期望 {}，实际 {}）—— 插件包可能被篡改或损坏",
                &expected[..12.min(expected.len())],
                &actual[..12.min(actual.len())]
            );
        }
        tracing::info!("动态库校验和验证通过");
        Ok(())
    }

    /// 获取当前平台对应的动态库文件名
    pub fn get_library_filename(&self) -> Option<&String> {
        if cfg!(target_os = "macos") {
            self.manifest.files.macos.as_ref()
        } else if cfg!(target_os = "linux") {
            self.manifest.files.linux.as_ref()
        } else if cfg!(target_os = "windows") {
            self.manifest.files.windows.as_ref()
        } else {
            None
        }
    }

    /// 验证插件包完整性
    ///
    /// 检查项：
    /// 1. 插件 ID 不能为空
    /// 2. 插件 ID 只能包含小写字母、数字和连字符（安全约束）
    /// 3. 必须配置当前平台的动态库文件
    /// 4. ZIP 包中必须包含 manifest.json
    /// 5. ZIP 包中必须包含声明的动态库文件
    /// 6. ZIP 包中必须包含前端入口文件
    pub fn validate(&self) -> Result<()> {
        // 检查 ID 非空
        if self.manifest.id.is_empty() {
            anyhow::bail!("插件 ID 不能为空");
        }

        // 检查 ID 格式：只允许小写字母、数字、连字符
        // `all()` 迭代器方法：检查所有元素是否满足条件
        if !self
            .manifest
            .id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            anyhow::bail!("插件 ID 只能包含小写字母、数字和连字符");
        }

        // 检查动态库文件配置
        let lib_name = match self.get_library_filename() {
            Some(name) => name,
            None => anyhow::bail!("未配置当前平台的动态库文件"),
        };

        // 重新打开 ZIP 检查文件列表
        let cursor = Cursor::new(&self.archive_data);
        let archive = ZipArchive::new(cursor)?;

        let mut manifest_found = false;
        let mut library_found = false;
        let mut assets_entry_found = false;

        // `archive.file_names()` 返回 ZIP 中所有文件名
        for file_name in archive.file_names() {
            if file_name == "manifest.json" {
                manifest_found = true;
            }
            if file_name.ends_with(lib_name) && !file_name.contains("assets/") {
                library_found = true;
            }
            if file_name == format!("assets/{}", self.manifest.assets.entry) {
                assets_entry_found = true;
            }
        }

        if !manifest_found {
            anyhow::bail!("插件包缺少 manifest.json");
        }
        if !library_found {
            anyhow::bail!("插件包缺少动态库文件: {}", lib_name);
        }
        if !assets_entry_found {
            anyhow::bail!(
                "插件包缺少前端入口文件: assets/{}",
                self.manifest.assets.entry
            );
        }

        tracing::info!("插件包 {} 验证通过", self.manifest.id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    /// Create a minimal valid ZIP with manifest.json + dummy lib + assets/index.html
    fn make_test_zip(dir: &TempDir, id: &str, extra_entry: Option<(&str, &[u8])>) -> Vec<u8> {
        let zip_path = dir.path().join("test.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());

        let manifest = serde_json::json!({
            "id": id,
            "name": "Test Plugin",
            "version": "1.0.0",
            "description": "A test plugin",
            "entry": "index.html",
            "files": {
                "windows": format!("{id}.dll"),
                "macos": format!("lib{id}.dylib"),
                "linux": format!("lib{id}.so")
            },
            "assets": { "entry": "index.html" }
        });
        zip.start_file("manifest.json", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(serde_json::to_string(&manifest).unwrap().as_bytes())
            .unwrap();

        // Include dummy libs for all platforms so validate() passes everywhere
        zip.start_file(format!("{id}.dll"), zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(b"dll_data").unwrap();
        zip.start_file(format!("lib{id}.dylib"), zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(b"dylib_data").unwrap();
        zip.start_file(format!("lib{id}.so"), zip::write::FileOptions::<()>::default())
            .unwrap();

        zip.start_file(
            "assets/index.html",
            zip::write::FileOptions::<()>::default(),
        )
        .unwrap();
        zip.write_all(b"<html></html>").unwrap();

        if let Some((name, data)) = extra_entry {
            zip.start_file(name, zip::write::FileOptions::<()>::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }

        zip.finish().unwrap();
        std::fs::read(&zip_path).unwrap()
    }

    #[test]
    fn test_validate_normal_package() {
        let dir = TempDir::new().unwrap();
        let data = make_test_zip(&dir, "test-plugin", None);
        let pkg = PluginPackage::from_zip_bytes(&data).unwrap();
        assert!(pkg.validate().is_ok());
    }

    /// 当前平台动态库在 make_test_zip 夹具中的文件名与内容
    fn fixture_platform_lib(id: &str) -> (String, &'static [u8]) {
        if cfg!(target_os = "windows") {
            (format!("{id}.dll"), b"dll_data")
        } else if cfg!(target_os = "macos") {
            (format!("lib{id}.dylib"), b"dylib_data")
        } else {
            (format!("lib{id}.so"), b"")
        }
    }

    #[test]
    fn test_checksum_valid_passes() {
        use sha2::{Digest, Sha256};

        let dir = TempDir::new().unwrap();
        let (lib_name, lib_data) = fixture_platform_lib("sum-ok");
        let good = hex::encode(Sha256::digest(lib_data));
        let sidecar = format!("{good}  {lib_name}\n");
        let data =
            make_test_zip(&dir, "sum-ok", Some(("checksums.sha256", sidecar.as_bytes())));

        let pkg = PluginPackage::from_zip_bytes(&data).unwrap();
        let out = TempDir::new().unwrap();
        assert!(pkg.install(out.path()).is_ok(), "校验和匹配应允许安装");
    }

    #[test]
    fn test_checksum_mismatch_rejected() {
        use sha2::{Digest, Sha256};

        let dir = TempDir::new().unwrap();
        let (lib_name, _) = fixture_platform_lib("sum-bad");
        let wrong = hex::encode(Sha256::digest(b"tampered-content"));
        let sidecar = format!("{wrong}  {lib_name}\n");
        let data =
            make_test_zip(&dir, "sum-bad", Some(("checksums.sha256", sidecar.as_bytes())));

        let pkg = PluginPackage::from_zip_bytes(&data).unwrap();
        let out = TempDir::new().unwrap();
        let result = pkg.install(out.path());
        assert!(result.is_err(), "校验和不匹配必须拒绝安装");
        assert!(result.unwrap_err().to_string().contains("校验"));
    }

    #[test]
    fn test_entry_count_cap() {
        let dir = TempDir::new().unwrap();
        let zip_path = dir.path().join("many.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        // MAX_ENTRIES = 10_000，这里写 10_001 个条目
        for i in 0..=10_000 {
            zip.start_file(format!("f{i}.txt"), zip::write::FileOptions::<()>::default())
                .unwrap();
            zip.write_all(b"x").unwrap();
        }
        zip.finish().unwrap();
        let data = std::fs::read(&zip_path).unwrap();
        assert!(PluginPackage::from_zip_bytes(&data).is_err(), "条目超限应拒绝");
    }

    #[test]
    fn test_validate_missing_manifest() {
        let dir = TempDir::new().unwrap();
        let zip_path = dir.path().join("test.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        zip.start_file("dummy.txt", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(b"hello").unwrap();
        zip.finish().unwrap();
        let data = std::fs::read(&zip_path).unwrap();
        let result = PluginPackage::from_zip_bytes(&data);
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_invalid_id_uppercase() {
        let dir = TempDir::new().unwrap();
        let data = make_test_zip(&dir, "TestPlugin", None);
        let pkg = PluginPackage::from_zip_bytes(&data).unwrap();
        assert!(pkg.validate().is_err());
    }

    #[test]
    fn test_validate_invalid_id_spaces() {
        let dir = TempDir::new().unwrap();
        // Manually create with bad ID
        let zip_path = dir.path().join("test.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let manifest = serde_json::json!({
            "id": "has spaces",
            "name": "Bad Plugin",
            "version": "1.0.0",
            "description": "bad",
            "entry": "index.html",
            "files": {
                "windows": "has_spaces.dll",
                "macos": "libhas_spaces.dylib",
                "linux": "libhas_spaces.so"
            },
            "assets": { "entry": "index.html" }
        });
        zip.start_file("manifest.json", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(serde_json::to_string(&manifest).unwrap().as_bytes())
            .unwrap();
        zip.start_file("has_spaces.dll", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(b"dll").unwrap();
        zip.start_file("libhas_spaces.dylib", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(b"dylib").unwrap();
        zip.start_file("libhas_spaces.so", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.start_file(
            "assets/index.html",
            zip::write::FileOptions::<()>::default(),
        )
        .unwrap();
        zip.write_all(b"<html></html>").unwrap();
        zip.finish().unwrap();
        let data = std::fs::read(&zip_path).unwrap();
        let pkg = PluginPackage::from_zip_bytes(&data).unwrap();
        assert!(pkg.validate().is_err());
    }

    #[test]
    fn test_install_zip_slip_rejected() {
        let dir = TempDir::new().unwrap();
        let zip_path = dir.path().join("test.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let manifest = serde_json::json!({
            "id": "evil-plugin",
            "name": "Evil",
            "version": "1.0.0",
            "description": "bad",
            "entry": "index.html",
            "files": {
                "windows": "evil.dll",
                "macos": "libevil.dylib",
                "linux": "libevil.so"
            },
            "assets": { "entry": "index.html" }
        });
        zip.start_file("manifest.json", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(serde_json::to_string(&manifest).unwrap().as_bytes())
            .unwrap();
        zip.start_file("evil.dll", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(b"dll").unwrap();
        zip.start_file("libevil.dylib", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(b"dylib").unwrap();
        zip.start_file("libevil.so", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.start_file(
            "assets/index.html",
            zip::write::FileOptions::<()>::default(),
        )
        .unwrap();
        zip.write_all(b"<html></html>").unwrap();
        // ZIP Slip entry: try to write outside plugin dir
        zip.start_file(
            "../../etc/crontab",
            zip::write::FileOptions::<()>::default(),
        )
        .unwrap();
        zip.write_all(b"malicious").unwrap();
        zip.finish().unwrap();

        let data = std::fs::read(&zip_path).unwrap();
        let pkg = PluginPackage::from_zip_bytes(&data).unwrap();
        let install_dir = dir.path().join("plugins").join("evil-plugin");
        let result = pkg.install(&install_dir);
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("非法路径条目") || err_msg.contains("ZIP Slip"),
            "Expected ZIP Slip rejection message, got: {}",
            err_msg
        );
        assert!(
            !dir.path().join("etc").join("crontab").exists(),
            "File should not escape plugin dir"
        );
    }

    #[test]
    fn test_validate_rejects_path_traversal_id() {
        let dir = TempDir::new().unwrap();
        let zip_path = dir.path().join("test.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let manifest = serde_json::json!({
            "id": "../evil",
            "name": "Evil",
            "version": "1.0.0",
            "description": "bad",
            "entry": "index.html",
            "files": {
                "windows": "../evil.dll",
                "macos": "lib../evil.dylib",
                "linux": "lib../evil.so"
            },
            "assets": { "entry": "index.html" }
        });
        zip.start_file("manifest.json", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(serde_json::to_string(&manifest).unwrap().as_bytes())
            .unwrap();
        zip.start_file("../evil.dll", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(b"dll").unwrap();
        zip.start_file("lib../evil.dylib", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(b"dylib").unwrap();
        zip.start_file("lib../evil.so", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.start_file(
            "assets/index.html",
            zip::write::FileOptions::<()>::default(),
        )
        .unwrap();
        zip.write_all(b"<html></html>").unwrap();
        zip.finish().unwrap();

        let data = std::fs::read(&zip_path).unwrap();
        let pkg = PluginPackage::from_zip_bytes(&data).unwrap();
        let result = pkg.validate();
        assert!(
            result.is_err(),
            "validate() should reject path traversal ID '../evil'"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("小写字母") || err_msg.contains("非法") || err_msg.contains("连字符"),
            "Expected ID format error, got: {}",
            err_msg
        );
    }

    #[test]
    fn test_validate_rejects_dotdot_in_id() {
        let dir = TempDir::new().unwrap();
        let zip_path = dir.path().join("test.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let manifest = serde_json::json!({
            "id": "foo..bar",
            "name": "Dot Dot",
            "version": "1.0.0",
            "description": "bad",
            "entry": "index.html",
            "files": {
                "windows": "foo..bar.dll",
                "macos": "libfoo..bar.dylib",
                "linux": "libfoo..bar.so"
            },
            "assets": { "entry": "index.html" }
        });
        zip.start_file("manifest.json", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(serde_json::to_string(&manifest).unwrap().as_bytes())
            .unwrap();
        zip.start_file("foo..bar.dll", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(b"dll").unwrap();
        zip.start_file("libfoo..bar.dylib", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.write_all(b"dylib").unwrap();
        zip.start_file("libfoo..bar.so", zip::write::FileOptions::<()>::default())
            .unwrap();
        zip.start_file(
            "assets/index.html",
            zip::write::FileOptions::<()>::default(),
        )
        .unwrap();
        zip.write_all(b"<html></html>").unwrap();
        zip.finish().unwrap();

        let data = std::fs::read(&zip_path).unwrap();
        let pkg = PluginPackage::from_zip_bytes(&data).unwrap();
        let result = pkg.validate();
        // "foo..bar" contains '.' which is not lowercase/digit/hyphen
        assert!(result.is_err(), "validate() should reject ID with '..'");
    }

    #[test]
    fn test_install_zip_slip_rejects_deep_traversal() {
        let dir = TempDir::new().unwrap();
        let data = make_test_zip(&dir, "evil-plugin", Some(("./../../tmp/pwned", b"pwn")));
        let pkg = PluginPackage::from_zip_bytes(&data).unwrap();
        let install_dir = dir.path().join("plugins").join("evil-plugin");
        let result = pkg.install(&install_dir);
        assert!(result.is_err(), "Deep traversal entry should be rejected");
        assert!(
            !dir.path().join("tmp").join("pwned").exists(),
            "Traversal file should not exist outside plugin dir"
        );
    }

    #[test]
    fn test_install_normal_succeeds() {
        let dir = TempDir::new().unwrap();
        let data = make_test_zip(&dir, "normal-plugin", None);
        let pkg = PluginPackage::from_zip_bytes(&data).unwrap();
        let install_dir = dir.path().join("plugins").join("normal-plugin");
        pkg.install(&install_dir).unwrap();
        assert!(install_dir.join("manifest.json").exists());
        assert!(install_dir.join("assets/index.html").exists());
        assert!(install_dir.join("normal-plugin.dll").exists());
    }

    #[test]
    fn test_manifest_validate_rejects_empty_id() {
        let manifest = PluginManifest {
            id: String::new(),
            name: "Test".into(),
            description: "desc".into(),
            version: "1.0.0".into(),
            icon: None,
            author: None,
            homepage: None,
            min_app_version: None,
            license: None,
            category: None,
            files: PlatformFiles {
                windows: Some("test.dll".into()),
                macos: None,
                linux: None,
            },
            assets: AssetsConfig {
                entry: "index.html".into(),
                icon: None,
            },
            permissions: Vec::new(),
            screenshots: Vec::new(),
        };
        let err = manifest.validate().unwrap_err();
        assert!(err.to_string().contains("id"));
    }

    #[test]
    fn test_manifest_validate_rejects_missing_platform_lib() {
        let manifest = PluginManifest {
            id: "test".into(),
            name: "Test".into(),
            description: "desc".into(),
            version: "1.0.0".into(),
            icon: None,
            author: None,
            homepage: None,
            min_app_version: None,
            license: None,
            category: None,
            files: PlatformFiles {
                windows: None,
                macos: None,
                linux: None,
            },
            assets: AssetsConfig {
                entry: "index.html".into(),
                icon: None,
            },
            permissions: Vec::new(),
            screenshots: Vec::new(),
        };
        let err = manifest.validate().unwrap_err();
        assert!(err.to_string().contains("windows") || err.to_string().contains("动态库"));
    }
}
