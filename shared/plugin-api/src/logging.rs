//! # 插件日志转发（v2 新增）
//!
//! 每个插件是独立 cdylib，静态链接了自己的 `tracing` 副本，其全局
//! dispatcher 与宿主互不相通 —— 插件内的 `tracing::info!` 默认无处可去。
//!
//! 解决方式：宿主加载插件后通过 [`Plugin::host_attached`](crate::Plugin::host_attached)
//! 注入 [`HostLogSink`]（宿主导出的 FFI 回调）；本模块把回调存入插件本地
//! 全局，并给插件自己的 dispatcher 安装一个转发 subscriber —— 此后插件内
//! 所有 `tracing` 事件（INFO 及以上）经回调重放为宿主事件，自动进入宿主
//! 的 stdout / 日志文件 / 环形缓冲三层管线。
//!
//! 注意：`SINK` 与 subscriber 都是插件 dylib 本地的静态量（默认 trait 方法体
//! 被编译进每个插件），不会污染宿主或其他插件。

use std::ffi::CString;
use std::os::raw::c_char;
use std::sync::{LazyLock, Mutex};
use tracing::callsite::Callsite;
use tracing::field::{Field, FieldSet, Value, Visit};
use tracing::metadata::Kind;
use tracing::{Event, Id, Level, Metadata, Subscriber};

/// 日志级别常量（与 `tracing::Level` 排序一致：数值越小级别越高）
pub const LOG_ERROR: u8 = 1;
pub const LOG_WARN: u8 = 2;
pub const LOG_INFO: u8 = 3;
pub const LOG_DEBUG: u8 = 4;
pub const LOG_TRACE: u8 = 5;

/// 宿主日志转发回调（C ABI）。
///
/// - `level`: [`LOG_ERROR`]..[`LOG_TRACE`]
/// - `target`: 事件 target（UTF-8，NUL 结尾）
/// - `msg`: 已格式化的事件文本（UTF-8，NUL 结尾）
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostLogSink {
    pub log: extern "C" fn(level: u8, target: *const c_char, msg: *const c_char),
}

static SINK: Mutex<Option<HostLogSink>> = Mutex::new(None);
static INSTALLED: Mutex<bool> = Mutex::new(false);

/// 存储宿主注入的转发回调，并给本插件 dylib 的 dispatcher 安装转发 subscriber。
/// subscriber 已安装时仅更新回调，重复调用安全。
pub fn install_log_sink(sink: HostLogSink) {
    *SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
    let mut installed = INSTALLED.lock().unwrap_or_else(|e| e.into_inner());
    if !*installed {
        // set_global_default 在同一 dylib 内只成功一次；失败即已安装，忽略
        let _ = tracing::dispatcher::set_global_default(tracing::Dispatch::new(ForwardSubscriber {
            next_id: AtomicU64::new(0),
        }));
        *installed = true;
    }
}

use std::sync::atomic::{AtomicU64, Ordering};

fn forward(level: Level, target: &str, msg: &str) {
    let sink = SINK.lock().unwrap_or_else(|e| e.into_inner()).as_ref().copied();
    if let Some(s) = sink {
        let t = CString::new(target.replace('\0', " ")).unwrap_or_default();
        let m = CString::new(msg.replace('\0', " ")).unwrap_or_default();
        let lv = match level {
            Level::ERROR => LOG_ERROR,
            Level::WARN => LOG_WARN,
            Level::INFO => LOG_INFO,
            Level::DEBUG => LOG_DEBUG,
            Level::TRACE => LOG_TRACE,
        };
        (s.log)(lv, t.as_ptr(), m.as_ptr());
    }
}

/// 把事件的 message 与结构化字段拼成一行文本
struct FieldCollector {
    msg: String,
    fields: Vec<(String, String)>,
}

impl Visit for FieldCollector {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.msg = format!("{:?}", value);
        } else {
            self.fields.push((field.name().to_string(), format!("{:?}", value)));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.msg = value.to_string();
        } else {
            self.fields.push((field.name().to_string(), value.to_string()));
        }
    }
}

struct ForwardSubscriber {
    next_id: AtomicU64,
}

impl Subscriber for ForwardSubscriber {
    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        // 只转发 INFO 及以上（插件日志约定：关键操作 info/warn/error）
        meta.level() <= &Level::INFO
    }

    fn new_span(&self, _meta: &tracing::span::Attributes<'_>) -> Id {
        Id::from_u64(self.next_id.fetch_add(1, Ordering::Relaxed) + 1)
    }

    fn record(&self, _id: &Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _id: &Id, _follows: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut collector = FieldCollector { msg: String::new(), fields: Vec::new() };
        event.record(&mut collector);
        let mut text = collector.msg;
        for (k, v) in &collector.fields {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&format!("{}={}", k, v));
        }
        forward(event.metadata().level().clone(), event.metadata().target(), &text);
    }

    fn enter(&self, _id: &Id) {}

    fn exit(&self, _id: &Id) {}
}

// ── 宿主侧重放（插件事件 → 宿主事件）──
//
// `Event::new` 要求 `&'static Metadata<'static>`，运行时 target 无法放进
// metadata。与 tracing-log 桥接 crate 同款模式：每级别注册一个静态
// callsite（fields = message + plugin.target），真实 target 以字段承载；
// 过滤检查则用动态 target 的临时 Metadata（Targets 过滤器可按
// `plugin::<crate>` 前缀命中）。

const FIELD_NAMES: &[&str] = &["message", "plugin.target"];

struct ReplayFields {
    message: Field,
    plugin_target: Field,
}

macro_rules! replay_callsite {
    ($level:expr, $cs:ident, $meta:ident, $fields:ident, $ty:ident) => {
        struct $ty;
        static $cs: $ty = $ty;
        static $meta: Metadata<'static> = Metadata::new(
            "plugin event",
            "plugin",
            $level,
            None,
            None,
            None,
            FieldSet::new(FIELD_NAMES, tracing_core::identify_callsite!(&$cs)),
            Kind::EVENT,
        );
        static $fields: LazyLock<ReplayFields> = LazyLock::new(|| {
            let fs = FieldSet::new(FIELD_NAMES, tracing_core::identify_callsite!(&$cs));
            ReplayFields {
                message: fs.field("message").expect("声明了 message 字段"),
                plugin_target: fs.field("plugin.target").expect("声明了 plugin.target 字段"),
            }
        });
        impl Callsite for $ty {
            fn set_interest(&self, _: tracing::subscriber::Interest) {}
            fn metadata(&self) -> &'static Metadata<'static> {
                &$meta
            }
        }
    };
}
replay_callsite!(Level::ERROR, REPLAY_ERROR_CS, REPLAY_ERROR_META, REPLAY_ERROR_FIELDS, ReplayErrorCallsite);
replay_callsite!(Level::WARN, REPLAY_WARN_CS, REPLAY_WARN_META, REPLAY_WARN_FIELDS, ReplayWarnCallsite);
replay_callsite!(Level::INFO, REPLAY_INFO_CS, REPLAY_INFO_META, REPLAY_INFO_FIELDS, ReplayInfoCallsite);
replay_callsite!(Level::DEBUG, REPLAY_DEBUG_CS, REPLAY_DEBUG_META, REPLAY_DEBUG_FIELDS, ReplayDebugCallsite);
replay_callsite!(Level::TRACE, REPLAY_TRACE_CS, REPLAY_TRACE_META, REPLAY_TRACE_FIELDS, ReplayTraceCallsite);

fn replay_cs(level: Level) -> (
    &'static dyn Callsite,
    &'static ReplayFields,
    &'static Metadata<'static>,
) {
    match level {
        Level::ERROR => (&REPLAY_ERROR_CS, &REPLAY_ERROR_FIELDS, &REPLAY_ERROR_META),
        Level::WARN => (&REPLAY_WARN_CS, &REPLAY_WARN_FIELDS, &REPLAY_WARN_META),
        Level::INFO => (&REPLAY_INFO_CS, &REPLAY_INFO_FIELDS, &REPLAY_INFO_META),
        Level::DEBUG => (&REPLAY_DEBUG_CS, &REPLAY_DEBUG_FIELDS, &REPLAY_DEBUG_META),
        Level::TRACE => (&REPLAY_TRACE_CS, &REPLAY_TRACE_FIELDS, &REPLAY_TRACE_META),
    }
}

/// 宿主侧使用：把插件事件重放为宿主 tracing 事件。
///
/// 事件 target 为固定值 `plugin`，插件自身 target 以 `plugin.target`
/// 字段承载（文件日志中表现为 `plugin.target=json_tools ...`）。
/// 过滤检查用动态 target 的临时 Metadata：`Targets` 过滤器可按
/// `plugin::<插件 crate 名>` 前缀精确过滤某个插件。
pub fn replay_event(level: Level, plugin_target: &str, msg: &str) {
    let (cs, _meta, _fields) = replay_cs(level);
    tracing::dispatcher::get_default(|dispatch| {
        let filter_target = format!("plugin::{plugin_target}");
        let filter_meta = Metadata::new(
            "plugin event",
            filter_target.as_str(),
            level,
            None,
            None,
            None,
            FieldSet::new(FIELD_NAMES, tracing_core::identify_callsite!(cs)),
            Kind::EVENT,
        );
        if !dispatch.enabled(&filter_meta) {
            return;
        }
        let (_, fields, meta) = replay_cs(level);
        let values = [
            (&fields.message, Some(&msg as &(dyn Value + '_))),
            (&fields.plugin_target, Some(&plugin_target as &(dyn Value + '_))),
        ];
        let value_set = meta.fields().value_set(&values);
        let event = Event::new(meta, &value_set);
        dispatch.event(&event);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn noop_sink(_level: u8, _target: *const c_char, _msg: *const c_char) {}

    #[test]
    fn event_without_sink_is_noop() {
        // 未注入 sink 时安装 subscriber 后打日志不应 panic
        install_log_sink(HostLogSink { log: noop_sink });
        tracing::info!("无宿主回调也安全: {}", 1 + 1);
        tracing::warn!(key = "v", "带字段");
    }

    #[test]
    fn replay_reaches_subscriber_without_sink() {
        // 重放路径自身不依赖 sink，直接调用不应 panic
        replay_event(Level::INFO, "json_tools", "格式化 JSON");
    }
}
