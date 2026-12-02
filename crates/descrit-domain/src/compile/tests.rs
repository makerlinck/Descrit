//! 编译管线的表驱动测试。

#![allow(clippy::type_complexity)] // 表驱动测试的用例元组

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::*;
use crate::{BaselineItem, EquivalenceGroupId, ItemLabel, Rating, TermId};

fn asset() -> AssetId {
    AssetId::parse(&"ab".repeat(32)).unwrap()
}

fn entity(n: u128) -> EntityId {
    EntityId(ulid::Ulid(n))
}

fn group(n: u128) -> EquivalenceGroupId {
    EquivalenceGroupId(ulid::Ulid(n))
}

/// 测试用词表：
/// - 1 `1girl`（general）、2 `long_hair`、3 `very_long_hair`（蕴含 long_hair）、4 `silver_hair`、
///   5 `alice`（character，实体 A 的身份词条）、6 `bob`（character，实体 B 的身份词条）、7 `blue_eyes`、
///   8 `signature`（meta）、9 `artist_x`（artist）、10 `smile`、11 `old_smile`（弃用，替代为 smile）、
///   12 `^_^`（verbatim）、13 `long hair`（与 long_hair 等价，组 G1）、14 `kept_(tag)`、15 `cosplay_wig`（与
///   silver_hair 等价，组 G2）、16 `absurdres`（meta）；
/// - 实体 A 的固有属性：silver_hair（所以 cosplay_wig 按等价类也算）、blue_eyes；实体 B：long_hair；
/// - 命名基准：组 G1 中参考词库的成员名 `long-hair`。
fn rows() -> VocabularyRows {
    let t = |id: i64, name: &str, category| TermRow {
        id: TermId(id),
        name: name.into(),
        category,
        verbatim: false,
        deprecated: false,
        replaced_by: None,
        entity: None,
    };
    use TermCategory::*;
    let mut terms = vec![
        t(1, "1girl", General),
        t(2, "long_hair", General),
        t(3, "very_long_hair", General),
        t(4, "silver_hair", General),
        t(5, "alice", Character),
        t(6, "bob", Character),
        t(7, "blue_eyes", General),
        t(8, "signature", Meta),
        t(9, "artist_x", Artist),
        t(10, "smile", General),
        t(11, "old_smile", General),
        t(12, "^_^", General),
        t(13, "long hair", General),
        t(14, "kept_(tag)", General),
        t(15, "cosplay_wig", General),
        t(16, "absurdres", Meta),
    ];
    terms[4].entity = Some(entity(0xA));
    terms[5].entity = Some(entity(0xB));
    terms[10].deprecated = true;
    terms[10].replaced_by = Some(TermId(10));
    terms[11].verbatim = true;
    VocabularyRows {
        terms,
        implications: vec![(TermId(3), TermId(2))],
        groups: vec![
            (group(1), TermId(2)),
            (group(1), TermId(13)),
            (group(2), TermId(4)),
            (group(2), TermId(15)),
        ],
        vocabulary_names: vec![(group(1), "long-hair".into())],
        intrinsics: vec![
            (entity(0xA), TermId(4)),
            (entity(0xA), TermId(7)),
            (entity(0xB), TermId(2)),
        ],
    }
}

fn table() -> FactTable {
    FactTable::build(rows())
}

fn content(tags: &[&str]) -> BaselineContent {
    BaselineContent {
        tags: tags.iter().map(|s| s.to_string()).collect(),
        nl: None,
        nl_links: Vec::new(),
        rating: Some(Rating::General),
        items: Vec::new(),
    }
}

fn config(v: Value) -> ProfileConfig {
    let mut base = json!({
        "schema": "descrit.profile.v1",
        "admission": {"review_states": ["sampled", "verified"], "require": ["tags"]},
        "render": {"format": "tags"},
    });
    for (k, val) in v.as_object().unwrap() {
        base[k] = val.clone();
    }
    ProfileConfig::parse(&base).unwrap_or_else(|e| panic!("{e}: {base}"))
}

struct Case {
    config: ProfileConfig,
    facts: FactTable,
    bindings: Bindings,
    rule_classes: BTreeMap<String, Option<String>>,
    seed: Option<String>,
}

impl Case {
    fn new(v: Value) -> Self {
        let config = config(v);
        // 命名基准的成员名只在配置有命名基准时读取（app 同样如此）
        let mut r = rows();
        if config.render.target_vocabulary.is_none() {
            r.vocabulary_names.clear();
        }
        let facts = FactTable::build(r);
        // 规则中的名称按词条名解析（别名的解析在 app 中，经存储端口；这里直接给出类）
        let vocabulary = rows();
        let names: BTreeMap<&str, i64> = vocabulary
            .terms
            .iter()
            .map(|t| (t.name.as_str(), t.id.0))
            .collect();
        let rule_classes = config
            .rule_term_names()
            .into_iter()
            .map(|n| {
                let class = names
                    .get(n.as_str())
                    .and_then(|id| facts.class_of(TermId(*id)))
                    .map(str::to_string);
                (n, class)
            })
            .collect();
        Self {
            config,
            facts,
            bindings: Bindings::new(),
            rule_classes,
            seed: None,
        }
    }

    fn bind(mut self, k: &str, v: &str) -> Self {
        self.bindings.insert(k.into(), v.into());
        self
    }

    fn seed(mut self, s: &str) -> Self {
        self.seed = Some(s.into());
        self
    }

    fn run_with(&self, state: ReviewState, c: &BaselineContent) -> Compiled {
        let ctx = RunContext {
            config: &self.config,
            bindings: &self.bindings,
            rule_classes: &self.rule_classes,
            seed: self.seed.as_deref(),
        };
        let a = asset();
        compile(
            &ctx,
            &Subject {
                asset_id: &a,
                review_state: state,
                content: c,
            },
            &self.facts,
        )
        .unwrap()
    }

    fn run(&self, tags: &[&str]) -> Compiled {
        self.run_with(ReviewState::Verified, &content(tags))
    }

    fn text(&self, tags: &[&str]) -> Option<String> {
        self.run(tags).text
    }

    fn expand(&self, c: &BaselineContent, out: &Compiled) -> CompileTrace {
        out.trace
            .expand(c, 3, ReviewState::Verified, &self.config, out.text.clone())
    }
}

// ---------- 配置 ----------

/// 每类不合法的配置给出指向出错字段的 pointer（含 M3 子集外的取值与参数位置）。
#[test]
fn config_errors_point_at_the_field() {
    let base = || {
        json!({
            "schema": "descrit.profile.v1",
            "params": {"trigger": {"type": "string"}, "entity": {"type": "entity", "required": true}},
            "admission": {"review_states": ["verified"]},
            "render": {"format": "tags"},
        })
    };
    let cases: Vec<(&str, Box<dyn Fn(&mut Value)>, &str)> = vec![
        ("not an object", Box::new(|v| *v = json!([])), ""),
        (
            "schema",
            Box::new(|v| v["schema"] = json!("descrit.profile.v2")),
            "/schema",
        ),
        (
            "missing admission",
            Box::new(|v| {
                v.as_object_mut().unwrap().remove("admission");
            }),
            "/admission",
        ),
        (
            "unknown top-level field",
            Box::new(|v| v["nl_deletion"] = json!({})),
            "/nl_deletion",
        ),
        (
            "translation",
            Box::new(|v| v["translation"] = json!(null)),
            "/translation",
        ),
        ("checks", Box::new(|v| v["checks"] = json!({})), "/checks"),
        (
            "nl format",
            Box::new(|v| v["render"]["format"] = json!("nl")),
            "/render/format",
        ),
        (
            "json shape",
            Box::new(|v| v["render"]["json_shape"] = json!("moss.v1")),
            "/render/json_shape",
        ),
        (
            "template",
            Box::new(|v| v["render"]["template"] = json!("{tags}")),
            "/render/template",
        ),
        (
            "authority",
            Box::new(|v| v["authority"] = json!("tags")),
            "/authority",
        ),
        (
            "plugin rule",
            Box::new(|v| v["delete"] = json!([{"type": "plugin", "plugin": "x", "rule": "y"}])),
            "/delete/0/type",
        ),
        (
            "bucket insert",
            Box::new(
                |v| v["insert"] = json!([{"type": "bucket", "field": "measurement:x", "buckets": [], "position": "head"}]),
            ),
            "/insert/0/type",
        ),
        (
            "empty review_states",
            Box::new(|v| v["admission"]["review_states"] = json!([])),
            "/admission/review_states",
        ),
        (
            "duplicate review state",
            Box::new(|v| v["admission"]["review_states"] = json!(["draft", "draft"])),
            "/admission/review_states/1",
        ),
        (
            "bad rating",
            Box::new(|v| v["admission"]["ratings"] = json!(["safe"])),
            "/admission/ratings/0",
        ),
        (
            "empty ratings",
            Box::new(|v| v["admission"]["ratings"] = json!([])),
            "/admission/ratings",
        ),
        (
            "bad require",
            Box::new(|v| v["admission"]["require"] = json!(["metrics"])),
            "/admission/require/0",
        ),
        (
            "min_review_state",
            Box::new(|v| v["admission"]["min_review_state"] = json!("sampled")),
            "/admission/min_review_state",
        ),
        (
            "bad param name",
            Box::new(|v| v["params"]["Trigger"] = json!({"type": "string"})),
            "/params/Trigger",
        ),
        (
            "bad param type",
            Box::new(|v| v["params"]["x"] = json!({"type": "number"})),
            "/params/x/type",
        ),
        (
            "undeclared param in tokens",
            Box::new(|v| {
                v["insert"] =
                    json!([{"type": "constant", "tokens": ["${who}"], "position": "head"}])
            }),
            "/insert/0/tokens/0",
        ),
        (
            "entity param in tokens",
            Box::new(|v| {
                v["insert"] =
                    json!([{"type": "constant", "tokens": ["a", "${entity}"], "position": "head"}])
            }),
            "/insert/0/tokens/1",
        ),
        (
            "string param in entities",
            Box::new(|v| {
                v["delete"] = json!([{"type": "entity_intrinsics", "entities": ["${trigger}"]}])
            }),
            "/delete/0/entities/0",
        ),
        (
            "partial placeholder",
            Box::new(|v| {
                v["insert"] =
                    json!([{"type": "constant", "tokens": ["x_${trigger}"], "position": "tail"}])
            }),
            "/insert/0/tokens/0",
        ),
        (
            "placeholder in terms",
            Box::new(
                |v| v["delete"] = json!([{"type": "category", "categories": ["meta"]}, {"type": "terms", "terms": ["${trigger}"]}]),
            ),
            "/delete/1/terms/0",
        ),
        (
            "placeholder in map",
            Box::new(
                |v| v["insert"] = json!([{"type": "map", "field": "rating", "map": {"general": "${trigger}"}, "position": "tail"}]),
            ),
            "/insert/0/map/general",
        ),
        (
            "placeholder in separator",
            Box::new(|v| v["render"]["separator"] = json!("${trigger}")),
            "/render/separator",
        ),
        (
            "placeholder in seed",
            Box::new(|v| v["render"]["shuffle_seed"] = json!("${trigger}")),
            "/render/shuffle_seed",
        ),
        (
            "entity not a ulid",
            Box::new(|v| {
                v["delete"] = json!([{"type": "entity_intrinsics", "entities": ["alice"]}])
            }),
            "/delete/0/entities/0",
        ),
        (
            "entities string",
            Box::new(|v| v["delete"] = json!([{"type": "entity_intrinsics", "entities": "all"}])),
            "/delete/0/entities",
        ),
        (
            "too many entities",
            Box::new(
                |v| v["delete"] = json!([{"type": "entity_intrinsics", "entities": (0..51).map(|i| format!("01ARZ3NDEKTSV4RRFFQ69G5F{:02}", i % 10 + 10)).collect::<Vec<_>>()}]),
            ),
            "/delete/0/entities",
        ),
        (
            "comma in term",
            Box::new(|v| v["delete"] = json!([{"type": "terms", "terms": ["a,b"]}])),
            "/delete/0/terms/0",
        ),
        (
            "duplicate term after trim",
            Box::new(|v| v["delete"] = json!([{"type": "terms", "terms": ["a", " a "]}])),
            "/delete/0/terms/1",
        ),
        (
            "empty categories",
            Box::new(|v| v["delete"] = json!([{"type": "category", "categories": []}])),
            "/delete/0/categories",
        ),
        (
            "unknown rule field",
            Box::new(|v| {
                v["delete"] = json!([{"type": "category", "categories": ["meta"], "nl": true}])
            }),
            "/delete/0/nl",
        ),
        (
            "bad label",
            Box::new(|v| v["delete"] = json!([{"type": "item_labels", "labels": ["logo"]}])),
            "/delete/0/labels/0",
        ),
        (
            "label too long",
            Box::new(|v| {
                v["delete"] =
                    json!([{"type": "category", "categories": ["meta"], "label": "x".repeat(121)}])
            }),
            "/delete/0/label",
        ),
        (
            "control char in token",
            Box::new(|v| {
                v["insert"] = json!([{"type": "constant", "tokens": ["a\nb"], "position": "head"}])
            }),
            "/insert/0/tokens/0",
        ),
        (
            "empty token",
            Box::new(|v| {
                v["insert"] = json!([{"type": "constant", "tokens": [""], "position": "head"}])
            }),
            "/insert/0/tokens/0",
        ),
        (
            "bad position",
            Box::new(|v| {
                v["insert"] = json!([{"type": "constant", "tokens": ["a"], "position": "middle"}])
            }),
            "/insert/0/position",
        ),
        (
            "map field",
            Box::new(
                |v| v["insert"] = json!([{"type": "map", "field": "measurement:aesthetic", "map": {"general": "x"}, "position": "head"}]),
            ),
            "/insert/0/field",
        ),
        (
            "empty map",
            Box::new(|v| {
                v["insert"] =
                    json!([{"type": "map", "field": "rating", "map": {}, "position": "head"}])
            }),
            "/insert/0/map",
        ),
        (
            "map key",
            Box::new(
                |v| v["insert"] = json!([{"type": "map", "field": "rating", "map": {"safe": "x"}, "position": "head"}]),
            ),
            "/insert/0/map/safe",
        ),
        (
            "vocabulary id",
            Box::new(|v| v["render"]["target_vocabulary"] = json!("danbooru")),
            "/render/target_vocabulary",
        ),
        (
            "tag order",
            Box::new(|v| v["render"]["tag_order"] = json!("random")),
            "/render/tag_order",
        ),
        (
            "separator length",
            Box::new(|v| v["render"]["separator"] = json!("")),
            "/render/separator",
        ),
        (
            "seed length",
            Box::new(|v| v["render"]["shuffle_seed"] = json!("s".repeat(65))),
            "/render/shuffle_seed",
        ),
        (
            "bool type",
            Box::new(|v| v["render"]["escape_parens"] = json!("yes")),
            "/render/escape_parens",
        ),
        (
            "too many rules",
            Box::new(|v| {
                v["delete"] = Value::Array(vec![
                    json!({"type": "category", "categories": ["meta"]});
                    101
                ])
            }),
            "/delete",
        ),
    ];
    for (what, edit, pointer) in cases {
        let mut v = base();
        edit(&mut v);
        let e = ProfileConfig::parse(&v).expect_err(what);
        assert_eq!(e.pointer, pointer, "{what}: {e}");
    }
}

/// 规范形式补全默认值、集合按固定顺序排列；再解析得到同一份配置；两份预设原样通过校验。
#[test]
fn normalized_form_and_presets() {
    let c = config(json!({
        "admission": {"review_states": ["verified", "empty", "draft"], "ratings": ["explicit", "general"], "require": ["items", "tags"]},
        "delete": [{"type": "terms", "terms": [" long_hair "]}, {"type": "category", "categories": ["meta", "artist"], "enabled": false, "label": "去掉画师"}],
        "insert": [{"type": "map", "field": "rating", "map": {"general": "rating_safe"}, "position": "tail"}],
    }));
    let v = c.to_value();
    assert_eq!(
        v,
        json!({
            "schema": "descrit.profile.v1",
            "params": {},
            "admission": {"review_states": ["empty", "draft", "verified"], "ratings": ["general", "explicit"], "require": ["tags", "items"]},
            "delete": [
                {"type": "terms", "terms": ["long_hair"], "expand_implied": true, "enabled": true, "label": null},
                {"type": "category", "categories": ["artist", "meta"], "enabled": false, "label": "去掉画师"},
            ],
            "insert": [{"type": "map", "field": "rating", "map": {"general": "rating_safe"}, "position": "tail", "enabled": true, "label": null}],
            "render": {"format": "tags", "target_vocabulary": null, "tag_order": "baseline", "shuffle_seed": null,
                       "underscore": "keep", "escape_parens": false, "separator": ", "},
        })
    );
    assert_eq!(ProfileConfig::parse(&v).unwrap(), c);
    let presets = profile_presets();
    assert_eq!(
        presets.iter().map(|p| p.preset_id).collect::<Vec<_>>(),
        ["booru_tags", "character_lora"]
    );
    for p in presets {
        let v = p.config.to_value();
        assert_eq!(
            ProfileConfig::parse(&v).unwrap(),
            p.config,
            "{}",
            p.preset_id
        );
    }
    let lora = &profile_presets()[1].config.to_value();
    assert_eq!(
        lora["params"]["trigger"],
        json!({"type": "string", "required": false, "description": null})
    );
    assert_eq!(lora["delete"][0]["entities"], json!(["${entity}"]));
    assert_eq!(lora["insert"][0]["tokens"], json!(["${trigger}"]));
    assert_eq!(lora["render"]["underscore"], json!("space"));
}

/// 绑定的格式与目标的问题（缺参数、类型不符、实体不存在、参考词库不存在）。
#[test]
fn bindings_and_target_problems() {
    let c = config(json!({
        "params": {"trigger": {"type": "string", "required": true}, "who": {"type": "entity", "required": true},
                   "extra": {"type": "entity"}, "note": {"type": "string"}},
        "delete": [{"type": "entity_intrinsics", "entities": ["${who}", "${extra}", "01ARZ3NDEKTSV4RRFFQ69G5FAV"]}],
        "render": {"format": "tags", "target_vocabulary": "01ARZ3NDEKTSV4RRFFQ69G5FAW"},
    }));
    let b = |pairs: &[(&str, &str)]| -> Bindings {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    let ok = "01ARZ3NDEKTSV4RRFFQ69G5FA0";
    assert!(validate_bindings(&c, &b(&[("trigger", "t"), ("who", ok)])).is_ok());
    assert_eq!(
        validate_bindings(&c, &b(&[("nope", "x")]))
            .unwrap_err()
            .pointer,
        "/bindings/nope"
    );
    assert_eq!(
        validate_bindings(&c, &b(&[("who", "alice")]))
            .unwrap_err()
            .pointer,
        "/bindings/who"
    );
    assert_eq!(
        validate_bindings(&c, &b(&[("Bad", "x")]))
            .unwrap_err()
            .pointer,
        "/bindings/Bad"
    );
    // 字符串参数的值不能含控制字符（会原样插入 caption）
    for bad in ["a\nb", "tab\there", "\u{7f}", "nul\0"] {
        assert_eq!(
            validate_bindings(&c, &b(&[("trigger", bad), ("who", ok)]))
                .unwrap_err()
                .pointer,
            "/bindings/trigger",
            "{bad:?}"
        );
    }
    assert!(validate_bindings(&c, &b(&[("trigger", "alice v1 · 雨"), ("who", ok)])).is_ok());
    assert_eq!(
        effective_bindings(&c, &b(&[("trigger", "t"), ("gone", "x")])),
        b(&[("trigger", "t")])
    );
    let exists = |known: &'static [&'static str]| {
        move |id: EntityId| known.contains(&id.to_string().as_str())
    };
    let kinds =
        |p: Vec<TargetProblem>| -> Vec<(TargetProblemKind, Option<String>, Option<String>)> {
            p.into_iter()
                .map(|p| {
                    (
                        p.kind,
                        p.param,
                        p.entity_id
                            .map(|e| e.to_string())
                            .or(p.vocabulary_id.map(|v| v.to_string())),
                    )
                })
                .collect()
        };
    use TargetProblemKind::*;
    assert_eq!(
        kinds(target_problems(
            &c,
            &b(&[("trigger", ""), ("extra", "not-a-ulid")]),
            &mut exists(&[]),
            &mut |_| false
        )),
        vec![
            (InvalidBinding, Some("extra".into()), None),
            (MissingParam, Some("trigger".into()), None),
            (MissingParam, Some("who".into()), None),
            (
                EntityNotFound,
                None,
                Some("01ARZ3NDEKTSV4RRFFQ69G5FAV".into())
            ),
            (
                VocabularyNotFound,
                None,
                Some("01ARZ3NDEKTSV4RRFFQ69G5FAW".into())
            ),
        ]
    );
    assert_eq!(
        kinds(target_problems(
            &c,
            &b(&[("trigger", "t"), ("who", ok)]),
            &mut exists(&["01ARZ3NDEKTSV4RRFFQ69G5FAV"]),
            &mut |_| true
        )),
        vec![(EntityNotFound, Some("who".into()), Some(ok.into()))]
    );
    assert!(
        target_problems(
            &c,
            &b(&[("trigger", "t"), ("who", ok)]),
            &mut |_| true,
            &mut |_| true
        )
        .is_empty()
    );
}

// ---------- 词条事实 ----------

/// 等价类、按类的蕴含闭包、按类的身份词条与固有属性、替代链（遇到环时停在环前）、命名基准的输出名。
#[test]
fn facts_by_equivalence_class() {
    let mut r = rows();
    // old_smile → smile；再加一个环：x1 → x2 → x1
    for (id, name) in [(20, "x1"), (21, "x2")] {
        r.terms.push(TermRow {
            id: TermId(id),
            name: name.into(),
            category: TermCategory::General,
            verbatim: false,
            deprecated: true,
            replaced_by: Some(TermId(41 - id)),
            entity: None,
        });
    }
    let f = FactTable::build(r);
    let g1 = format!("g:{}", group(1));
    let g2 = format!("g:{}", group(2));
    let get = |n: &str| f.term(n).unwrap().clone();
    assert_eq!(get("long_hair").class, g1);
    assert_eq!(get("long hair").class, g1);
    assert_eq!(get("1girl").class, "t:1");
    assert_eq!(get("very_long_hair").implies, vec![g1.clone()]);
    assert!(get("long hair").implies.is_empty());
    assert_eq!(
        get("cosplay_wig").intrinsic_of,
        vec![entity(0xA)],
        "与固有属性同一等价类"
    );
    assert_eq!(get("long hair").intrinsic_of, vec![entity(0xB)]);
    assert_eq!(get("alice").identity_of, Some(entity(0xA)));
    assert_eq!(get("old_smile").replaced_by.as_deref(), Some("smile"));
    assert_eq!(get("smile").replaced_by, None);
    assert_eq!(get("x1").replaced_by.as_deref(), Some("x2"), "环：停在环前");
    assert_eq!(
        get("long_hair").vocabulary_name.as_deref(),
        Some("long-hair")
    );
    assert_eq!(
        get("long hair").vocabulary_name.as_deref(),
        Some("long-hair")
    );
    assert_eq!(get("silver_hair").vocabulary_name, None);
    assert!(get("^_^").output_verbatim);
    assert_eq!(f.class_of(TermId(15)), Some(g2.as_str()));
    assert_eq!(TermFacts::unknown("zz").class, "n:zz");
}

// ---------- 准入 ----------

/// 三级判断与跳过原因，三种警告。
#[test]
fn admission_table() {
    let full = BaselineContent {
        tags: vec!["1girl".into()],
        nl: Some("a girl".into()),
        nl_links: Vec::new(),
        rating: Some(Rating::Sensitive),
        items: vec![item("it_1", ItemLabel::Watermark, &[])],
    };
    let bare = BaselineContent::default();
    let one = content(&["a"]);
    let adm = |v: Value| config(json!({"admission": v})).admission;
    use ReviewState as S;
    use SkipReason as R;
    let cases: Vec<(Value, S, &BaselineContent, Result<Vec<OutputWarning>, R>)> = vec![
        (
            json!({"review_states": ["verified"]}),
            S::Verified,
            &full,
            Ok(vec![]),
        ),
        (
            json!({"review_states": ["verified"]}),
            S::Sampled,
            &full,
            Err(R::ReviewState),
        ),
        (
            json!({"review_states": ["sampled", "verified"]}),
            S::Draft,
            &full,
            Err(R::ReviewState),
        ),
        (
            json!({"review_states": ["draft", "derived"]}),
            S::Draft,
            &full,
            Ok(vec![OutputWarning::Unreviewed]),
        ),
        (
            json!({"review_states": ["derived"]}),
            S::Derived,
            &full,
            Ok(vec![OutputWarning::Unreviewed]),
        ),
        (
            json!({"review_states": ["empty"]}),
            S::Empty,
            &bare,
            Ok(vec![OutputWarning::Unannotated]),
        ),
        (
            json!({"review_states": ["empty"], "require": ["tags"]}),
            S::Empty,
            &bare,
            Err(R::MissingTags),
        ),
        (
            json!({"review_states": ["verified"], "ratings": ["general"]}),
            S::Verified,
            &full,
            Err(R::Rating),
        ),
        (
            json!({"review_states": ["verified"], "ratings": ["sensitive"]}),
            S::Verified,
            &full,
            Ok(vec![]),
        ),
        (
            json!({"review_states": ["verified"], "ratings": ["general"]}),
            S::Verified,
            &bare,
            Err(R::Rating),
        ),
        (
            json!({"review_states": ["verified"], "ratings": null, "require": ["nl"]}),
            S::Verified,
            &bare,
            Err(R::MissingNl),
        ),
        (
            json!({"review_states": ["verified"], "require": ["items", "nl"]}),
            S::Verified,
            &one,
            Err(R::MissingNl),
        ),
        (
            json!({"review_states": ["verified"], "require": ["items"]}),
            S::Verified,
            &one,
            Err(R::MissingItems),
        ),
        (
            json!({"review_states": ["verified"], "require": ["tags", "nl", "items"]}),
            S::Verified,
            &full,
            Ok(vec![]),
        ),
        // 依次判断：审核状态先于分级与必需字段
        (
            json!({"review_states": ["sampled"], "ratings": ["general"], "require": ["tags"]}),
            S::Draft,
            &bare,
            Err(R::ReviewState),
        ),
        (
            json!({"review_states": ["draft"], "ratings": ["general"], "require": ["tags"]}),
            S::Draft,
            &bare,
            Err(R::Rating),
        ),
    ];
    for (i, (a, state, c, want)) in cases.into_iter().enumerate() {
        assert_eq!(admit(&adm(a), state, c), want, "case {i}");
    }
}

fn item(id: &str, label: ItemLabel, terms: &[&str]) -> BaselineItem {
    BaselineItem {
        id: id.into(),
        label,
        text: String::new(),
        content: None,
        bbox: [-1.0, -1.0, 1.0, 1.0],
        terms: terms.iter().map(|s| s.to_string()).collect(),
    }
}

/// require 含 tags：删除后没有内容词条则跳过（empty_output，插入的 token 不算）；不含时输出并带 empty_content。
#[test]
fn empty_output_and_empty_content() {
    let rules = json!([{"type": "category", "categories": ["meta"]}]);
    let ins = json!([{"type": "constant", "tokens": ["trig"], "position": "head"}]);
    let with_tags = Case::new(json!({"delete": rules, "insert": ins}));
    let out = with_tags.run(&["signature", "absurdres"]);
    assert_eq!(
        (out.text, out.trace.skip),
        (None, Some(SkipReason::EmptyOutput))
    );
    assert!(out.trace.warnings.is_empty(), "跳过的产物不带警告");
    assert_eq!(out.trace.deleted.len(), 2);
    let without = Case::new(json!({
        "admission": {"review_states": ["verified", "empty"]},
        "delete": rules, "insert": ins,
    }));
    let out = without.run(&["signature"]);
    assert_eq!(out.text.as_deref(), Some("trig"));
    assert_eq!(out.trace.warnings, vec![OutputWarning::EmptyContent]);
    // 未标注的图：没有词条，只有插入的 token；两个警告
    let out = without.run_with(ReviewState::Empty, &BaselineContent::default());
    assert_eq!(out.text.as_deref(), Some("trig"));
    assert_eq!(
        out.trace.warnings,
        vec![OutputWarning::Unannotated, OutputWarning::EmptyContent]
    );
    // 没有插入时为空串
    let bare = Case::new(json!({"admission": {"review_states": ["empty"]}}));
    let out = bare.run_with(ReviewState::Empty, &BaselineContent::default());
    assert_eq!(out.text.as_deref(), Some(""));
    // 有内容词条时没有 empty_content
    assert!(without.run(&["1girl"]).trace.warnings.is_empty());
}

// ---------- 删除规则 ----------

/// 被删除的词条与删除它的规则（展开后的追踪：配置中的下标）。
fn deleted(case: &Case, tags: &[&str]) -> Vec<(u32, Vec<u32>)> {
    let c = content(tags);
    let out = case.run_with(ReviewState::Verified, &c);
    case.expand(&c, &out)
        .tags
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.deleted_by.is_empty())
        .map(|(i, t)| (i as u32, t.deleted_by.clone()))
        .collect()
}

/// 每种删除规则：分类、实体固有属性（写出的 ID、参数、`present`、身份词条、按等价类）、词条（等价类与蕴含展开、
/// 无法解析的名称）、条目类型（with_grounded_terms 的三种情况）、`enabled = false`、多条规则取并集。
#[test]
fn delete_rules_table() {
    let a = entity(0xA).to_string();
    let b = entity(0xB).to_string();
    let tags = [
        "1girl",          // 0
        "long_hair",      // 1
        "very_long_hair", // 2
        "silver_hair",    // 3
        "alice",          // 4
        "blue_eyes",      // 5
        "signature",      // 6
        "artist_x",       // 7
        "cosplay_wig",    // 8
        "long hair",      // 9
    ];
    let cases: Vec<(&str, Case, Vec<(u32, Vec<u32>)>)> = vec![
        (
            "category",
            Case::new(json!({"delete": [{"type": "category", "categories": ["meta", "artist"]}]})),
            vec![(6, vec![0]), (7, vec![0])],
        ),
        (
            "entity_intrinsics by id, by equivalence class",
            Case::new(json!({"delete": [{"type": "entity_intrinsics", "entities": [a]}]})),
            vec![(3, vec![0]), (5, vec![0]), (8, vec![0])],
        ),
        (
            "include_identity",
            Case::new(
                json!({"delete": [{"type": "entity_intrinsics", "entities": [a], "include_identity": true}]}),
            ),
            vec![(3, vec![0]), (4, vec![0]), (5, vec![0]), (8, vec![0])],
        ),
        (
            "bound entity parameter",
            Case::new(json!({"params": {"e": {"type": "entity"}},
                             "delete": [{"type": "entity_intrinsics", "entities": ["${e}"]}]}))
            .bind("e", &b),
            vec![(1, vec![0]), (9, vec![0])],
        ),
        (
            "unbound optional entity parameter has no effect",
            Case::new(json!({"params": {"e": {"type": "entity"}},
                             "delete": [{"type": "entity_intrinsics", "entities": ["${e}"]}]})),
            vec![],
        ),
        (
            "present: entities whose identity term is in the tags",
            Case::new(
                json!({"delete": [{"type": "entity_intrinsics", "entities": "present", "include_identity": true}]}),
            ),
            vec![(3, vec![0]), (4, vec![0]), (5, vec![0]), (8, vec![0])],
        ),
        (
            "terms: equivalence class and implied",
            Case::new(json!({"delete": [{"type": "terms", "terms": ["long hair"]}]})),
            vec![(1, vec![0]), (2, vec![0]), (9, vec![0])],
        ),
        (
            "terms without expand_implied",
            Case::new(
                json!({"delete": [{"type": "terms", "terms": ["long_hair", "nowhere"], "expand_implied": false}]}),
            ),
            vec![(1, vec![0]), (9, vec![0])],
        ),
        (
            "disabled rule",
            Case::new(
                json!({"delete": [{"type": "category", "categories": ["meta"], "enabled": false},
                                        {"type": "terms", "terms": ["1girl"]}]}),
            ),
            vec![(0, vec![1])],
        ),
        (
            "union with rule indices",
            Case::new(
                json!({"delete": [{"type": "terms", "terms": ["silver_hair"]},
                                        {"type": "entity_intrinsics", "entities": [a]}]}),
            ),
            vec![(3, vec![0, 1]), (5, vec![1]), (8, vec![0, 1])],
        ),
    ];
    for (what, case, want) in cases {
        assert_eq!(deleted(&case, &tags), want, "{what}");
    }
    // present 只看基准中出现的身份词条：没有 alice 时 A 的固有属性不删
    let present =
        Case::new(json!({"delete": [{"type": "entity_intrinsics", "entities": "present"}]}));
    assert!(deleted(&present, &["silver_hair", "blue_eyes"]).is_empty());
}

/// 条目类型：删除条目；with_grounded_terms 的四种情况：只关联在被删条目上的词条删除；还关联在其它（未删除的）条目
/// 上的、以及没有关联到条目的不删；关联在分别由两条规则删除的条目上的词条删除（按 D.items 的并集判断，与规则
/// 顺序无关），记为开启了 with_grounded_terms 的那些规则删除。
#[test]
fn item_label_rules() {
    let c = BaselineContent {
        tags: vec![
            "signature".into(), // 0：只在水印条目上
            "1girl".into(),     // 1：只在 object 条目上
            "smile".into(),     // 2：在水印与 object 条目上
            "blue_eyes".into(), // 3：不在任何条目上
            "artist_x".into(),  // 4：在水印与遮挡条目上
        ],
        nl: None,
        nl_links: Vec::new(),
        rating: None,
        items: vec![
            item(
                "it_1",
                ItemLabel::Watermark,
                &["signature", "smile", "artist_x"],
            ),
            item("it_2", ItemLabel::Object, &["smile", "1girl"]),
            item("it_3", ItemLabel::Watermark, &[]),
            item("it_4", ItemLabel::Censor, &["artist_x"]),
        ],
    };
    let rule = |labels: &[&str], grounded: bool| json!({"type": "item_labels", "labels": labels, "with_grounded_terms": grounded});
    let cases: Vec<(Value, Vec<(u32, Vec<u32>)>, Vec<(u32, Vec<u32>)>)> = vec![
        (
            json!([rule(&["watermark"], true)]),
            vec![(0, vec![0])],
            vec![(0, vec![0]), (2, vec![0])],
        ),
        (
            json!([rule(&["watermark"], false)]),
            vec![],
            vec![(0, vec![0]), (2, vec![0])],
        ),
        // 两条规则：artist_x 的两个条目分别由规则 0、1 删除，两条都开启时都记上
        (
            json!([rule(&["watermark"], true), rule(&["censor"], true)]),
            vec![(0, vec![0]), (4, vec![0, 1])],
            vec![(0, vec![0]), (2, vec![0]), (3, vec![1])],
        ),
        // 顺序无关；只有开启了 with_grounded_terms 的规则删除词条
        (
            json!([rule(&["censor"], false), rule(&["watermark"], true)]),
            vec![(0, vec![1]), (4, vec![1])],
            vec![(0, vec![1]), (2, vec![1]), (3, vec![0])],
        ),
        // 同一条规则删除两种条目
        (
            json!([rule(&["censor", "watermark"], true)]),
            vec![(0, vec![0]), (4, vec![0])],
            vec![(0, vec![0]), (2, vec![0]), (3, vec![0])],
        ),
    ];
    for (i, (rules, tags, items)) in cases.into_iter().enumerate() {
        let case = Case::new(json!({"delete": rules}));
        let out = case.run_with(ReviewState::Verified, &c);
        assert_eq!(out.trace.deleted, tags, "case {i}");
        assert_eq!(out.trace.deleted_items, items, "case {i}");
    }
    let case = Case::new(json!({"delete": [rule(&["watermark"], true)]}));
    let out = case.run_with(ReviewState::Verified, &c);
    let t = case.expand(&c, &out);
    assert_eq!(
        t.items
            .iter()
            .map(|i| (i.id.as_str(), i.deleted_by.clone()))
            .collect::<Vec<_>>(),
        vec![
            ("it_1", vec![0]),
            ("it_2", vec![]),
            ("it_3", vec![0]),
            ("it_4", vec![])
        ]
    );
}

/// C1：子集关系不成立时为错误（该项记为失败）。
#[test]
fn c1_subset_check() {
    let tags = vec!["a".to_string(), "b".to_string()];
    let items = vec!["it_1".to_string()];
    assert!(check_subset(&tags, &["a"], &items, &["it_1"]).is_ok());
    assert!(check_subset(&tags, &[], &items, &[]).is_ok());
    assert!(matches!(
        check_subset(&tags, &["c"], &items, &[]),
        Err(CompileError::SubsetViolated(_))
    ));
    assert!(matches!(
        check_subset(&tags, &["a"], &items, &["it_9"]),
        Err(CompileError::SubsetViolated(_))
    ));
}

// ---------- 插入 ----------

/// 参数代入、可选参数为空或未绑定时不输出、分级映射（有与没有分级）、开头与结尾的位置。
#[test]
fn insert_rules() {
    let rules = json!({
        "params": {"trigger": {"type": "string"}},
        "insert": [
            {"type": "constant", "tokens": ["${trigger}", "masterpiece"], "position": "head"},
            {"type": "map", "field": "rating", "map": {"general": "rating_safe", "explicit": "nsfw"}, "position": "tail"},
            {"type": "constant", "tokens": ["first"], "position": "head"},
            {"type": "constant", "tokens": ["off"], "position": "tail", "enabled": false},
        ],
    });
    let tags = ["1girl", "smile"];
    assert_eq!(
        Case::new(rules.clone())
            .bind("trigger", "alice_v1")
            .text(&tags)
            .as_deref(),
        Some("alice_v1, masterpiece, first, 1girl, smile, rating_safe")
    );
    assert_eq!(
        Case::new(rules.clone())
            .bind("trigger", "")
            .text(&tags)
            .as_deref(),
        Some("masterpiece, first, 1girl, smile, rating_safe"),
        "可选参数为空串时不输出"
    );
    let unbound = Case::new(rules.clone());
    assert_eq!(
        unbound.text(&tags).as_deref(),
        Some("masterpiece, first, 1girl, smile, rating_safe")
    );
    let mut c = content(&tags);
    c.rating = None;
    assert_eq!(
        unbound.run_with(ReviewState::Verified, &c).text.as_deref(),
        Some("masterpiece, first, 1girl, smile"),
        "没有分级时不插入"
    );
    c.rating = Some(Rating::Sensitive);
    assert_eq!(
        unbound.run_with(ReviewState::Verified, &c).text.as_deref(),
        Some("masterpiece, first, 1girl, smile"),
        "映射中没有该分级时不插入"
    );
    let out = unbound.run(&tags);
    let t = unbound.expand(&content(&tags), &out);
    assert_eq!(
        t.inserted
            .iter()
            .map(|i| (i.token.as_str(), i.rule, i.position, i.output_index))
            .collect::<Vec<_>>(),
        vec![
            ("masterpiece", 0, InsertPosition::Head, Some(0)),
            ("rating_safe", 1, InsertPosition::Tail, Some(4)),
            ("first", 2, InsertPosition::Head, Some(1)),
        ]
    );
    // 插入的 token 按写法原样输出：不做下划线转换与括号转义
    let raw = Case::new(json!({
        "insert": [{"type": "constant", "tokens": ["best_(quality)"], "position": "tail"}],
        "render": {"format": "tags", "underscore": "space", "escape_parens": true},
    }));
    assert_eq!(
        raw.text(&["1girl"]).as_deref(),
        Some("1girl, best_(quality)")
    );
}

// ---------- 渲染 ----------

/// 三种排序。shuffle 的测试向量由 Python hashlib 独立算出：`sha256(seed + "\n" + asset_id + "\n" + name)` 的
/// 十六进制升序（asset_id 为 `ab` × 32，名称为改名后、字符转换之前的名称）。
#[test]
fn tag_orders_and_shuffle_vectors() {
    let tags = ["1girl", "long_hair", "red_eyes", "smile", "solo"];
    let order = |v: Value, seed: Option<&str>| {
        let mut c = Case::new(v);
        if let Some(s) = seed {
            c = c.seed(s);
        }
        c.text(&tags).unwrap()
    };
    assert_eq!(
        order(json!({}), None),
        "1girl, long_hair, red_eyes, smile, solo"
    );
    let shuffle = |seed: &str| {
        order(
            json!({"render": {"format": "tags", "tag_order": "shuffle"}}),
            Some(seed),
        )
    };
    // 键（前 12 位）：182c766f8879 528540127401 5840daded611 ce6c57ba6fbb e9f482a90533
    assert_eq!(shuffle("s1"), "red_eyes, 1girl, solo, long_hair, smile");
    // 98b8daf4ee9d a5df4a028315 c234b10cc617 d17a00254ff5 d9e1e76cb407
    assert_eq!(shuffle("seed-2"), "red_eyes, smile, long_hair, 1girl, solo");
    // 67acfcacbf7c 6e50e3b89cca 74c5e5e4b9db 8e8fc0d329be acf7b89fc5e6
    assert_eq!(
        shuffle("01J0000000000000000000000Z"),
        "long_hair, red_eyes, smile, 1girl, solo"
    );
    assert_eq!(
        shuffle_key("s1", &asset(), "solo"),
        "5840daded6114ab9987150dde5197d08e72d3b9da77e4b7b003be3c2bda3a5c5"
    );
    // 插入的 token 不参与排序：开头的在最前、结尾的在最后
    let with_inserts = order(
        json!({
            "insert": [{"type": "constant", "tokens": ["zz_head"], "position": "head"},
                       {"type": "constant", "tokens": ["aa_tail"], "position": "tail"}],
            "render": {"format": "tags", "tag_order": "shuffle"},
        }),
        Some("s1"),
    );
    assert_eq!(
        with_inserts,
        "zz_head, red_eyes, 1girl, solo, long_hair, smile, aa_tail"
    );
    // category：character → copyright → artist → general → meta → unknown，同类保持基准顺序
    let cat = Case::new(json!({"render": {"format": "tags", "tag_order": "category"}}));
    assert_eq!(
        cat.text(&[
            "absurdres",
            "smile",
            "unlisted",
            "artist_x",
            "1girl",
            "alice",
            "bob"
        ])
        .unwrap(),
        "alice, bob, artist_x, smile, 1girl, absurdres, unlisted"
    );
}

/// 改名（弃用替代、命名基准）、字符转换（verbatim 不转换）、去重（含插入的 token）与分隔符，以及展开后的追踪。
#[test]
fn render_rename_transform_dedup() {
    let case = Case::new(json!({
        "insert": [{"type": "constant", "tokens": ["long-hair", "solo"], "position": "head"}],
        "render": {"format": "tags", "underscore": "space", "escape_parens": true, "separator": " | ",
                   "target_vocabulary": "01ARZ3NDEKTSV4RRFFQ69G5FAV"},
    }));
    let tags = [
        "old_smile",
        "smile",
        "^_^",
        "kept_(tag)",
        "long_hair",
        "blue_eyes",
        "blue eyes",
    ];
    let c = content(&tags);
    let out = case.run_with(ReviewState::Verified, &c);
    // old_smile → smile；smile 与它相同被去掉；^_^ 是 verbatim；long_hair 按命名基准换成 long-hair，与开头插入的
    // 相同而被去掉；blue_eyes 与 blue eyes 转换后相同，后者被去掉
    assert_eq!(
        out.text.as_deref(),
        Some("long-hair | solo | smile | ^_^ | kept \\(tag\\) | blue eyes")
    );
    let t = case.expand(&c, &out);
    let view: Vec<(
        &str,
        Vec<(RenameReason, &str, &str)>,
        Vec<Transform>,
        bool,
        bool,
        Option<&str>,
        Option<u32>,
    )> = t
        .tags
        .iter()
        .map(|tag| {
            (
                tag.name.as_str(),
                tag.renamed
                    .iter()
                    .map(|r| (r.reason, r.from.as_str(), r.to.as_str()))
                    .collect(),
                tag.transforms.clone(),
                tag.verbatim,
                tag.deduplicated,
                tag.output.as_deref(),
                tag.output_index,
            )
        })
        .collect();
    use RenameReason::*;
    use Transform::*;
    assert_eq!(
        view,
        vec![
            (
                "old_smile",
                vec![(Deprecated, "old_smile", "smile")],
                vec![],
                false,
                false,
                Some("smile"),
                Some(2)
            ),
            ("smile", vec![], vec![], false, true, Some("smile"), None),
            ("^_^", vec![], vec![], true, false, Some("^_^"), Some(3)),
            (
                "kept_(tag)",
                vec![],
                vec![Underscore, EscapeParens],
                false,
                false,
                Some("kept \\(tag\\)"),
                Some(4)
            ),
            (
                "long_hair",
                vec![(TargetVocabulary, "long_hair", "long-hair")],
                vec![],
                false,
                true,
                Some("long-hair"),
                None
            ),
            (
                "blue_eyes",
                vec![],
                vec![Underscore],
                false,
                false,
                Some("blue eyes"),
                Some(5)
            ),
            (
                "blue eyes",
                vec![],
                vec![],
                false,
                true,
                Some("blue eyes"),
                None
            ),
        ]
    );
    assert_eq!(
        t.inserted
            .iter()
            .map(|i| (i.token.as_str(), i.deduplicated, i.output_index))
            .collect::<Vec<_>>(),
        vec![("long-hair", false, Some(0)), ("solo", false, Some(1))]
    );
    // 内容词条在前、插入的在后（结尾）时，保留内容词条
    let tail = Case::new(
        json!({"insert": [{"type": "constant", "tokens": ["smile"], "position": "tail"}]}),
    );
    let out = tail.run(&["smile"]);
    assert_eq!(out.text.as_deref(), Some("smile"));
    assert!(out.trace.inserted[0].deduplicated);
    // 弃用替代后再按命名基准：两步改名
    let mut r = rows();
    r.terms[1].deprecated = true; // long_hair 弃用，替代为 long hair（同组）
    r.terms[1].replaced_by = Some(TermId(13));
    r.vocabulary_names = vec![(group(1), "lh".into())];
    let f = FactTable::build(r);
    let lh = f.term("long_hair").unwrap();
    assert_eq!(
        (lh.replaced_by.as_deref(), lh.vocabulary_name.as_deref()),
        (Some("long hair"), Some("lh"))
    );
}

/// 准入未通过的追踪：tags 与 items 为空，文本为 null；empty_output 的追踪保留删除的去向。
#[test]
fn skipped_traces() {
    let case = Case::new(json!({"delete": [{"type": "category", "categories": ["general"]}]}));
    let c = content(&["1girl"]);
    let out = case.run_with(ReviewState::Draft, &c);
    let t = case.expand(&c, &out);
    assert_eq!(
        (t.skip_reason, t.tags.len(), t.items.len(), t.text),
        (Some(SkipReason::ReviewState), 0, 0, None)
    );
    let out = case.run(&["1girl"]);
    let t = case.expand(&c, &out);
    assert_eq!(t.skip_reason, Some(SkipReason::EmptyOutput));
    assert_eq!(t.tags[0].deleted_by, vec![0]);
    assert_eq!(t.tags[0].output, None);
    // 紧凑形式可以存储与读回
    let json = serde_json::to_string(&out.trace).unwrap();
    assert_eq!(serde_json::from_str::<Trace>(&json).unwrap(), out.trace);
    let ok = case.run(&["absurdres"]);
    assert_eq!(serde_json::to_string(&ok.trace).unwrap(), r#"{"o":[0]}"#);
}

/// 同样的输入得到同样的结果（确定性），与词表中无关的词条无关。
#[test]
fn deterministic() {
    let case = Case::new(json!({
        "delete": [{"type": "terms", "terms": ["long_hair"]}],
        "render": {"format": "tags", "tag_order": "shuffle"},
    }))
    .seed("s");
    let tags = ["1girl", "very_long_hair", "smile", "solo", "red_eyes"];
    let a = case.run(&tags);
    for _ in 0..3 {
        assert_eq!(case.run(&tags), a);
    }
    let mut r = rows();
    r.terms.push(TermRow {
        id: TermId(99),
        name: "unrelated".into(),
        category: TermCategory::Meta,
        verbatim: true,
        deprecated: false,
        replaced_by: None,
        entity: None,
    });
    let f = FactTable::build(r);
    for n in tags {
        assert_eq!(f.term(n), table().term(n), "{n}");
    }
}

/// 记录管线查询了哪些名称的事实。
struct Recording<'a> {
    inner: &'a FactTable,
    asked: std::cell::RefCell<BTreeSet<String>>,
}

impl Facts for Recording<'_> {
    fn term(&self, name: &str) -> Option<&TermFacts> {
        self.asked.borrow_mut().insert(name.to_string());
        self.inner.term(name)
    }
}

/// 输入指纹覆盖管线读到的全部输入（app `compile::fingerprint`：compiler、profile、bindings、run_facts、review、
/// asset、content、facts、seed）。管线的输入只有 `RunContext`（config → profile 的 config_hash；bindings；
/// rule_classes → run_facts；seed）、`Subject`（asset_id、review_state、content）与 `Facts`：
/// - content 的 tags、nl、rating、items（含 label 与 terms）都在基准文档中，app 从 content_hash 对应的 blob 读出
///   编译用的内容，所以由 content 覆盖；修订号、标题、purged 不是管线的输入（`Subject` 没有这些字段，修订号只在
///   读取时展开追踪用，purged 只影响导出）；
/// - 事实只按文档中的名称查询（`content_names`），每个名称的 `TermFacts` 全部字段进入指纹：`present` 用的
///   identity_of、实体规则用的 intrinsic_of、命名基准的 vocabulary_name、替代的 replaced_by 都在其中；
/// - 不进入指纹的输入改变时结果不变：非 shuffle 时的 asset_id；`review_input` 相同的审核状态；文档之外的名称的
///   事实。
#[test]
fn fingerprint_covers_what_the_pipeline_reads() {
    let a = entity(0xA).to_string();
    let c = BaselineContent {
        tags: [
            "1girl",
            "very_long_hair",
            "silver_hair",
            "alice",
            "blue_eyes",
            "signature",
            "artist_x",
            "old_smile",
            "^_^",
            "cosplay_wig",
            "long hair",
            "smile",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
        nl: Some("a girl".into()),
        nl_links: Vec::new(),
        rating: Some(Rating::General),
        items: vec![
            item("it_1", ItemLabel::Watermark, &["signature", "smile"]),
            item("it_2", ItemLabel::Object, &["1girl"]),
        ],
    };
    let every_rule = |order: &str| {
        json!({
            "params": {"trigger": {"type": "string"}, "who": {"type": "entity"}},
            "delete": [
                {"type": "category", "categories": ["artist"]},
                {"type": "entity_intrinsics", "entities": "present", "include_identity": false},
                {"type": "entity_intrinsics", "entities": ["${who}"], "include_identity": true},
                {"type": "terms", "terms": ["long_hair", "nope"], "expand_implied": true},
                {"type": "item_labels", "labels": ["watermark"], "with_grounded_terms": true},
            ],
            "insert": [
                {"type": "constant", "tokens": ["${trigger}", "masterpiece"], "position": "head"},
                {"type": "map", "field": "rating", "map": {"general": "rating_safe"}, "position": "tail"},
            ],
            "admission": {"review_states": ["draft", "derived", "sampled", "verified"], "require": ["tags"]},
            "render": {"format": "tags", "tag_order": order, "underscore": "space",
                       "target_vocabulary": "01ARZ3NDEKTSV4RRFFQ69G5FAV"},
        })
    };
    let names: BTreeSet<String> = content_names(&c).into_iter().map(str::to_string).collect();
    let other = AssetId::parse(&"cd".repeat(32)).unwrap();
    for order in ["baseline", "category", "shuffle"] {
        let case = Case::new(every_rule(order))
            .bind("trigger", "alice_v1")
            .bind("who", &a)
            .seed("s1");
        let ctx = RunContext {
            config: &case.config,
            bindings: &case.bindings,
            rule_classes: &case.rule_classes,
            seed: case.seed.as_deref(),
        };
        let run = |asset: &AssetId, state: ReviewState, facts: &dyn Facts| {
            compile(
                &ctx,
                &Subject {
                    asset_id: asset,
                    review_state: state,
                    content: &c,
                },
                facts,
            )
            .unwrap()
        };
        // 只查询文档中的名称
        let rec = Recording {
            inner: &case.facts,
            asked: Default::default(),
        };
        let out = run(&asset(), ReviewState::Verified, &rec);
        let asked = rec.asked.into_inner();
        assert!(
            asked.is_subset(&names),
            "{order}: {:?}",
            asked.difference(&names).collect::<Vec<_>>()
        );
        assert!(out.text.is_some(), "{order}");
        assert!(
            !out.trace.deleted.is_empty() && !out.trace.renamed.is_empty(),
            "{order}: 每类规则都起作用"
        );
        // 审核状态：review_input 相同时结果相同
        let admission = &case.config.admission;
        for (x, y) in [
            (ReviewState::Verified, ReviewState::Sampled),
            (ReviewState::Draft, ReviewState::Derived),
        ] {
            assert_eq!(review_input(admission, x), review_input(admission, y));
            assert_eq!(
                run(&asset(), x, &case.facts),
                run(&asset(), y, &case.facts),
                "{order}: {x:?} / {y:?}"
            );
        }
        assert_ne!(
            review_input(admission, ReviewState::Verified),
            review_input(admission, ReviewState::Draft)
        );
        assert_ne!(
            run(&asset(), ReviewState::Verified, &case.facts)
                .trace
                .warnings,
            run(&asset(), ReviewState::Draft, &case.facts)
                .trace
                .warnings
        );
        // asset_id：只有 shuffle 读它
        let same = run(&asset(), ReviewState::Verified, &case.facts)
            == run(&other, ReviewState::Verified, &case.facts);
        assert_eq!(same, order != "shuffle", "{order}");
    }
    // 全部规则与渲染选项都开启时，投影含管线读到的全部字段（verbatim 之外）；各字段在什么配置下进入投影见
    // fact_projection_covers_what_the_pipeline_reads
    let all = Case::new(every_rule("category"));
    let projected = FactFields::of(&all.config).project(table().term("alice"));
    let mut keys: Vec<&String> = projected.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "category",
            "class",
            "identity_of",
            "implies",
            "intrinsic_of",
            "output_category",
            "output_verbatim",
            "replaced_by",
            "vocabulary_name",
        ]
    );
}

/// 把文档中每个名称的事实的一个字段改成别的值（检查管线是否读它）。
fn perturbed(table: &FactTable, names: &BTreeSet<&str>, field: &str) -> PerturbedFacts {
    let long_hair = table.class_of(TermId(2)).unwrap().to_string();
    PerturbedFacts(
        names
            .iter()
            .filter_map(|n| {
                let mut f = table.term(n)?.clone();
                match field {
                    "category" => {
                        f.category = if f.category == TermCategory::Meta {
                            TermCategory::General
                        } else {
                            TermCategory::Meta
                        }
                    }
                    "class" => f.class = "t:424242".into(),
                    "implies" => f.implies = vec![long_hair.clone()],
                    "identity_of" => f.identity_of = Some(entity(0xB)),
                    "intrinsic_of" => f.intrinsic_of = vec![entity(0xA), entity(0xB)],
                    "vocabulary_name" => f.vocabulary_name = Some(format!("{n}-v")),
                    "output_category" => {
                        f.output_category = if f.output_category == TermCategory::Character {
                            TermCategory::Meta
                        } else {
                            TermCategory::Character
                        }
                    }
                    "output_verbatim" => f.output_verbatim = !f.output_verbatim,
                    "verbatim" => f.verbatim = !f.verbatim,
                    other => panic!("{other}"),
                }
                Some((n.to_string(), f))
            })
            .collect(),
    )
}

struct PerturbedFacts(std::collections::HashMap<String, TermFacts>);

impl Facts for PerturbedFacts {
    fn term(&self, name: &str) -> Option<&TermFacts> {
        self.0.get(name)
    }
}

/// 指纹的词条事实只含配置会读到的字段（[`FactFields`]）：分别开关每种规则与渲染选项，投影之外的
/// 每个字段改成别的值时编译结果（文本与追踪）都不变；投影之内的字段在某个配置下确实改变结果（扰动有效）。
#[test]
fn fact_projection_covers_what_the_pipeline_reads() {
    let a = entity(0xA).to_string();
    let c = BaselineContent {
        tags: [
            "1girl",
            "very_long_hair",
            "silver_hair",
            "alice",
            "blue_eyes",
            "signature",
            "artist_x",
            "old_smile",
            "^_^",
            "cosplay_wig",
            "long hair",
            "smile",
            "kept_(tag)",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
        nl: None,
        nl_links: Vec::new(),
        rating: Some(Rating::General),
        items: vec![
            item("it_1", ItemLabel::Watermark, &["signature", "smile"]),
            item("it_2", ItemLabel::Object, &["1girl"]),
        ],
    };
    let vocab = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let configs: Vec<(&str, Value)> = vec![
        ("nothing", json!({})),
        (
            "category",
            json!({"delete": [{"type": "category", "categories": ["artist"]}]}),
        ),
        (
            "terms",
            json!({"delete": [{"type": "terms", "terms": ["long_hair"], "expand_implied": false}]}),
        ),
        (
            "terms expand",
            json!({"delete": [{"type": "terms", "terms": ["long_hair"], "expand_implied": true}]}),
        ),
        (
            "entity",
            json!({"delete": [{"type": "entity_intrinsics", "entities": [a], "include_identity": false}]}),
        ),
        (
            "entity identity",
            json!({"delete": [{"type": "entity_intrinsics", "entities": [a], "include_identity": true}]}),
        ),
        (
            "present",
            json!({"delete": [{"type": "entity_intrinsics", "entities": "present", "include_identity": false}]}),
        ),
        (
            "item labels",
            json!({"delete": [{"type": "item_labels", "labels": ["watermark"], "with_grounded_terms": true}]}),
        ),
        (
            "disabled",
            json!({"delete": [{"type": "category", "categories": ["meta", "artist"], "enabled": false},
                                       {"type": "terms", "terms": ["long_hair"], "enabled": false}]}),
        ),
        (
            "category order",
            json!({"render": {"format": "tags", "tag_order": "category"}}),
        ),
        (
            "shuffle",
            json!({"render": {"format": "tags", "tag_order": "shuffle"}}),
        ),
        (
            "underscore",
            json!({"render": {"format": "tags", "underscore": "space"}}),
        ),
        (
            "escape",
            json!({"render": {"format": "tags", "escape_parens": true}}),
        ),
        (
            "vocabulary",
            json!({"render": {"format": "tags", "target_vocabulary": vocab}}),
        ),
        (
            "inserts",
            json!({"insert": [{"type": "constant", "tokens": ["masterpiece"], "position": "head"},
                                      {"type": "map", "field": "rating", "map": {"general": "rating_safe"}, "position": "tail"}]}),
        ),
    ];
    let fields = [
        "category",
        "class",
        "implies",
        "identity_of",
        "intrinsic_of",
        "vocabulary_name",
        "output_category",
        "output_verbatim",
        "verbatim",
    ];
    let in_mask = |m: &FactFields, field: &str| match field {
        "category" => m.category,
        "class" => m.class,
        "implies" => m.implies,
        "identity_of" => m.identity_of,
        "intrinsic_of" => m.intrinsic_of,
        "vocabulary_name" => m.vocabulary_name,
        "output_category" => m.output_category,
        "output_verbatim" => m.output_verbatim,
        _ => false,
    };
    let names = content_names(&c);
    let mut effective: BTreeSet<&str> = BTreeSet::new();
    for (what, v) in &configs {
        let case = Case::new(v.clone()).seed("s1");
        let mask = FactFields::of(&case.config);
        let ctx = RunContext {
            config: &case.config,
            bindings: &case.bindings,
            rule_classes: &case.rule_classes,
            seed: case.seed.as_deref(),
        };
        let run = |facts: &dyn Facts| {
            let a = asset();
            compile(
                &ctx,
                &Subject {
                    asset_id: &a,
                    review_state: ReviewState::Verified,
                    content: &c,
                },
                facts,
            )
            .unwrap()
        };
        let base = run(&case.facts);
        for field in fields {
            let out = run(&perturbed(&case.facts, &names, field));
            if in_mask(&mask, field) {
                if out != base {
                    effective.insert(field);
                }
            } else {
                assert_eq!(
                    out, base,
                    "{what}: {field} is outside the projection but changes the output"
                );
            }
        }
    }
    assert_eq!(
        effective.into_iter().collect::<Vec<_>>(),
        [
            "category",
            "class",
            "identity_of",
            "implies",
            "intrinsic_of",
            "output_category",
            "output_verbatim",
            "vocabulary_name"
        ],
        "投影之内的每个字段在某个配置下都改变结果（扰动有效）"
    );
    // 投影的字段：只有 replaced_by 的配置、全部规则的配置
    let none = FactFields::of(&config(json!({})));
    assert_eq!(none, FactFields::default());
    let f = table().term("old_smile").unwrap().clone();
    assert_eq!(none.project(Some(&f)), json!({"replaced_by": "smile"}));
    assert_eq!(none.project(None), Value::Null);
}

/// 配置的语义投影：规则名、参数说明、未启用的规则、非 shuffle 时的种子不进入投影，编译结果（含按
/// 启用规则序号记录的紧凑追踪）相同；展开的追踪给出各自配置中的下标。`rule_term_names` 只含启用的规则。
#[test]
fn semantic_projection_ignores_names_and_disabled_rules() {
    let plain = json!({
        "params": {"t": {"type": "string"}},
        "delete": [{"type": "terms", "terms": ["long_hair"]}],
        "insert": [{"type": "constant", "tokens": ["${t}"], "position": "head"}],
    });
    let decorated = json!({
        "params": {"t": {"type": "string", "description": "触发词"}},
        "delete": [
            {"type": "category", "categories": ["meta"], "enabled": false, "label": "关掉的"},
            {"type": "terms", "terms": ["long_hair"], "label": "去掉长发"},
            {"type": "terms", "terms": ["smile"], "enabled": false},
        ],
        "insert": [
            {"type": "constant", "tokens": ["off"], "position": "tail", "enabled": false},
            {"type": "constant", "tokens": ["${t}"], "position": "head", "label": "触发词"},
        ],
        "render": {"format": "tags", "shuffle_seed": "unused"},
    });
    let (p, d) = (
        Case::new(plain).bind("t", "x"),
        Case::new(decorated).bind("t", "x"),
    );
    assert_eq!(
        p.config.semantic_projection(),
        d.config.semantic_projection()
    );
    assert_ne!(
        p.config.to_value(),
        d.config.to_value(),
        "config_hash 仍按完整配置"
    );
    assert_eq!(d.config.rule_term_names(), ["long_hair"], "只含启用的规则");
    let tags = ["1girl", "long_hair", "smile"];
    let (op, od) = (p.run(&tags), d.run(&tags));
    assert_eq!(op, od, "同样的编译结果与紧凑追踪");
    let c = content(&tags);
    let (ep, ed) = (p.expand(&c, &op), d.expand(&c, &od));
    assert_eq!(
        (ep.tags[1].deleted_by.clone(), ed.tags[1].deleted_by.clone()),
        (vec![0], vec![1])
    );
    assert_eq!((ep.inserted[0].rule, ed.inserted[0].rule), (0, 1));
    // shuffle 时种子进入投影；启用与否改变投影
    let shuffle = |seed: &str| {
        config(json!({"render": {"format": "tags", "tag_order": "shuffle", "shuffle_seed": seed}}))
            .semantic_projection()
    };
    assert_ne!(shuffle("a"), shuffle("b"));
    let toggled =
        config(json!({"delete": [{"type": "terms", "terms": ["long_hair"], "enabled": false}]}));
    assert_ne!(
        toggled.semantic_projection(),
        p.config.semantic_projection()
    );
}

/// 准入未通过的资源：管线不读任何词条事实（指纹因此不含它们，联调后的修复）。
#[test]
fn admission_skips_read_no_facts() {
    let case = Case::new(json!({
        "delete": [{"type": "category", "categories": ["meta"]}, {"type": "terms", "terms": ["long_hair"]}],
        "render": {"format": "tags", "tag_order": "category", "underscore": "space"},
    }));
    let ctx = RunContext {
        config: &case.config,
        bindings: &case.bindings,
        rule_classes: &case.rule_classes,
        seed: None,
    };
    let mut no_tags = content(&[]);
    no_tags.rating = Some(Rating::General);
    let tagged = content(&["1girl", "long_hair", "signature"]);
    for (state, c, reason) in [
        (ReviewState::Draft, &tagged, SkipReason::ReviewState),
        (ReviewState::Verified, &no_tags, SkipReason::MissingTags),
    ] {
        let rec = Recording {
            inner: &case.facts,
            asked: Default::default(),
        };
        let a = asset();
        let out = compile(
            &ctx,
            &Subject {
                asset_id: &a,
                review_state: state,
                content: c,
            },
            &rec,
        )
        .unwrap();
        assert_eq!(out.trace.skip, Some(reason));
        assert!(
            rec.asked.into_inner().is_empty(),
            "{reason:?}: 不读词条事实"
        );
    }
}
