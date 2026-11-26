//! 架构约束：crate 之间的依赖方向（docs/05 §1）。
//!
//! 外层依赖内层，内层不知道外层：domain 不依赖任何 crate；app 只依赖 domain；
//! 适配器（store、ml、jobs、export）实现 app 的端口；api 只看到 app 与 query；runtime 是组装根。
//! 只检查正常依赖（含按平台的依赖），dev-dependencies 不受限制（测试可以组装具体实现）。
//! 新增 crate 时必须在 `ALLOWED` 中登记它允许的依赖。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const ALLOWED: &[(&str, &[&str])] = &[
    ("descrit-domain", &[]),
    ("descrit-app", &["descrit-domain"]),
    ("descrit-query", &["descrit-domain"]),
    ("descrit-store", &["descrit-app", "descrit-domain"]),
    ("descrit-ml", &["descrit-app", "descrit-domain"]),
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
            "descrit-ml",
            "descrit-query",
            "descrit-store",
        ],
    ),
    ("descrit-server", &["descrit-api", "descrit-runtime"]),
];

fn internal_deps(table: &toml::Table) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut collect = |deps: Option<&toml::Value>| {
        if let Some(deps) = deps.and_then(toml::Value::as_table) {
            out.extend(deps.keys().filter(|k| k.starts_with("descrit-")).cloned());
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

#[test]
fn crate_dependencies_point_inward() {
    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let allowed: BTreeMap<&str, BTreeSet<&str>> = ALLOWED
        .iter()
        .map(|(name, deps)| (*name, deps.iter().copied().collect()))
        .collect();

    let mut seen = BTreeSet::new();
    let mut violations = Vec::new();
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
