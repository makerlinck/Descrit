//! 架构约束：crate 之间的依赖方向（docs/05 §1）。
//!
//! 外层依赖内层，内层不知道外层：domain 不依赖任何 crate；app 只依赖 domain；
//! 适配器（store、ml、llm、jobs、export）实现 app 的端口；api 只看到 app 与 query；runtime 是组装根。
//! 基础库（net）不依赖任何内部 crate，由适配器与组装根使用。
//! 只检查正常依赖（含按平台的依赖），dev-dependencies 不受限制（测试可以组装具体实现）。
//! 新增 crate 时必须在 `ALLOWED` 中登记它允许的依赖。
//!
//! 出站 HTTP 只经 descrit-net（出站防护、代理与 TLS 的规则都在那里）：只有它的正常依赖可以有 reqwest。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const ALLOWED: &[(&str, &[&str])] = &[
    ("descrit-domain", &[]),
    ("descrit-net", &[]),
    ("descrit-app", &["descrit-domain"]),
    ("descrit-query", &["descrit-domain"]),
    ("descrit-store", &["descrit-app", "descrit-domain"]),
    (
        "descrit-ml",
        &["descrit-app", "descrit-domain", "descrit-net"],
    ),
    (
        "descrit-llm",
        &["descrit-app", "descrit-domain", "descrit-net"],
    ),
    ("descrit-jobs", &["descrit-app", "descrit-domain"]),
    ("descrit-export", &["descrit-app", "descrit-domain"]),
    (
        "descrit-api",
        &["descrit-app", "descrit-query", "descrit-domain"],
    ),
    (
        "descrit-runtime",
        &[
            "descrit-app",
            "descrit-domain",
            "descrit-export",
            "descrit-jobs",
            "descrit-llm",
            "descrit-ml",
            "descrit-net",
            "descrit-query",
            "descrit-store",
        ],
    ),
    ("descrit-server", &["descrit-api", "descrit-runtime"]),
];

/// 正常依赖（含按平台的依赖）的名称。
fn normal_deps(table: &toml::Table) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut collect = |deps: Option<&toml::Value>| {
        if let Some(deps) = deps.and_then(toml::Value::as_table) {
            out.extend(deps.keys().cloned());
        }
    };
    collect(table.get("dependencies"));
    if let Some(targets) = table.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            collect(target.get("dependencies"));
        }
    }
    out
}

fn internal_deps(table: &toml::Table) -> BTreeSet<String> {
    normal_deps(table)
        .into_iter()
        .filter(|k| k.starts_with("descrit-"))
        .collect()
}

/// 每个 crate 的 Cargo.toml（包名, 内容）。
fn manifests() -> Vec<(String, toml::Table)> {
    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&crates_dir).expect("读取 crates 目录") {
        let manifest = entry.expect("目录项").path().join("Cargo.toml");
        if !manifest.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&manifest).expect("读取 Cargo.toml");
        let table: toml::Table = text.parse().expect("解析 Cargo.toml");
        let name = table["package"]["name"]
            .as_str()
            .expect("package.name")
            .to_owned();
        out.push((name, table));
    }
    out
}

#[test]
fn only_descrit_net_depends_on_reqwest() {
    let offenders: Vec<String> = manifests()
        .into_iter()
        .filter(|(name, table)| name != "descrit-net" && normal_deps(table).contains("reqwest"))
        .map(|(name, _)| name)
        .collect();
    assert!(
        offenders.is_empty(),
        "出站 HTTP 只经 descrit-net，这些 crate 的正常依赖中有 reqwest：{offenders:?}"
    );
}

#[test]
fn crate_dependencies_point_inward() {
    let allowed: BTreeMap<&str, BTreeSet<&str>> = ALLOWED
        .iter()
        .map(|(name, deps)| (*name, deps.iter().copied().collect()))
        .collect();

    let mut seen = BTreeSet::new();
    let mut violations = Vec::new();
    for (name, table) in manifests() {
        let Some(permitted) = allowed.get(name.as_str()) else {
            violations.push(format!("{name}：未在 ALLOWED 中登记"));
            continue;
        };
        for dep in internal_deps(&table) {
            if !permitted.contains(dep.as_str()) {
                violations.push(format!("{name} 不得依赖 {dep}"));
            }
        }
        seen.insert(name);
    }
    for name in allowed.keys() {
        if !seen.contains(*name) {
            violations.push(format!("{name}：已登记但 crates/ 中不存在"));
        }
    }
    assert!(
        violations.is_empty(),
        "违反依赖方向：\n{}",
        violations.join("\n")
    );
}
