//! # 数据库路由插件
//!
//! 根据业务编号解析目标数据库和表名。
//! 这是企业在分库分表场景下的核心工具。
//!
//! ## 应用场景
//! 大型系统的订单表常按编号分库分表：
//! - `ORD2024001` → 数据库 `db_order_2024`，表 `t_order_001`
//! - 路由规则可自定义，支持取模、日期、哈希等策略
//!
//! ## 核心能力
//! 1. **Rhai 脚本引擎**: 用户编写自定义路由逻辑
//! 2. **多种哈希算法**: FNV-1a、MurmurHash3、BKDR
//! 3. **一致性哈希**: 适合节点动态增减的分布式场景
//! 4. **规则模板**: 内置常用路由模式，快速上手
//!
//! ## Rust 知识点
//! - `retain`: Vec 的条件删除方法
//! - `iter().find()`: 查找第一个匹配的元素
//! - `map_err(|e| e.into())`: 在 Result 链中转换错误类型

use anyhow::Result;
use serde_json::Value;
use worktools_plugin_api::{storage::PluginStorage, Plugin};

mod engine;
mod model;

use model::{RouteData, RouteResult, RouteRule};

pub struct DbRouterPlugin;

impl DbRouterPlugin {
    fn storage() -> PluginStorage {
        PluginStorage::new("db-router", "db-router.json")
    }

    fn load_data() -> Result<RouteData> {
        Self::storage().load_json()
    }

    fn save_data(data: &RouteData) -> Result<()> {
        Self::storage().save_json(data)
    }

    // ── 规则 CRUD ──

    fn handle_list_rules(&self) -> Result<Value> {
        let data = Self::load_data()?;
        Ok(serde_json::to_value(data)?)
    }

    fn handle_save_rule(&self, params: &Value) -> Result<Value> {
        // 从前端传来的 JSON 中反序列化出 RouteRule
        let mut rule: RouteRule = serde_json::from_value(
            params
                .get("rule")
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("缺少 rule 参数"))?,
        )?;

        let mut data = Self::load_data()?;

        if rule.id.is_empty() {
            // 无 ID = 新增
            rule.id = uuid::Uuid::new_v4().to_string();
            data.rules.push(rule.clone());
            tracing::info!(name = %rule.name, id = %rule.id, "新建路由规则");
        } else {
            // 有 ID = 更新（原地替换）
            let idx = data
                .rules
                .iter()
                .position(|r| r.id == rule.id)
                .ok_or_else(|| anyhow::anyhow!("规则不存在"))?;
            data.rules[idx] = rule.clone();
            tracing::info!(name = %rule.name, id = %rule.id, "更新路由规则");
        }

        Self::save_data(&data)?;
        Ok(serde_json::to_value(data)?)
    }

    fn handle_delete_rule(&self, params: &Value) -> Result<Value> {
        let id = params
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("缺少 id 参数"))?;

        let mut data = Self::load_data()?;
        // `retain` 保留满足条件的元素（这里是"ID 不等于目标"）
        // 等价于 Java: list.removeIf(r -> r.id == id)
        data.rules.retain(|r| r.id != id);
        Self::save_data(&data)?;

        Ok(serde_json::to_value(data)?)
    }

    // ── 路由解析 ──

    fn handle_parse_route(&self, params: &Value) -> Result<Value> {
        let code = params
            .get("code")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("缺少 code 参数"))?;
        let rule_id = params
            .get("rule_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("缺少 rule_id 参数"))?;

        let data = Self::load_data()?;
        let rule = data
            .rules
            .iter()
            .find(|r| r.id == rule_id)
            .ok_or_else(|| anyhow::anyhow!("规则不存在"))?
            .clone();

        // 执行 Rhai 脚本解析路由
        let (database, table_suffix) = engine::execute_script(code, &rule)?;

        tracing::info!(%database, %table_suffix, rule = %rule.name, "路由解析完成");

        // 生成完整的表名列表
        let tables: Vec<String> = if rule.tables.is_empty() {
            vec![format!("table{table_suffix}")]
        } else {
            rule.tables
                .iter()
                .map(|t| format!("{t}{table_suffix}"))
                .collect()
        };

        let result = RouteResult {
            database,
            tables,
            code: code.to_string(),
            rule_name: rule.name.clone(),
            parse_time: chrono::Utc::now().to_rfc3339(),
        };

        Ok(serde_json::to_value(result)?)
    }

    fn handle_match_rules(&self, params: &Value) -> Result<Value> {
        let code = params
            .get("code")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("缺少 code 参数"))?;

        let data = Self::load_data()?;
        // 筛选匹配的规则（按长度和前缀）
        let matched: Vec<&RouteRule> = data.rules.iter().filter(|r| match_rule(code, r)).collect();

        Ok(serde_json::to_value(matched)?)
    }

    fn handle_import_rules(&self, params: &Value) -> Result<Value> {
        let imported_rules: Vec<RouteRule> = serde_json::from_value(
            params
                .get("rules")
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("缺少 rules 参数"))?,
        )?;

        let mut data = Self::load_data()?;
        for rule in imported_rules {
            if let Some(existing) = data.rules.iter_mut().find(|r| r.id == rule.id) {
                *existing = rule; // 替换已存在的
            } else {
                data.rules.push(rule); // 追加新的
            }
        }

        Self::save_data(&data)?;
        Ok(serde_json::to_value(data)?)
    }

    fn handle_export_rules(&self) -> Result<Value> {
        let data = Self::load_data()?;
        Ok(serde_json::to_value(&data.rules)?)
    }

    fn handle_get_templates(&self) -> Result<Value> {
        let templates = engine::get_templates();
        Ok(serde_json::to_value(templates)?)
    }
}

/// 检查编号是否匹配路由规则（长度限制 + 前缀匹配）
fn match_rule(code: &str, rule: &RouteRule) -> bool {
    // 长度检查：0 表示不限制
    if rule.code_length > 0 && code.len() != rule.code_length as usize {
        return false;
    }
    // 前缀检查：逗号分隔多个前缀，匹配任一即可
    if !rule.code_prefix.is_empty() {
        let prefixes: Vec<&str> = rule.code_prefix.split(',').map(|s| s.trim()).collect();
        if !prefixes.is_empty() && !prefixes.iter().any(|p| code.starts_with(p)) {
            return false;
        }
    }
    true
}

impl Plugin for DbRouterPlugin {
    fn id(&self) -> &str {
        "db-router"
    }
    fn name(&self) -> &str {
        "数据库路由"
    }
    fn description(&self) -> &str {
        "根据编号解析数据库和表路由规则，支持多表关联"
    }
    fn version(&self) -> &str {
        "1.0.0"
    }
    fn icon(&self) -> &str {
        "🗄️"
    }
    fn get_view(&self) -> String {
        "<div>插件前端资源加载中...</div>".to_string()
    }

    fn handle_call(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        let result = match method {
            "list_rules" => self.handle_list_rules(),
            "save_rule" => self.handle_save_rule(&params),
            "delete_rule" => self.handle_delete_rule(&params),
            "parse_route" => self.handle_parse_route(&params),
            "match_rules" => self.handle_match_rules(&params),
            "import_rules" => self.handle_import_rules(&params),
            "export_rules" => self.handle_export_rules(),
            "get_templates" => self.handle_get_templates(),
            _ => Err(anyhow::anyhow!("未知方法: {method}")),
        };
        result.map_err(|e| e.into())
    }
}

worktools_plugin_api::export_plugin_api_version!();

#[no_mangle]
pub extern "C" fn plugin_create() -> *mut Box<dyn Plugin> {
    let plugin: Box<Box<dyn Plugin>> = Box::new(Box::new(DbRouterPlugin));
    Box::leak(plugin) as *mut Box<dyn Plugin>
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_rule(prefix: &str, length: u32) -> RouteRule {
        RouteRule {
            id: "test".to_string(),
            name: "test".to_string(),
            description: String::new(),
            code_prefix: prefix.to_string(),
            code_length: length,
            route_script: String::new(),
            tables: Vec::new(),
        }
    }

    #[test]
    fn test_plugin_info() {
        let plugin = DbRouterPlugin;
        assert_eq!(plugin.id(), "db-router");
        assert_eq!(plugin.name(), "数据库路由");
        assert_eq!(plugin.version(), "1.0.0");
        assert!(!plugin.icon().is_empty());
        assert!(!plugin.get_view().is_empty());
    }

    #[test]
    fn test_unknown_method_returns_error() {
        let mut plugin = DbRouterPlugin;
        let result = plugin.handle_call("nonexistent", json!({}));
        assert!(result.is_err());
    }

    #[test]
    fn test_match_rule_prefix() {
        let rule = make_rule("ORD", 0);
        assert!(match_rule("ORD2024001", &rule));
        assert!(!match_rule("INV2024001", &rule));
    }

    #[test]
    fn test_match_rule_length() {
        let rule = make_rule("", 10);
        assert!(match_rule("1234567890", &rule));
        assert!(!match_rule("12345", &rule));
    }

    #[test]
    fn test_match_rule_multi_prefix() {
        let rule = make_rule("ORD,INV", 0);
        assert!(match_rule("ORD001", &rule));
        assert!(match_rule("INV001", &rule));
        assert!(!match_rule("PAY001", &rule));
    }

    #[test]
    fn test_match_rule_prefix_and_length() {
        let rule = make_rule("ORD", 10);
        assert!(match_rule("ORD1234567", &rule));
        assert!(!match_rule("ORD123", &rule));
        assert!(!match_rule("INV1234567", &rule));
    }
    #[test]
    fn test_hash_code_java_compatible() {
        // 复现 Java Math.abs(account_no.hashCode()) % 100 的分库路由场景。
        // Java String.hashCode() 返回 int（32 位有符号，乘 31 累加，溢出截断），
        // 对 "ECCC8E65524D2487E043650A1803172F" 算得 1974971894 → abs % 100 = 94。
        // 旧实现误用 i64 不溢出，结果为 86，导致路由到错误分库。
        let mut rule = make_rule("", 0);
        rule.route_script =
            "let database = (abs(hash_code(code)) % 100).to_string(); let table_suffix = \"\";"
                .to_string();
        let (database, _) =
            crate::engine::execute_script("ECCC8E65524D2487E043650A1803172F", &rule).unwrap();
        assert_eq!(database, "94");
    }

    #[test]
    fn test_md5_matches_java_md5hex() {
        // Java DigestUtils.md5Hex("abc") = 900150983cd24fb0d6963f7d28e17f72（小写 32 位）
        let mut rule = make_rule("", 0);
        rule.route_script = r#"let database = md5(code); let table_suffix = "";"#.to_string();
        let (db, _) = crate::engine::execute_script("abc", &rule).unwrap();
        assert_eq!(db, "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn test_md5_then_bkdr_sharding_for_chance_detail() {
        // online_game_chance_detail 分表场景：编号先 md5(小写hex) 再走与
        // 记录组相同的 bkdr_hash % 100 分表逻辑
        let mut rule = make_rule("", 0);
        rule.route_script = r#"
            let sharding = bkdr_hash(md5(code)) % 100;
            let database = "hrms_game";
            let table_suffix = "_" + sharding.to_string();
        "#
        .to_string();
        let (db, suffix) = crate::engine::execute_script("1234567890", &rule).unwrap();
        assert_eq!(db, "hrms_game");

        // Rust 侧镜像计算：md5 hex → bkdr(UTF-16 码元, seed=131, i32 溢出截断) & 0x7FFFFFFF → % 100
        use md5::Digest;
        let digest = md5::Md5::digest(b"1234567890");
        let hex: String = digest.iter().map(|b| format!("{:02x}", b)).collect();
        let mut h: i32 = 0;
        for c in hex.encode_utf16() {
            h = h.wrapping_mul(131).wrapping_add(c as i32);
        }
        let expected = format!("_{}", (h & 0x7FFFFFFF) % 100);
        assert_eq!(suffix, expected, "md5 后分表应与镜像计算一致");
    }

    // ── 临时：与 Java/Hutool 参考实现逐值比对（验证后删除）──

    fn ref_fnv32(s: &str) -> i32 {
        let p: i32 = 16777619;
        let mut hash: i32 = 2166136261_u32 as i32;
        for c in s.encode_utf16() {
            hash = (hash ^ c as i32).wrapping_mul(p);
        }
        hash = hash.wrapping_add(hash << 13);
        hash ^= hash >> 7;
        hash = hash.wrapping_add(hash << 3);
        hash ^= hash >> 17;
        hash = hash.wrapping_add(hash << 5);
        // Java Math.abs：Integer.MIN_VALUE 回绕仍为负
        hash.wrapping_abs()
    }

    fn ref_consistent_hash(replicas: usize, nodes: &[i64], key: &str) -> i64 {
        let mut circle: std::collections::BTreeMap<i32, i64> = std::collections::BTreeMap::new();
        for &n in nodes {
            for i in 0..replicas {
                circle.insert(ref_fnv32(&format!("{n}{i}")), n);
            }
        }
        let h = ref_fnv32(key);
        circle
            .range(h..)
            .next()
            .or_else(|| circle.first_key_value())
            .map(|(_, &n)| n)
            .unwrap_or(-1)
    }

    fn ref_bkdr(s: &str) -> i32 {
        let mut hash: i32 = 0;
        for c in s.encode_utf16() {
            hash = hash.wrapping_mul(131).wrapping_add(c as i32);
        }
        hash & 0x7FFFFFFF
    }

    fn ref_java_hash(s: &str) -> i32 {
        let mut h: i32 = 0;
        for c in s.encode_utf16() {
            h = h.wrapping_mul(31).wrapping_add(c as i32);
        }
        h
    }

    fn ref_floormod(v: i32, m: i32) -> i32 {
        ((v % m) + m) % m
    }

    fn rule_with(script: &str) -> RouteRule {
        RouteRule {
            id: "t".to_string(),
            name: "t".to_string(),
            description: String::new(),
            code_length: 0,
            code_prefix: String::new(),
            route_script: script.to_string(),
            tables: Vec::new(),
        }
    }

    #[test]
    fn java_aligned_consistent_hash_matches_hutool() {
        let codes = [
            "A1234567",
            "ECCC8E65524D2487E043650A1803172F",
            "u_0001",
            "zj_2024_account_0001",
        ];
        for nodes_max in [9usize, 99usize] {
            let nodes: Vec<i64> = (0..=nodes_max).map(|i| i as i64).collect();
            let nodes_literal = format!(
                "[{}]",
                (0..=nodes_max)
                    .map(|i| i.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            );
            let script = format!(
                "let nodes = {nodes_literal};\nlet sharding = consistent_hash(32, nodes, code);\nlet database = \"hrms_prize\";\nlet table_suffix = \"_\" + sharding.to_string();"
            );
            let rule = rule_with(&script);
            for code in codes {
                let (db, suffix) = engine::execute_script(code, &rule).unwrap();
                let expect = ref_consistent_hash(32, &nodes, code);
                assert_eq!(suffix, format!("_{expect}"), "code={code}");
                assert_eq!(db, "hrms_prize");
            }
        }
    }

    #[test]
    fn java_aligned_bkdr_mod_matches_hutool() {
        let codes = ["user0001", "account-XYZ-9527", "A1B2C3"];
        for (script, m) in [
            (
                "let sharding = bkdr_hash(code) % 10;\nlet database = \"hrms_game\";\nlet table_suffix = \"_\" + sharding.to_string();",
                10i64,
            ),
            (
                "let sharding = bkdr_hash(code) % 100;\nlet database = \"hrms_game\";\nlet table_suffix = \"_\" + sharding.to_string();",
                100,
            ),
        ] {
            let rule = rule_with(script);
            for code in codes {
                let (_, suffix) = engine::execute_script(code, &rule).unwrap();
                let expect = (ref_bkdr(code) as i64) % m;
                assert_eq!(suffix, format!("_{expect}"), "code={code}");
            }
        }
    }

    #[test]
    fn java_aligned_pk_user_floormod_matches_java() {
        let mut neg = String::new();
        for i in 0..10000 {
            let c = format!("neg{i}");
            if ref_java_hash(&c) < 0 {
                neg = c;
                break;
            }
        }
        assert!(!neg.is_empty(), "未找到负 hash 样本");
        let script = "let h = hash_code(code) % 10;\nif h < 0 { h += 10; }\nlet database = \"hrms_game\";\nlet table_suffix = \"_\" + h.to_string();";
        let rule = rule_with(script);
        for code in ["roomA", "roomB123", neg.as_str()] {
            let (_, suffix) = engine::execute_script(code, &rule).unwrap();
            let expect = ref_floormod(ref_java_hash(code), 10);
            assert_eq!(suffix, format!("_{expect}"), "code={code}");
        }
    }

    #[test]
    fn java_aligned_substring_strip_suffix() {
        // 32位标准id：5端口+2biz+8日期+2extend+15自增
        let sid = format!(
            "{}{}{}{}{}",
            "12345", "01", "20240101", "08", "000000000000001"
        );
        assert_eq!(sid.len(), 32);
        let rule6 = rule_with(
            "let database = \"hrms_game\";\nlet table_suffix = \"_\" + to_int(code.substring(15, 17)).to_string();",
        );
        let (_, s) = engine::execute_script(&sid, &rule6).unwrap();
        assert_eq!(s, "_8");

        // 36位member_no：20体系号+"10"+2路由+12自增
        let mno = format!("{}{}{}{}", "X".repeat(20), "10", "07", "123456789012");
        assert_eq!(mno.len(), 36);
        let rule7 = rule_with(
            "let database = \"hrms_member\";\nlet table_suffix = \"_\" + to_int(code.substring(22, 24)).to_string();",
        );
        let (_, s) = engine::execute_script(&mno, &rule7).unwrap();
        assert_eq!(s, "_7");
    }

    /// S3 派奖抽奖：环按物理表名 `prize_lottery_record{n}-VN{v}`（n∈0..99，v∈0..2）构建，
    /// 哈希 fnv+雪崩+abs，tailMap 顺时针，回绕 firstKey；返回剥掉 "-VN*" 后的表序号。
    fn ref_prize_lottery(key: &str) -> i64 {
        let mut circle: std::collections::BTreeMap<i32, i64> = std::collections::BTreeMap::new();
        for n in 0..100i64 {
            for v in 0..3 {
                let name = format!("prize_lottery_record{n}-VN{v}");
                circle.insert(ref_fnv32(&name), n);
            }
        }
        let h = ref_fnv32(key);
        circle
            .range(h..)
            .next()
            .or_else(|| circle.first_key_value())
            .map(|(_, &n)| n)
            .unwrap_or(-1)
    }

    #[test]
    fn java_aligned_prize_lottery_record_ex_hash() {
        let nodes_literal = format!(
            "[{}]",
            (0..100)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        let script = format!(
            "let nodes = {nodes_literal};\nlet n = consistent_hash_ex(3, \"prize_lottery_record{{i}}-VN{{v}}\", nodes, code);\nlet database = \"hrms_prize\";\nlet table_suffix = n.to_string();"
        );
        let rule = rule_with(&script);
        for code in ["A1234567", "ECCC8E65524D2487E043650A1803172F", "user_9527"] {
            let (db, suffix) = engine::execute_script(code, &rule).unwrap();
            assert_eq!(suffix, ref_prize_lottery(code).to_string(), "code={code}");
            assert_eq!(db, "hrms_prize");
        }
    }

    /// S4 协议中心：Hutool ConsistentHash<String>(64, 实际表名)，
    /// vnode 键 = "{表名}{副本}"（表名 agreement_customer_record_{n}，v∈0..63）。
    fn ref_agreement_customer(key: &str) -> String {
        let mut circle: std::collections::BTreeMap<i32, String> = std::collections::BTreeMap::new();
        for n in 0..128i64 {
            let node = format!("agreement_customer_record_{n}");
            for v in 0..64 {
                circle.insert(ref_fnv32(&format!("{node}{v}")), node.clone());
            }
        }
        let h = ref_fnv32(key);
        circle
            .range(h..)
            .next()
            .or_else(|| circle.first_key_value())
            .map(|(_, n)| n.clone())
            .unwrap()
    }

    #[test]
    fn java_aligned_agreement_customer_record_ex_hash() {
        let nodes_literal = format!(
            "[{}]",
            (0..128)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        let script = format!(
            "let nodes = {nodes_literal};\nlet n = consistent_hash_ex(64, \"agreement_customer_record_{{i}}{{v}}\", nodes, code);\nlet database = \"hrms_protocol\";\nlet table_suffix = \"_\" + n.to_string();"
        );
        let rule = rule_with(&script);
        for code in ["A1234567", "ECCC8E65524D2487E043650A1803172F", "acc_0001"] {
            let (db, suffix) = engine::execute_script(code, &rule).unwrap();
            let expect = ref_agreement_customer(code);
            assert_eq!(
                format!("agreement_customer_record{}", suffix),
                expect,
                "code={code}"
            );
            assert_eq!(db, "hrms_protocol");
        }
    }

    /// 数字语义对齐：Java 按 charAt（UTF-16 码元）运算，非 ASCII 字符串必须与按字节区分；
    /// Math.abs(Integer.MIN_VALUE) 回绕语义不得 panic。
    #[test]
    fn java_aligned_utf16_char_semantics() {
        let cn = "测试账户01";
        // 按字节计算（旧的错误语义）
        let bytes_hash = {
            let mut h: i32 = 0;
            for &b in cn.as_bytes() {
                h = h.wrapping_mul(31).wrapping_add(b as i32);
            }
            h
        };
        assert_ne!(ref_java_hash(cn), bytes_hash, "UTF-16 码元语义未生效");

        let script = "let database = hash_code(code).to_string();\nlet table_suffix = \"\";";
        let rule = rule_with(script);
        let (db, _) = engine::execute_script(cn, &rule).unwrap();
        assert_eq!(db, ref_java_hash(cn).to_string());
    }
}
