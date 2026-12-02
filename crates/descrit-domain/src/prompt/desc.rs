//! 画面描述的提示词 `desc.v2`：看图写 1–4 句英文描述，并标出表达参考词条或区域的片段（docs/05 §6.3、§6.4）。
//!
//! - system：预设的正文（可以编辑；内置的为 [`BUILTIN_BODY`]：客观、不猜作者、沿用参考写法）、一个换行与固定的
//!   输出约定（[`OUTPUT_CONTRACT`]：链接与分歧的输出、只回复 JSON），见 [`system_message`]；
//! - user：图像，然后是文字 `References:` 加一行规范化的 JSON（键按字典序）：
//!   `{"regions": [{"box": [x0, y0, x1, y1], "id": "R1", "label": "object", "terms": [...]}],
//!     "terms": [{"name": "red_umbrella", "wording": "red umbrella"}]}`，box 为相对于发送图像的 0–1000 整数；
//! - 回复按宽容的规则解析（[`parse_description`]），无效时追问修复一次（[`repair_instruction`]）。

use serde_json::{Map, Value, json};

use crate::{
    BaselineItem, ItemLabel, MAX_NL_CHARS, MAX_REASON_CHARS, ModelLink, ReferenceSize,
    TermCategory, surface_form, to_permille_box,
};

/// 固定部分的版本：正文之外的全部（输出约定、user 消息的格式、修复轮的追问、输出 schema、解析的宽容度与参考的
/// 选择规则），任何一项改变都换新的版本号。正文另以 SHA-256 标识。
pub const PROMPT_VERSION: &str = "desc.v2";
/// 结构化输出的 schema 名称（OpenAI 的 `json_schema.name`）。
pub const SCHEMA_NAME: &str = "image_description";
/// 解析时至多保留的模型链接数。
pub const MAX_MODEL_LINKS: usize = 200;
/// 解析时至多保留的分歧数。
pub const MAX_DISAGREEMENTS: usize = 32;
/// 参考区域的上限。
pub const MAX_REFERENCE_REGIONS: usize = 24;
/// 参考词条数的默认上限（`DescriptionRun.max_reference_terms`）。
pub const DEFAULT_MAX_REFERENCE_TERMS: usize = 48;

/// 内置预设的正文（system 消息中输出约定之前的部分）。
pub const BUILTIN_BODY: &str = "\
You write descriptions of images for an image dataset.
Describe objectively what is visible in the image, in English, in 1 to 4 sentences and at most 120 words.
Do not guess the artist, the source or the title of the work.
After \"References:\" the user gives JSON with reference terms and regions found in the image by other tools.
A term has a \"name\" and a \"wording\". A region has an \"id\", a \"label\", the \"terms\" it shows and a \"box\" [x0, y0, x1, y1] on a 0-1000 scale of the image width and height.
When you mention what a reference term refers to, use its wording.
Mention only what you can see; a reference does not have to be mentioned.";

/// 输出约定：Descrit 固定附加在正文与一个换行之后（逐字固定，改动要换 [`PROMPT_VERSION`]）。
pub const OUTPUT_CONTRACT: &str = "\
For every phrase of your description that expresses reference terms or a region, add a link: \"text\" is the phrase copied exactly from \"nl\", \"terms\" are the names of the terms it expresses, \"region\" is the region id or null.
If a reference term clearly contradicts the image, add it to \"disagreements\" with a one-sentence reason.
Reply with only this JSON object and nothing else:
{\"nl\": \"<description>\", \"links\": [{\"text\": \"<phrase>\", \"terms\": [\"<name>\"], \"region\": null}], \"disagreements\": [{\"term\": \"<name>\", \"reason\": \"<reason>\"}]}";

/// system 消息：预设的正文（已规范化）、一个换行与输出约定。
pub fn system_message(body: &str) -> String {
    let mut out = String::with_capacity(body.len() + 1 + OUTPUT_CONTRACT.len());
    out.push_str(body);
    out.push('\n');
    out.push_str(OUTPUT_CONTRACT);
    out
}

/// 一个参考词条。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferenceTerm {
    pub name: String,
    /// 表面形式（下划线换成空格，去掉末尾的限定词）
    pub wording: String,
}

impl ReferenceTerm {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            wording: surface_form(name),
        }
    }
}

/// 一个参考区域。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferenceRegion {
    /// `R1`、`R2`……
    pub id: String,
    pub label: ItemLabel,
    pub terms: Vec<String>,
    /// 相对于发送图像的 0–1000 整数 `[x0, y0, x1, y1]`
    pub bbox: [u32; 4],
}

/// 参考区域：给出的条目（基准 items 在前，本次区域结果在后）中不是全局条目（border、style）的，同一 id 只取第一个，
/// 按给出的顺序编号 `R1`、`R2`……，至多 [`MAX_REFERENCE_REGIONS`] 个。返回参考区域与对应的条目 id。
pub fn reference_regions(
    items: &[BaselineItem],
    size: ReferenceSize,
) -> Vec<(ReferenceRegion, String)> {
    let mut seen = std::collections::HashSet::new();
    items
        .iter()
        .filter(|it| !it.label.is_global() && seen.insert(it.id.as_str()))
        .take(MAX_REFERENCE_REGIONS)
        .enumerate()
        .map(|(i, it)| {
            (
                ReferenceRegion {
                    id: format!("R{}", i + 1),
                    label: it.label,
                    terms: it.terms.clone(),
                    bbox: to_permille_box(it.bbox, size),
                },
                it.id.clone(),
            )
        })
        .collect()
}

/// 键按字典序插入的对象（serde_json 的 Map 无论是否保持插入顺序，输出都是规范的）。
fn sorted_object(mut entries: Vec<(&str, Value)>) -> Value {
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut m = Map::new();
    for (k, v) in entries {
        m.insert(k.to_string(), v);
    }
    Value::Object(m)
}

/// user 消息的文字部分（图像在它之前）。
pub fn user_text(terms: &[ReferenceTerm], regions: &[ReferenceRegion]) -> String {
    let terms: Vec<Value> = terms
        .iter()
        .map(|t| sorted_object(vec![("name", json!(t.name)), ("wording", json!(t.wording))]))
        .collect();
    let regions: Vec<Value> = regions
        .iter()
        .map(|r| {
            sorted_object(vec![
                ("box", json!(r.bbox)),
                ("id", json!(r.id)),
                ("label", json!(r.label.as_str())),
                ("terms", json!(r.terms)),
            ])
        })
        .collect();
    let body = sorted_object(vec![
        ("regions", Value::Array(regions)),
        ("terms", Value::Array(terms)),
    ]);
    format!("References:\n{body}")
}

/// 输出的 JSON Schema（两种协议共用：每个对象写 additionalProperties: false，不用长度与数值约束）。
pub fn output_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["nl", "links", "disagreements"],
        "properties": {
            "nl": {"type": "string"},
            "links": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["text", "terms", "region"],
                    "properties": {
                        "text": {"type": "string"},
                        "terms": {"type": "array", "items": {"type": "string"}},
                        "region": {"type": ["string", "null"]}
                    }
                }
            },
            "disagreements": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["term", "reason"],
                    "properties": {
                        "term": {"type": "string"},
                        "reason": {"type": "string"}
                    }
                }
            }
        }
    })
}

/// 回复无效的原因（决定修复轮的追问）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DescriptionProblem {
    /// 达到输出长度上限，回复被截断
    Truncated,
    /// 解析不出 JSON 对象
    NotJson,
    /// nl 缺失、不是字符串或为空
    NlMissing,
    /// nl 超过 10000 个字符
    TooLong,
    /// nl 判为非英文
    NotEnglish,
}

impl DescriptionProblem {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Truncated => "truncated",
            Self::NotJson => "not_json",
            Self::NlMissing => "nl_missing",
            Self::TooLong => "too_long",
            Self::NotEnglish => "not_english",
        }
    }
}

/// 修复轮的追问（附在模型上一次的输出之后，作为新的 user 消息）。
pub fn repair_instruction(problem: DescriptionProblem) -> String {
    let issue = match problem {
        DescriptionProblem::Truncated => "your reply was cut off; keep it shorter",
        DescriptionProblem::NotJson => "reply with only the JSON object",
        DescriptionProblem::NlMissing => "nl is missing",
        DescriptionProblem::TooLong => "nl is too long; keep it shorter",
        DescriptionProblem::NotEnglish => "the description must be in English",
    };
    format!("Your reply could not be used: {issue}. Reply again with only the JSON object.")
}

/// 一条分歧（词条名未解析）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawDisagreement {
    pub term: String,
    /// 截断到 300 个字符
    pub reason: String,
}

/// 解析出的回复。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedDescription {
    /// 去掉首尾空白
    pub nl: String,
    /// 形状正确的链接（至多 [`MAX_MODEL_LINKS`] 条，按返回顺序）
    pub links: Vec<ModelLink>,
    /// 模型给出的链接数（含形状不对的；丢弃之前的原始数量，可以超过 [`MAX_MODEL_LINKS`]）
    pub links_total: u32,
    /// 形状不对的链接（不是对象、没有字符串 text），计入未对齐
    pub malformed_links: u32,
    pub disagreements: Vec<RawDisagreement>,
}

/// 去掉开头的 BOM、首尾空白、一个 `<think>…</think>` 块与一层代码围栏。
pub(crate) fn strip_wrappers(raw: &str) -> &str {
    let mut s = raw.trim_start_matches('\u{feff}').trim();
    if let Some(rest) = s.strip_prefix("<think>")
        && let Some(end) = rest.find("</think>")
    {
        s = rest[end + "</think>".len()..].trim();
    }
    if let Some(rest) = s.strip_prefix("```") {
        // 去掉围栏行（```json 之类）；没有换行时去掉紧跟的语言标记
        let body = match rest.find('\n') {
            Some(i) => &rest[i + 1..],
            None => rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric()),
        };
        let body = body.trim_end();
        s = body.strip_suffix("```").unwrap_or(body).trim();
    }
    s
}

/// 解析出第一个 JSON 对象：整段解析；不以 `{` 开头或整段解析失败时，取第一个 `{` 到最后一个 `}` 之间的内容；
/// 仍然失败时取开头的第一个 JSON 值（忽略其后的文字）。
pub(crate) fn json_object(s: &str) -> Option<Map<String, Value>> {
    let whole = || serde_json::from_str::<Value>(s).ok();
    let braces = || {
        let (a, b) = (s.find('{')?, s.rfind('}')?);
        (a < b)
            .then(|| serde_json::from_str::<Value>(&s[a..=b]).ok())
            .flatten()
    };
    let first = || {
        let a = s.find('{')?;
        serde_json::Deserializer::from_str(&s[a..])
            .into_iter::<Value>()
            .next()?
            .ok()
    };
    let v = if s.starts_with('{') {
        whole().or_else(first).or_else(braces)
    } else {
        braces().or_else(first)
    }?;
    match v {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// `region` 规范化为 `R<n>`：`"R2"`、`"r2"`、`"2"`、`2` 都是 `R2`；其它字符串原样（之后解析不到）；null 或缺失为
/// None。
fn region_ref(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::Number(n) => n.as_u64().map(|n| format!("R{n}")),
        Value::String(s) => {
            let s = s.trim();
            let digits = s
                .strip_prefix('R')
                .or_else(|| s.strip_prefix('r'))
                .unwrap_or(s);
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                Some(format!("R{}", digits.trim_start_matches('0').max("0")))
            } else if s.is_empty() {
                None
            } else {
                Some(s.to_string())
            }
        }
        _ => None,
    }
}

/// 字符串或字符串数组（`terms` 是字符串时当作只有一个元素的数组；数组中不是字符串的元素忽略）。
fn string_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// 宽容地解析回复（截断与语言由调用方判断）。未知字段忽略；缺少 links 或 disagreements 时当作空数组。
pub fn parse_description(raw: &str) -> Result<ParsedDescription, DescriptionProblem> {
    let obj = json_object(strip_wrappers(raw)).ok_or(DescriptionProblem::NotJson)?;
    let nl = match obj.get("nl") {
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return Err(DescriptionProblem::NlMissing),
    };
    if nl.chars().count() > MAX_NL_CHARS {
        return Err(DescriptionProblem::TooLong);
    }
    let all_links: &[Value] = match obj.get("links") {
        Some(Value::Array(a)) => a,
        _ => &[],
    };
    // 至多处理前 200 条；links_total 是丢弃之前的原始数量（门槛的分母也用它）
    let raw_links = &all_links[..all_links.len().min(MAX_MODEL_LINKS)];
    let mut links = Vec::with_capacity(raw_links.len());
    let mut malformed = 0u32;
    for l in raw_links {
        let Some(text) = l.get("text").and_then(Value::as_str) else {
            malformed += 1;
            continue;
        };
        links.push(ModelLink {
            text: text.to_string(),
            terms: string_list(l.get("terms")),
            region: region_ref(l.get("region")),
        });
    }
    let disagreements = match obj.get("disagreements") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|d| {
                let term = d.get("term")?.as_str()?.trim();
                (!term.is_empty()).then(|| RawDisagreement {
                    term: term.to_string(),
                    reason: d
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .chars()
                        .take(MAX_REASON_CHARS)
                        .collect(),
                })
            })
            .take(MAX_DISAGREEMENTS)
            .collect(),
        _ => Vec::new(),
    };
    Ok(ParsedDescription {
        nl,
        links,
        links_total: all_links.len() as u32,
        malformed_links: malformed,
        disagreements,
    })
}

/// 参考词条的候选：本资源的基准 tags 加上本次 tagger 的结果。
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceCandidate {
    pub name: String,
    pub category: TermCategory,
    pub localizable: bool,
    /// 本次 tagger 给出的置信度；没有时为 None
    pub confidence: Option<f64>,
}

/// 参考词条的勾选（契约 `DescriptionRun.references`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReferenceOptions {
    pub character: bool,
    pub localizable: bool,
    pub other_general: bool,
    pub max_terms: usize,
}

/// 选出参考词条：只取 character 与 general（meta、artist、copyright、unknown 不作为参考），按角色、可定位的一般
/// 词条、其它一般词条分组并按勾选过滤；组内按置信度降序（没有置信度的排在后面，保持候选的顺序）；截断到
/// `max_terms`。同名的候选只取第一个。
pub fn select_reference_terms(
    candidates: &[ReferenceCandidate],
    opts: &ReferenceOptions,
) -> Vec<ReferenceCandidate> {
    let mut seen = std::collections::HashSet::new();
    let unique: Vec<&ReferenceCandidate> = candidates
        .iter()
        .filter(|c| seen.insert(c.name.as_str()))
        .collect();
    let group = |c: &ReferenceCandidate| -> Option<u8> {
        match c.category {
            TermCategory::Character if opts.character => Some(0),
            TermCategory::General if c.localizable && opts.localizable => Some(1),
            TermCategory::General if !c.localizable && opts.other_general => Some(2),
            _ => None,
        }
    };
    let mut picked: Vec<(u8, usize, &ReferenceCandidate)> = unique
        .iter()
        .enumerate()
        .filter_map(|(i, c)| group(c).map(|g| (g, i, *c)))
        .collect();
    picked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| match (a.2.confidence, b.2.confidence) {
                (Some(x), Some(y)) => y.total_cmp(&x),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then(a.1.cmp(&b.1))
    });
    picked
        .into_iter()
        .take(opts.max_terms)
        .map(|(_, _, c)| c.clone())
        .collect()
}

/// 显著参考词条：参考词条中的角色与可定位词条，按参考顺序取前 16 个（门槛的 coverage）。
pub fn salient_terms(references: &[ReferenceCandidate]) -> Vec<String> {
    references
        .iter()
        .filter(|c| {
            c.category == TermCategory::Character
                || (c.category == TermCategory::General && c.localizable)
        })
        .take(crate::SALIENT_TERMS)
        .map(|c| c.name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// system 与 user 文字的逐字金样：改动输出约定或 user 文字必须换 PROMPT_VERSION。内置正文加上输出约定
    /// 与 `desc.v1` 的 system 消息逐字节相同（内置预设的描述结果不因拆分而改变）。
    #[test]
    fn golden_prompt() {
        let expected_system = concat!(
            "You write descriptions of images for an image dataset.\n",
            "Describe objectively what is visible in the image, in English, in 1 to 4 sentences and at most 120 words.\n",
            "Do not guess the artist, the source or the title of the work.\n",
            "After \"References:\" the user gives JSON with reference terms and regions found in the image by other tools.\n",
            "A term has a \"name\" and a \"wording\". A region has an \"id\", a \"label\", the \"terms\" it shows and a \"box\" [x0, y0, x1, y1] on a 0-1000 scale of the image width and height.\n",
            "When you mention what a reference term refers to, use its wording.\n",
            "Mention only what you can see; a reference does not have to be mentioned.\n",
            "For every phrase of your description that expresses reference terms or a region, add a link: \"text\" is the phrase copied exactly from \"nl\", \"terms\" are the names of the terms it expresses, \"region\" is the region id or null.\n",
            "If a reference term clearly contradicts the image, add it to \"disagreements\" with a one-sentence reason.\n",
            "Reply with only this JSON object and nothing else:\n",
            "{\"nl\": \"<description>\", \"links\": [{\"text\": \"<phrase>\", \"terms\": [\"<name>\"], \"region\": null}], \"disagreements\": [{\"term\": \"<name>\", \"reason\": \"<reason>\"}]}"
        );
        assert_eq!(system_message(BUILTIN_BODY), expected_system);
        assert_eq!(PROMPT_VERSION, "desc.v2");
        assert!(!BUILTIN_BODY.ends_with('\n') && !OUTPUT_CONTRACT.ends_with('\n'));
        assert_eq!(
            system_message("Be brief."),
            format!("Be brief.\n{OUTPUT_CONTRACT}"),
            "正文、一个换行与输出约定"
        );
        let text = user_text(
            &[
                ReferenceTerm::new("long_hair"),
                ReferenceTerm::new("hatsune_miku_(cosplay)"),
                ReferenceTerm::new("say_\"hi\""),
            ],
            &[ReferenceRegion {
                id: "R1".into(),
                label: ItemLabel::Object,
                terms: vec!["red_umbrella".into()],
                bbox: [360, 120, 610, 540],
            }],
        );
        assert_eq!(
            text,
            "References:\n{\"regions\":[{\"box\":[360,120,610,540],\"id\":\"R1\",\"label\":\"object\",\"terms\":[\"red_umbrella\"]}],\"terms\":[{\"name\":\"long_hair\",\"wording\":\"long hair\"},{\"name\":\"hatsune_miku_(cosplay)\",\"wording\":\"hatsune miku\"},{\"name\":\"say_\\\"hi\\\"\",\"wording\":\"say \\\"hi\\\"\"}]}"
        );
        assert_eq!(
            user_text(&[], &[]),
            "References:\n{\"regions\":[],\"terms\":[]}"
        );
        // 修复轮的全部追问（逐字固定）：改动任何一条都要换 PROMPT_VERSION，再更新这里。不写具体的字数
        // （字数的要求在可以编辑的正文中）
        let expected_repair = |p: DescriptionProblem| match p {
            DescriptionProblem::Truncated => "your reply was cut off; keep it shorter",
            DescriptionProblem::NotJson => "reply with only the JSON object",
            DescriptionProblem::NlMissing => "nl is missing",
            DescriptionProblem::TooLong => "nl is too long; keep it shorter",
            DescriptionProblem::NotEnglish => "the description must be in English",
        };
        for p in [
            DescriptionProblem::Truncated,
            DescriptionProblem::NotJson,
            DescriptionProblem::NlMissing,
            DescriptionProblem::TooLong,
            DescriptionProblem::NotEnglish,
        ] {
            assert_eq!(
                repair_instruction(p),
                format!(
                    "Your reply could not be used: {}. Reply again with only the JSON object.",
                    expected_repair(p)
                ),
                "{p:?}"
            );
        }
        // 输出的 schema（逐字固定）：改动要换 PROMPT_VERSION，再更新这里
        let expected_schema: Value = serde_json::from_str(
            r#"{
                "type": "object",
                "additionalProperties": false,
                "required": ["nl", "links", "disagreements"],
                "properties": {
                    "nl": {"type": "string"},
                    "links": {"type": "array", "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["text", "terms", "region"],
                        "properties": {
                            "text": {"type": "string"},
                            "terms": {"type": "array", "items": {"type": "string"}},
                            "region": {"type": ["string", "null"]}
                        }
                    }},
                    "disagreements": {"type": "array", "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["term", "reason"],
                        "properties": {
                            "term": {"type": "string"},
                            "reason": {"type": "string"}
                        }
                    }}
                }
            }"#,
        )
        .unwrap();
        assert_eq!(output_schema(), expected_schema);
        assert_eq!(SCHEMA_NAME, "image_description");
        // schema：每个对象都有 additionalProperties: false，没有长度与数值约束
        let schema = output_schema().to_string();
        assert_eq!(schema.matches("\"additionalProperties\":false").count(), 3);
        for banned in ["minLength", "maxLength", "minimum", "maximum", "maxItems"] {
            assert!(!schema.contains(banned), "{banned}");
        }
    }

    #[test]
    fn regions_skip_global_items_and_duplicates() {
        let item = |id: &str, label: ItemLabel| BaselineItem {
            id: id.into(),
            label,
            text: String::new(),
            content: None,
            bbox: [-250.0, -500.0, 0.0, 0.0],
            terms: vec!["hat".into()],
        };
        let size = ReferenceSize {
            width: 1000,
            height: 500,
        };
        let mut items = vec![
            item("it_1", ItemLabel::Border),
            item("it_2", ItemLabel::Object),
            item("it_2", ItemLabel::Object),
            item("it_3", ItemLabel::Watermark),
        ];
        items.extend((10..40).map(|i| item(&format!("it_{i}"), ItemLabel::Object)));
        let regions = reference_regions(&items, size);
        assert_eq!(regions.len(), MAX_REFERENCE_REGIONS);
        assert_eq!(regions[0].0.id, "R1");
        assert_eq!(regions[0].1, "it_2");
        assert_eq!(regions[0].0.bbox, [0, 0, 500, 500]);
        assert_eq!(regions[1].1, "it_3");
        assert_eq!(regions[23].0.id, "R24");
    }

    fn ok(raw: &str) -> ParsedDescription {
        parse_description(raw).unwrap_or_else(|e| panic!("{raw}: {e:?}"))
    }

    /// 回复解析的对照表：各种包裹方式、宽容的字段与无效的回复。
    #[test]
    fn parse_table() {
        let body = r#"{"nl": " A cat. ", "links": [{"text": "cat", "terms": ["cat"], "region": null}], "disagreements": []}"#;
        let wrapped = [
            body.to_string(),
            format!("\u{feff}{body}"),
            format!("  \n{body}\n "),
            format!("<think>hmm {{\"nl\": 1}}</think>\n{body}"),
            format!("```json\n{body}\n```"),
            format!("```\n{body}\n```"),
            format!("Sure! Here it is: {body} Hope this helps."),
            format!("{body}\nHope this helps {{ok}}."),
            r#"{"disagreements": [], "links": [{"region": null, "terms": ["cat"], "text": "cat"}], "nl": "A cat."}"#.to_string(),
        ];
        for raw in &wrapped {
            let p = ok(raw);
            assert_eq!(p.nl, "A cat.", "{raw}");
            assert_eq!(p.links.len(), 1, "{raw}");
            assert_eq!(p.links_total, 1);
        }
        for (raw, problem) in [
            ("not json at all", DescriptionProblem::NotJson),
            ("[1, 2]", DescriptionProblem::NotJson),
            (
                r#"{"nl": "A cat.", "links": ["#,
                DescriptionProblem::NotJson,
            ),
            ("<think>unterminated", DescriptionProblem::NotJson),
            (r#"{"links": []}"#, DescriptionProblem::NlMissing),
            (r#"{"nl": "   "}"#, DescriptionProblem::NlMissing),
            (r#"{"nl": 3}"#, DescriptionProblem::NlMissing),
        ] {
            assert_eq!(parse_description(raw), Err(problem), "{raw}");
        }
        let long = format!("{{\"nl\": \"{}\"}}", "a".repeat(MAX_NL_CHARS + 1));
        assert_eq!(parse_description(&long), Err(DescriptionProblem::TooLong));
    }

    #[test]
    fn lenient_fields() {
        let p = ok(r#"{"nl": "A cat.", "extra": 1, "links": [
            {"text": "a", "terms": "cat", "region": "R2"},
            {"text": "b", "terms": ["x", 3], "region": "2"},
            {"text": "c", "region": 7},
            {"text": "d", "terms": [], "region": "r05"},
            {"text": "e", "terms": [], "region": "zone"},
            {"terms": ["x"]},
            "junk"
        ], "disagreements": [
            {"term": "hat", "reason": "no hat is visible"},
            {"term": " ", "reason": "x"},
            {"reason": "x"},
            {"term": "scarf"}
        ]}"#);
        let shown: Vec<(&str, Vec<String>, Option<&str>)> = p
            .links
            .iter()
            .map(|l| (l.text.as_str(), l.terms.clone(), l.region.as_deref()))
            .collect();
        assert_eq!(
            shown,
            vec![
                ("a", vec!["cat".to_string()], Some("R2")),
                ("b", vec!["x".to_string()], Some("R2")),
                ("c", vec![], Some("R7")),
                ("d", vec![], Some("R5")),
                ("e", vec![], Some("zone")),
            ]
        );
        assert_eq!((p.links_total, p.malformed_links), (7, 2));
        assert_eq!(
            p.disagreements,
            vec![
                RawDisagreement {
                    term: "hat".into(),
                    reason: "no hat is visible".into()
                },
                RawDisagreement {
                    term: "scarf".into(),
                    reason: String::new()
                },
            ]
        );
        let missing = ok(r#"{"nl": "A cat."}"#);
        assert!(missing.links.is_empty() && missing.disagreements.is_empty());

        // 上限：链接 200 条，分歧 32 条，理由 300 个字符
        let links: Vec<String> = (0..600)
            .map(|i| format!(r#"{{"text": "t{i}", "terms": ["x"], "region": null}}"#))
            .collect();
        let ds: Vec<String> = (0..40)
            .map(|i| format!(r#"{{"term": "t{i}", "reason": "{}"}}"#, "r".repeat(400)))
            .collect();
        let p = ok(&format!(
            r#"{{"nl": "A cat.", "links": [{}], "disagreements": [{}]}}"#,
            links.join(","),
            ds.join(",")
        ));
        assert_eq!(
            (p.links.len(), p.links_total),
            (MAX_MODEL_LINKS, 600),
            "只处理前 200 条，总数为原始数量"
        );
        assert_eq!(p.disagreements.len(), MAX_DISAGREEMENTS);
        assert_eq!(p.disagreements[0].reason.chars().count(), MAX_REASON_CHARS);
    }

    #[test]
    fn reference_selection() {
        let c = |name: &str, category: TermCategory, localizable: bool, conf: Option<f64>| {
            ReferenceCandidate {
                name: name.into(),
                category,
                localizable,
                confidence: conf,
            }
        };
        use TermCategory::*;
        let cands = vec![
            c("smile", General, false, None),
            c("red_umbrella", General, true, Some(0.6)),
            c("alice", Character, true, None),
            c("hat", General, true, Some(0.9)),
            c("long_hair", General, false, Some(0.95)),
            c("artist_x", Artist, false, None),
            c("highres", Meta, false, Some(0.99)),
            c("bob", Character, true, Some(0.88)),
            c("hat", General, true, Some(0.1)),
            c("umbrella", General, true, None),
        ];
        let all = ReferenceOptions {
            character: true,
            localizable: true,
            other_general: true,
            max_terms: 48,
        };
        let names = |v: Vec<ReferenceCandidate>| v.into_iter().map(|c| c.name).collect::<Vec<_>>();
        assert_eq!(
            names(select_reference_terms(&cands, &all)),
            [
                "bob",
                "alice",
                "hat",
                "red_umbrella",
                "umbrella",
                "long_hair",
                "smile"
            ]
        );
        assert_eq!(
            names(select_reference_terms(
                &cands,
                &ReferenceOptions {
                    character: false,
                    other_general: false,
                    max_terms: 2,
                    ..all
                }
            )),
            ["hat", "red_umbrella"]
        );
        let refs = select_reference_terms(&cands, &all);
        assert_eq!(
            salient_terms(&refs),
            ["bob", "alice", "hat", "red_umbrella", "umbrella"]
        );
        assert!(
            select_reference_terms(
                &cands,
                &ReferenceOptions {
                    max_terms: 0,
                    ..all
                }
            )
            .is_empty()
        );
    }
}
