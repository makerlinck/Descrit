//! 测试辅助（同 descrit-server 测试中的 `try_symlink`）。

use std::path::Path;

/// 创建符号链接（文件或目录）。Windows 上需要开发者模式或管理员权限，失败时打印原因并返回 false，
/// 调用方据此跳过测试；设置 `DESCRIT_REQUIRE_SYMLINKS=1` 时（例如 CI）失败而不是跳过。
pub fn try_symlink(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let made = if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    };
    match made {
        Ok(()) => true,
        Err(e) => {
            let required = std::env::var_os("DESCRIT_REQUIRE_SYMLINKS").is_some_and(|v| v == "1");
            assert!(
                !required,
                "DESCRIT_REQUIRE_SYMLINKS=1 but cannot create symlink {}: {e}",
                link.display()
            );
            eprintln!("skipping: cannot create symlink {}: {e}", link.display());
            false
        }
    }
}
