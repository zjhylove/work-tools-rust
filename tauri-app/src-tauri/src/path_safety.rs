//! # Path safety utilities
//!
//! Reusable path validation for sandbox enforcement.
//! Used by commands (write_file) and tests.
//!
//! 插件资产协议（plugin_assets.rs）另有同源校验逻辑（canonical 基目录 +
//! starts_with），用于多租户式的插件资产目录。

use std::path::{Path, PathBuf};

/// Resolves a writable target path whose file may not exist yet.
///
/// Rules:
/// - Target exists → canonicalize it (resolving symlinks); it must be inside
///   (or equal to) one of `allowed_bases`.
/// - Target missing → its parent must exist and canonicalize to a path inside
///   one of `allowed_bases`; the result is `<canonical parent>/<file name>`.
///   Only the final component is re-joined, so `..` cannot smuggle through it.
///   A symlink at the final component is rejected: writing through it could
///   land outside the sandbox.
///
/// Returns the resolved path to write to, or an error message.
pub fn resolve_writable_target(
    target: &Path,
    allowed_bases: &[PathBuf],
) -> Result<PathBuf, String> {
    if target.exists() {
        let canonical =
            std::fs::canonicalize(target).map_err(|e| format!("解析路径失败: {}", e))?;
        if canonical.is_dir() {
            return Err(format!("写入目标是目录，不是文件: {:?}", canonical));
        }
        ensure_within(&canonical, allowed_bases)?;
        return Ok(canonical);
    }

    let file_name = target
        .file_name()
        .filter(|n| *n != ".." && *n != ".")
        .ok_or_else(|| "无效的目标文件名".to_string())?;

    let parent = target.parent().ok_or_else(|| "路径缺少父目录".to_string())?;
    let canonical_parent = std::fs::canonicalize(parent)
        .map_err(|e| format!("父目录不存在或无法解析: {}", e))?;
    ensure_within(&canonical_parent, allowed_bases)?;

    let resolved = canonical_parent.join(file_name);
    let is_symlink = std::fs::symlink_metadata(&resolved)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    if is_symlink {
        return Err(format!("目标路径是符号链接，拒绝写入: {:?}", resolved));
    }
    Ok(resolved)
}

/// Checks that `p` is inside (or equal to) any of `allowed_bases`.
fn ensure_within(p: &Path, allowed_bases: &[PathBuf]) -> Result<(), String> {
    if allowed_bases.iter().any(|base| p.starts_with(base)) {
        Ok(())
    } else {
        Err(format!("写入路径超出允许范围: {:?}", p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap()
    }

    // ── resolve_writable_target ─────────────────────────────────────

    #[test]
    fn writable_new_file_inside_base() {
        let base = tempfile::tempdir().unwrap();
        let bases = vec![canonical(base.path())];
        std::fs::create_dir_all(base.path().join("export")).unwrap();

        let target = base.path().join("export").join("data.json");
        let resolved = resolve_writable_target(&target, &bases).unwrap();
        assert_eq!(resolved, canonical(&base.path().join("export")).join("data.json"));
    }

    #[test]
    fn writable_new_file_inside_picked_dir() {
        let base = tempfile::tempdir().unwrap();
        let picked = tempfile::tempdir().unwrap();
        let bases = vec![canonical(base.path()), canonical(picked.path())];

        let target = picked.path().join("backup.json");
        let resolved = resolve_writable_target(&target, &bases).unwrap();
        assert_eq!(resolved, canonical(picked.path()).join("backup.json"));
    }

    #[test]
    fn writable_new_file_in_subdir_of_picked_dir() {
        let picked = tempfile::tempdir().unwrap();
        let bases = vec![canonical(picked.path())];
        std::fs::create_dir_all(picked.path().join("nested")).unwrap();

        let target = picked.path().join("nested").join("a.json");
        assert!(resolve_writable_target(&target, &bases).is_ok());
    }

    #[test]
    fn writable_new_file_outside_rejected() {
        let base = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let bases = vec![canonical(base.path())];

        let target = other.path().join("data.json");
        assert!(resolve_writable_target(&target, &bases).is_err());
    }

    #[test]
    fn writable_existing_file_inside_base_ok() {
        let base = tempfile::tempdir().unwrap();
        let bases = vec![canonical(base.path())];

        let target = base.path().join("existing.json");
        std::fs::write(&target, "old").unwrap();
        let resolved = resolve_writable_target(&target, &bases).unwrap();
        assert_eq!(resolved, canonical(&target));
    }

    #[test]
    fn writable_existing_file_outside_rejected() {
        let base = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let bases = vec![canonical(base.path())];

        let target = other.path().join("existing.json");
        std::fs::write(&target, "old").unwrap();
        assert!(resolve_writable_target(&target, &bases).is_err());
    }

    #[test]
    fn writable_rejects_directory_target() {
        // `base/sub/..` 会解析为已存在的目录 → existing 分支必须拒绝
        let base = tempfile::tempdir().unwrap();
        let bases = vec![canonical(base.path())];
        std::fs::create_dir_all(base.path().join("sub")).unwrap();

        let target = base.path().join("sub").join("..");
        assert!(resolve_writable_target(&target, &bases).is_err());
    }

    #[test]
    fn writable_rejects_missing_parent() {
        let base = tempfile::tempdir().unwrap();
        let bases = vec![canonical(base.path())];

        let target = base.path().join("no-such-dir").join("data.json");
        assert!(resolve_writable_target(&target, &bases).is_err());
    }

    #[test]
    fn writable_rejects_dotdot_file_name() {
        let base = tempfile::tempdir().unwrap();
        let bases = vec![canonical(base.path())];
        std::fs::create_dir_all(base.path().join("sub")).unwrap();

        // `sub/..` 存在（解析为 base 目录）→ 目录拒绝分支覆盖；
        // 再测不存在的 .. 文件名（parent 不存在 → parent 分支拒绝）
        let ghost = base.path().join("no-such").join("..");
        assert!(resolve_writable_target(&ghost, &bases).is_err());
    }

    #[test]
    fn writable_rejects_symlink_final_component() {
        let base = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let bases = vec![canonical(base.path())];

        let link = base.path().join("escape.json");
        let created = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(other.path().join("x"), &link)
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_file(other.path().join("x"), &link)
            }
        };
        // Skip if symlink creation fails (e.g. no privilege on Windows)
        if created.is_err() {
            return;
        }
        // 悬空符号链接：target.exists() 为 false，但最后组件是 symlink → 拒绝
        assert!(resolve_writable_target(&link, &bases).is_err());
    }

    #[test]
    fn writable_symlink_escape_through_existing_target_rejected() {
        let base = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let bases = vec![canonical(base.path())];

        let outside_file = other.path().join("victim.txt");
        std::fs::write(&outside_file, "secret").unwrap();

        let link = base.path().join("link.json");
        let created = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&outside_file, &link)
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_file(&outside_file, &link)
            }
        };
        if created.is_err() {
            return;
        }
        // 目标（符号链接）指向 base 之外的已存在文件 → canonicalize 解析后拒绝
        assert!(resolve_writable_target(&link, &bases).is_err());
    }
}
