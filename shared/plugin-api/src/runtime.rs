//! # 共享 tokio 运行时
//!
//! 所有插件的 `block_on` 桥接共用这一个运行时，避免每个插件各自
//! `Runtime::new()` 拉起一整套 worker 线程（进程内运行时数量 = 1 + 插件数）。
//!
//! 运行时为 `LazyLock` 静态生命周期：cdylib 卸载时静态量不会 drop，
//! 与插件进程同生命周期，行为与此前各插件自建运行时一致。

use std::sync::LazyLock;
use tokio::runtime::Runtime;

static SHARED: LazyLock<Runtime> = LazyLock::new(|| {
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(4);
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers.max(2))
        .enable_all()
        .build()
        .expect("构建共享 tokio 运行时失败")
});

/// 获取插件共享的 tokio 运行时（进程内单例）。
pub fn shared() -> &'static Runtime {
    &SHARED
}

#[cfg(test)]
mod tests {
    #[test]
    fn shared_runtime_runs_tasks() {
        let rt = super::shared();
        let val = rt.block_on(async { 1 + 1 });
        assert_eq!(val, 2);
    }
}
