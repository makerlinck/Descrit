//! 单张图片的场景（按图片左上角像素的颜色选择）与 mock 的回复内容。
//!
//! LLM 的默认回复：从消息的文字中找到 `References:` 之后一行的 JSON
//! （`{"terms":[{"name","wording"}],"regions":[{"id","label","terms","box"}]}`），生成一段确定性的英文描述：
//! 每个词条的 wording 原样出现在描述中，每个词条一条链接（词条属于某个区域时带上区域的 id），没有分歧。
//! 输出的 JSON 为 `{"nl": "…", "links": [{"text", "terms", "region"}], "disagreements": [{"term", "reason"}]}`。
//! 没有 References 时描述一张纯色图，没有链接。其它场景在默认回复的基础上制造一种问题；需要词条而
//! References 中没有时用 `red_umbrella`（wording `red umbrella`）。

use descrit_app::RgbaImage;
use serde_json::{Value, json};

/// 默认场景的颜色（灰色，不在场景的色板中）。
pub const DEFAULT_COLOR: [u8; 3] = [128, 128, 128];

/// 颜色与场景的颜色的距离不超过它时匹配。
const MATCH_DISTANCE: u32 = 30;

/// 色板的第 `index` 个颜色：每个通道 32、96、160、224 的组合，去掉灰色（共 60 个）。
const fn palette(index: usize) -> [u8; 3] {
    const LEVELS: [u8; 4] = [32, 96, 160, 224];
    let mut i = 0;
    let mut seen = 0;
    while i < 64 {
        let c = [LEVELS[i / 16], LEVELS[(i / 4) % 4], LEVELS[i % 4]];
        if c[0] != c[1] || c[1] != c[2] {
            if seen == index {
                return c;
            }
            seen += 1;
        }
        i += 1;
    }
    DEFAULT_COLOR
}

fn nearest<T: Copy>(rgb: [u8; 3], candidates: &[(T, [u8; 3])]) -> Option<T> {
    let dist2 = |c: [u8; 3]| -> u32 {
        (0..3)
            .map(|i| {
                let d = i32::from(rgb[i]) - i32::from(c[i]);
                (d * d) as u32
            })
            .sum()
    };
    candidates
        .iter()
        .map(|(s, c)| (*s, dist2(*c)))
        .min_by_key(|(_, d)| *d)
        .filter(|(_, d)| *d <= MATCH_DISTANCE * MATCH_DISTANCE)
        .map(|(s, _)| s)
}

/// 纯色的测试图（不透明）。
pub fn solid_image(color: [u8; 3], width: u32, height: u32) -> RgbaImage {
    let mut pixels = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for _ in 0..(width as usize) * (height as usize) {
        pixels.extend_from_slice(&[color[0], color[1], color[2], 255]);
    }
    RgbaImage {
        width,
        height,
        pixels,
    }
}

/// LLM 回复的单张图片场景。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LlmScenario {
    /// 正常的回复（模块文档）
    Default,
    /// 不是 JSON 的文字
    NotJson,
    /// 包在 ```json 代码块中
    Fenced,
    /// JSON 之前有 `<think>…</think>`
    ThinkBlock,
    /// JSON 之后还有文字
    TrailingText,
    /// 开头是 BOM（U+FEFF）
    Bom,
    /// 键的顺序与通常的不同（`disagreements`、`links`、`nl`；链接中 `region`、`terms`、`text`）
    ShuffledKeys,
    /// JSON 只有前一半
    TruncatedJson,
    /// HTTP 响应体中有不是 UTF-8 的字节（在 nl 的末尾）
    NonUtf8,
    /// 第一次不是 JSON；请求中有 assistant 消息（修复的一轮）时为默认回复
    FixOnRepair,
    /// 描述不是英文（中文）
    NonEnglish,
    /// 第一条链接的 text 不在描述中
    NotInText,
    /// 同一个短语在描述中出现两次，两条链接按顺序各对应一次（第二条用第二个词条，没有时用第一个）
    RepeatedPhrase,
    /// 链接的 text 与描述的大小写、空白不同（如 `Red  Umbrella`）
    CaseAndSpace,
    /// 两条链接的片段交叉（`red umbrella` 与 `umbrella stand`）
    Crossing,
    /// 一条链接的片段包含另一条（`red umbrella stand` 与 `umbrella`）
    Nested,
    /// 描述中有 emoji 与 CJK 文字，另有一条 CJK 片段的链接
    EmojiCjk,
    /// 第一条链接引用不存在的词条 `nonexistent_term`
    UnknownTerm,
    /// 第一条链接用 wording（别名）而不是 name 引用词条
    AliasTerm,
    /// 第一条链接引用不存在的区域 `R99`
    UnknownRegion,
    /// 对第一个词条的分歧
    DisagreeReferenced,
    /// 对不在 References 中的词条 `nonexistent_term` 的分歧
    DisagreeUnknown,
    /// 600 条链接（超过上限）
    TooManyLinks,
}

impl LlmScenario {
    pub const ALL: [LlmScenario; 23] = [
        Self::Default,
        Self::NotJson,
        Self::Fenced,
        Self::ThinkBlock,
        Self::TrailingText,
        Self::Bom,
        Self::ShuffledKeys,
        Self::TruncatedJson,
        Self::NonUtf8,
        Self::FixOnRepair,
        Self::NonEnglish,
        Self::NotInText,
        Self::RepeatedPhrase,
        Self::CaseAndSpace,
        Self::Crossing,
        Self::Nested,
        Self::EmojiCjk,
        Self::UnknownTerm,
        Self::AliasTerm,
        Self::UnknownRegion,
        Self::DisagreeReferenced,
        Self::DisagreeUnknown,
        Self::TooManyLinks,
    ];

    /// 选择这个场景的颜色（左上角像素）。
    pub fn color(self) -> [u8; 3] {
        match Self::ALL.iter().position(|s| *s == self) {
            Some(0) | None => DEFAULT_COLOR,
            Some(i) => palette(i - 1),
        }
    }

    /// 选择这个场景的纯色测试图。
    pub fn image(self, width: u32, height: u32) -> RgbaImage {
        solid_image(self.color(), width, height)
    }

    /// 颜色对应的场景（最近的场景颜色；都不够近时为默认场景）。
    pub fn from_color(rgb: [u8; 3]) -> Self {
        let candidates: Vec<(Self, [u8; 3])> =
            Self::ALL[1..].iter().map(|s| (*s, s.color())).collect();
        nearest(rgb, &candidates).unwrap_or(Self::Default)
    }
}

/// 区域提供方 `/locate` 的单张图片场景。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RegionScenario {
    /// 每个查询一个确定的框（watermark 与 text 查询带 text）
    Default,
    /// 第一个查询的框越界较多（`[-0.2, 0.1, 1.3, 0.6]`），第二个只略微越界（`[-0.005, 0.2, 1.005, 0.8]`）
    OutOfRange,
    /// 第一个查询的框 x_max < x_min，第二个 y_max < y_min
    Inverted,
    /// 第一个查询出错（status error 与 message），其余正常
    QueryError,
    /// 全部查询出错
    AllErrors,
    /// 第一个查询的结果没有 id，第二个的 status 无法识别（都会被丢弃）
    MissingIds,
    /// 多出一个不在请求中的 id（`zz9`）与一个重复的 id（第一个查询）
    ExtraIds,
    /// 只有点，没有框
    PointsOnly,
    /// 全部查询为 empty
    Empty,
    /// 第一个查询有 3 个无效的框、2 个 score 越界的有效框，以及无效的点
    MalformedBoxes,
    /// 第一个查询返回 20 个互不重叠的框（超过请求的 max_boxes_per_query 的上限 16）
    TooManyBoxes,
    /// 可定位词条与自定义查询都给出同一个框（`[0.25, 0.2, 0.65, 0.7]`，分数依次为 0.9、0.8……至少 0.5），
    /// 其余查询照常：相关查询的合并与重叠
    SameBox,
}

impl RegionScenario {
    pub const ALL: [RegionScenario; 12] = [
        Self::Default,
        Self::OutOfRange,
        Self::Inverted,
        Self::QueryError,
        Self::AllErrors,
        Self::MissingIds,
        Self::ExtraIds,
        Self::PointsOnly,
        Self::Empty,
        Self::MalformedBoxes,
        Self::TooManyBoxes,
        Self::SameBox,
    ];

    /// 选择这个场景的颜色（与 LLM 场景的颜色都不同）。
    pub fn color(self) -> [u8; 3] {
        match Self::ALL.iter().position(|s| *s == self) {
            Some(0) | None => DEFAULT_COLOR,
            Some(i) => palette(30 + i - 1),
        }
    }

    pub fn image(self, width: u32, height: u32) -> RgbaImage {
        solid_image(self.color(), width, height)
    }

    pub fn from_color(rgb: [u8; 3]) -> Self {
        let candidates: Vec<(Self, [u8; 3])> =
            Self::ALL[1..].iter().map(|s| (*s, s.color())).collect();
        nearest(rgb, &candidates).unwrap_or(Self::Default)
    }
}

// ---- LLM 的回复内容 ----

/// 替换为非 UTF-8 字节的占位字符（私用区）。
pub(crate) const NON_UTF8_MARK: char = '\u{E000}';

struct Term {
    name: String,
    wording: String,
}

#[derive(Default)]
struct References {
    terms: Vec<Term>,
    /// (区域 id, 区域中的词条名)
    regions: Vec<(String, Vec<String>)>,
}

impl References {
    fn region_of(&self, name: &str) -> Option<String> {
        self.regions
            .iter()
            .find(|(_, terms)| terms.iter().any(|t| t == name))
            .map(|(id, _)| id.clone())
    }

    /// 没有词条时用 `red_umbrella`。
    fn or_fallback(mut self) -> Self {
        if self.terms.is_empty() {
            self.terms.push(Term {
                name: "red_umbrella".into(),
                wording: "red umbrella".into(),
            });
        }
        self
    }
}

/// 从消息的文字中找出 References。
fn references(texts: &[String]) -> References {
    for text in texts {
        let Some((_, rest)) = text.split_once("References:\n") else {
            continue;
        };
        let line = rest.lines().next().unwrap_or("").trim();
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let terms = v
            .get("terms")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| {
                let name = t.get("name").and_then(Value::as_str)?.to_string();
                let wording = t
                    .get("wording")
                    .and_then(Value::as_str)
                    .filter(|w| !w.trim().is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| name.replace('_', " "));
                Some(Term { name, wording })
            })
            .collect();
        let regions = v
            .get("regions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let id = r.get("id").and_then(Value::as_str)?.to_string();
                let terms = r
                    .get("terms")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                Some((id, terms))
            })
            .collect();
        return References { terms, regions };
    }
    References::default()
}

struct Link {
    text: String,
    terms: Vec<String>,
    region: Option<String>,
}

struct Output {
    nl: String,
    links: Vec<Link>,
    disagreements: Vec<(String, String)>,
}

fn s(text: &str) -> String {
    Value::from(text).to_string()
}

fn terms_json(terms: &[String]) -> String {
    Value::from(terms.to_vec()).to_string()
}

fn region_json(region: &Option<String>) -> String {
    region.as_deref().map_or_else(|| "null".to_string(), s)
}

impl Output {
    /// `{"nl","links":[{"text","terms","region"}],"disagreements":[{"term","reason"}]}`
    fn canonical(&self) -> String {
        let links: Vec<String> = self
            .links
            .iter()
            .map(|l| {
                format!(
                    "{{\"text\":{},\"terms\":{},\"region\":{}}}",
                    s(&l.text),
                    terms_json(&l.terms),
                    region_json(&l.region)
                )
            })
            .collect();
        format!(
            "{{\"nl\":{},\"links\":[{}],\"disagreements\":[{}]}}",
            s(&self.nl),
            links.join(","),
            self.disagreements_json()
        )
    }

    /// 键的顺序不同。
    fn shuffled(&self) -> String {
        let links: Vec<String> = self
            .links
            .iter()
            .map(|l| {
                format!(
                    "{{\"region\":{},\"terms\":{},\"text\":{}}}",
                    region_json(&l.region),
                    terms_json(&l.terms),
                    s(&l.text)
                )
            })
            .collect();
        format!(
            "{{\"disagreements\":[{}],\"links\":[{}],\"nl\":{}}}",
            self.disagreements_json(),
            links.join(","),
            s(&self.nl)
        )
    }

    fn disagreements_json(&self) -> String {
        self.disagreements
            .iter()
            .map(|(term, reason)| format!("{{\"term\":{},\"reason\":{}}}", s(term), s(reason)))
            .collect::<Vec<_>>()
            .join(",")
    }
}

fn list(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [one] => (*one).to_string(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// 默认的描述与链接。
fn default_output(refs: &References) -> Output {
    let words: Vec<&str> = refs.terms.iter().map(|t| t.wording.as_str()).collect();
    let nl = if words.is_empty() {
        "A plain test image filled with one solid color from edge to edge.".to_string()
    } else {
        format!(
            "The picture shows {} in a calm, evenly lit scene.",
            list(&words)
        )
    };
    let links = refs
        .terms
        .iter()
        .map(|t| Link {
            text: t.wording.clone(),
            terms: vec![t.name.clone()],
            region: refs.region_of(&t.name),
        })
        .collect();
    Output {
        nl,
        links,
        disagreements: Vec::new(),
    }
}

/// 前 `n` 个字符。
fn prefix_chars(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// 场景的回复内容（`NonUtf8` 中的 [`NON_UTF8_MARK`] 由调用方在序列化之后替换为非 UTF-8 的字节）。
pub(crate) fn llm_content(scenario: LlmScenario, texts: &[String], repairing: bool) -> String {
    use LlmScenario as S;
    let refs = references(texts);
    let plain = default_output(&refs);
    if scenario == S::Default {
        return plain.canonical();
    }
    let refs = refs.or_fallback();
    let base = default_output(&refs);
    let t0 = &refs.terms[0];
    let t1 = refs.terms.get(1).unwrap_or(t0);
    let link = |text: &str, term: &Term| Link {
        text: text.to_string(),
        terms: vec![term.name.clone()],
        region: refs.region_of(&term.name),
    };
    let with_first_link = |f: &dyn Fn(&mut Link)| {
        let mut out = default_output(&refs);
        if let Some(l) = out.links.first_mut() {
            f(l);
        }
        out.canonical()
    };
    match scenario {
        S::Default => plain.canonical(),
        S::NotJson => format!("Sure! {}", base.nl),
        S::Fenced => format!("```json\n{}\n```", base.canonical()),
        S::ThinkBlock => format!(
            "<think>\nThe user wants a description. Let me look at the image first.\n</think>\n{}",
            base.canonical()
        ),
        S::TrailingText => format!("{}\n\nI hope this description helps.", base.canonical()),
        S::Bom => format!("\u{feff}{}", base.canonical()),
        S::ShuffledKeys => base.shuffled(),
        S::TruncatedJson => {
            let full = base.canonical();
            prefix_chars(&full, full.chars().count() / 2)
        }
        S::NonUtf8 => {
            let mut out = base;
            out.nl = format!("{} Caf{NON_UTF8_MARK} corner.", out.nl);
            out.canonical()
        }
        S::FixOnRepair => {
            if repairing {
                base.canonical()
            } else {
                format!("Sure! {}", base.nl)
            }
        }
        S::NonEnglish => Output {
            nl: "图片中有一把红色的雨伞，靠在一张木桌旁边，光线柔和而均匀。".into(),
            links: vec![link("红色的雨伞", t0)],
            disagreements: Vec::new(),
        }
        .canonical(),
        S::NotInText => with_first_link(&|l| l.text = "purple giraffe".into()),
        S::RepeatedPhrase => {
            let w = &t0.wording;
            Output {
                nl: format!(
                    "The picture shows {w} on the left and another {w} on the right, both in soft light."
                ),
                links: vec![link(w, t0), link(w, t1)],
                disagreements: Vec::new(),
            }
            .canonical()
        }
        S::CaseAndSpace => {
            let mut out = base;
            for l in &mut out.links {
                l.text = l
                    .text
                    .split_whitespace()
                    .map(|w| {
                        let mut c = w.chars();
                        c.next()
                            .map(|f| f.to_uppercase().chain(c).collect::<String>())
                            .unwrap_or_default()
                    })
                    .collect::<Vec<_>>()
                    .join("  ");
            }
            out.canonical()
        }
        S::Crossing | S::Nested => {
            let nl = "The picture shows a red umbrella stand beside a quiet street at dusk.";
            let links = if scenario == S::Crossing {
                vec![link("red umbrella", t0), link("umbrella stand", t1)]
            } else {
                vec![link("red umbrella stand", t1), link("umbrella", t0)]
            };
            Output {
                nl: nl.into(),
                links,
                disagreements: Vec::new(),
            }
            .canonical()
        }
        S::EmojiCjk => {
            let words: Vec<&str> = refs.terms.iter().map(|t| t.wording.as_str()).collect();
            let mut out = base;
            out.nl = format!(
                "🌂 The picture shows {} beside a sign reading 東京駅 ✨ in soft evening light.",
                list(&words)
            );
            out.links.push(link("東京駅", t0));
            out.canonical()
        }
        S::UnknownTerm => with_first_link(&|l| l.terms = vec!["nonexistent_term".into()]),
        S::AliasTerm => {
            let alias = if t0.wording != t0.name {
                t0.wording.clone()
            } else {
                t0.name.replace('_', " ")
            };
            with_first_link(&|l| l.terms = vec![alias.clone()])
        }
        S::UnknownRegion => with_first_link(&|l| l.region = Some("R99".into())),
        S::DisagreeReferenced | S::DisagreeUnknown => {
            let term = if scenario == S::DisagreeReferenced {
                t0.name.clone()
            } else {
                "nonexistent_term".into()
            };
            let mut out = base;
            out.disagreements.push((
                term,
                "The image does not support this term; the object looks different.".into(),
            ));
            out.canonical()
        }
        S::TooManyLinks => {
            let w = &t0.wording;
            let mut nl = format!("The picture shows {w}.");
            for _ in 1..600 {
                nl.push_str(&format!(" {w}."));
            }
            Output {
                nl,
                links: (0..600).map(|_| link(w, t0)).collect(),
                disagreements: Vec::new(),
            }
            .canonical()
        }
    }
}

// ---- 区域提供方的结果 ----

/// 请求中的一个查询。
pub(crate) struct Query {
    pub id: String,
    pub kind: String,
}

fn default_box(i: usize) -> [f64; 4] {
    let x0 = 0.05 + 0.07 * (i % 10) as f64;
    let y0 = 0.05 + 0.06 * (i % 12) as f64;
    [x0, y0, x0 + 0.25, y0 + 0.2]
}

fn default_result(i: usize, q: &Query) -> Value {
    let (bbox, score, text) = match q.kind.as_str() {
        "border" => ([0.0, 0.0, 1.0, 1.0], Value::Null, Value::Null),
        "watermark" => (default_box(i), json!(0.75), json!("© mock studio")),
        "text" => (default_box(i), json!(0.8), json!("MOCK TEXT")),
        _ => (default_box(i), json!(0.9), Value::Null),
    };
    let mut b = json!({"box": bbox, "score": score});
    if !text.is_null() {
        b["text"] = text;
    }
    json!({"id": q.id, "status": "ok", "boxes": [b], "points": []})
}

/// `/locate` 的 results。
pub(crate) fn region_results(scenario: RegionScenario, queries: &[Query]) -> Vec<Value> {
    use RegionScenario as S;
    let mut results: Vec<Value> = queries
        .iter()
        .enumerate()
        .map(|(i, q)| default_result(i, q))
        .collect();
    let set_box = |r: &mut Value, b: [f64; 4]| r["boxes"] = json!([{"box": b, "score": 0.9}]);
    match scenario {
        S::Default => {}
        S::OutOfRange => {
            if let Some(r) = results.get_mut(0) {
                set_box(r, [-0.2, 0.1, 1.3, 0.6]);
            }
            if let Some(r) = results.get_mut(1) {
                set_box(r, [-0.005, 0.2, 1.005, 0.8]);
            }
        }
        S::Inverted => {
            if let Some(r) = results.get_mut(0) {
                set_box(r, [0.7, 0.2, 0.3, 0.6]);
            }
            if let Some(r) = results.get_mut(1) {
                set_box(r, [0.2, 0.7, 0.6, 0.3]);
            }
        }
        S::QueryError | S::AllErrors => {
            let n = if scenario == S::QueryError {
                1
            } else {
                results.len()
            };
            for r in results.iter_mut().take(n) {
                *r = json!({
                    "id": r["id"], "status": "error", "boxes": [],
                    "message": "the model output was truncated",
                });
            }
        }
        S::MissingIds => {
            if let Some(o) = results.get_mut(0).and_then(Value::as_object_mut) {
                o.remove("id");
            }
            if let Some(r) = results.get_mut(1) {
                r["status"] = json!("maybe");
            }
        }
        S::ExtraIds => {
            if let Some(first) = results.first().cloned() {
                results.push(first);
            }
            results.push(
                json!({"id": "zz9", "status": "ok", "boxes": [{"box": [0.1, 0.1, 0.4, 0.4]}]}),
            );
        }
        S::PointsOnly => {
            for r in &mut results {
                r["boxes"] = json!([]);
                r["points"] = json!([[0.5, 0.5], [0.25, 0.75]]);
            }
        }
        S::Empty => {
            for r in &mut results {
                *r = json!({"id": r["id"], "status": "empty", "boxes": []});
            }
        }
        S::MalformedBoxes => {
            if let Some(r) = results.get_mut(0) {
                r["boxes"] = json!([
                    {"box": [0.1, 0.1, 0.5]},
                    {"box": ["a", 0.1, 0.5, 0.5]},
                    {"nobox": 1},
                    {"box": [0.1, 0.1, 0.5, 0.5], "score": 1.5},
                    {"box": [0.1, 0.2, 0.6, 0.7], "score": -0.1, "text": 5},
                ]);
                r["points"] = json!([[0.5], [0.1, 0.2], "x"]);
            }
        }
        S::SameBox => {
            let mut n = 0;
            for (r, q) in results.iter_mut().zip(queries) {
                if q.kind == "term" || q.kind == "custom" {
                    let score = (0.9 - 0.1 * f64::from(n)).max(0.5);
                    r["boxes"] = json!([{"box": [0.25, 0.2, 0.65, 0.7], "score": score}]);
                    n += 1;
                }
            }
        }
        S::TooManyBoxes => {
            if let Some(r) = results.get_mut(0) {
                let boxes: Vec<Value> = (0..20)
                    .map(|j| {
                        let (x, y) = (0.2 * f64::from(j % 5), 0.25 * f64::from(j / 5));
                        json!({"box": [x, y, x + 0.18, y + 0.22], "score": 0.9})
                    })
                    .collect();
                r["boxes"] = json!(boxes);
            }
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenario_colors_are_distinct_and_far_apart() {
        let mut colors: Vec<[u8; 3]> = LlmScenario::ALL[1..].iter().map(|s| s.color()).collect();
        colors.extend(RegionScenario::ALL[1..].iter().map(|s| s.color()));
        for (i, a) in colors.iter().enumerate() {
            assert!(a[0] != a[1] || a[1] != a[2], "{a:?} is grey");
            for b in &colors[i + 1..] {
                assert_ne!(a, b);
            }
        }
        for s in LlmScenario::ALL {
            assert_eq!(LlmScenario::from_color(s.color()), s);
            // JPEG 的少量偏差仍然匹配
            let [r, g, b] = s.color();
            assert_eq!(
                LlmScenario::from_color([r.saturating_add(6), g.saturating_sub(5), b]),
                s
            );
        }
        for s in RegionScenario::ALL {
            assert_eq!(RegionScenario::from_color(s.color()), s);
        }
        assert_eq!(LlmScenario::from_color([0, 0, 0]), LlmScenario::Default);
        assert_eq!(
            LlmScenario::from_color([255, 255, 255]),
            LlmScenario::Default
        );
    }

    fn prompt() -> Vec<String> {
        vec![
            "You are a careful annotator.".into(),
            concat!(
                "Describe the image.\nReferences:\n",
                r#"{"terms":[{"name":"red_umbrella","wording":"red umbrella"},{"name":"wooden_table","wording":"wooden table"}],"#,
                r#""regions":[{"id":"R1","label":"object","terms":["red_umbrella"],"box":[360,120,610,540]}]}"#,
                "\nReply with JSON."
            )
            .into(),
        ]
    }

    #[test]
    fn default_reply_links_every_reference_term() {
        let v: Value =
            serde_json::from_str(&llm_content(LlmScenario::Default, &prompt(), false)).unwrap();
        let nl = v["nl"].as_str().unwrap();
        assert!(nl.len() >= 40);
        assert_eq!(
            nl,
            "The picture shows red umbrella and wooden table in a calm, evenly lit scene."
        );
        assert_eq!(
            v["links"],
            json!([
                {"text": "red umbrella", "terms": ["red_umbrella"], "region": "R1"},
                {"text": "wooden table", "terms": ["wooden_table"], "region": null},
            ])
        );
        assert_eq!(v["disagreements"], json!([]));
        for l in v["links"].as_array().unwrap() {
            assert!(nl.contains(l["text"].as_str().unwrap()));
        }
        // 没有 References：一段描述，没有链接
        let v: Value =
            serde_json::from_str(&llm_content(LlmScenario::Default, &[], false)).unwrap();
        assert!(v["nl"].as_str().unwrap().len() >= 40);
        assert_eq!(v["links"], json!([]));
    }

    #[test]
    fn scenarios_change_the_reply() {
        let p = prompt();
        let c = |s| llm_content(s, &p, false);
        assert!(serde_json::from_str::<Value>(&c(LlmScenario::NotJson)).is_err());
        assert!(c(LlmScenario::Fenced).starts_with("```json\n"));
        assert!(c(LlmScenario::Bom).starts_with('\u{feff}'));
        assert!(c(LlmScenario::ShuffledKeys).starts_with("{\"disagreements\""));
        assert!(serde_json::from_str::<Value>(&c(LlmScenario::TruncatedJson)).is_err());
        assert!(c(LlmScenario::NonUtf8).contains(NON_UTF8_MARK));
        assert!(serde_json::from_str::<Value>(&c(LlmScenario::FixOnRepair)).is_err());
        assert!(
            serde_json::from_str::<Value>(&llm_content(LlmScenario::FixOnRepair, &p, true)).is_ok()
        );
        let v: Value = serde_json::from_str(&c(LlmScenario::CaseAndSpace)).unwrap();
        assert_eq!(v["links"][0]["text"], "Red  Umbrella");
        let v: Value = serde_json::from_str(&c(LlmScenario::AliasTerm)).unwrap();
        assert_eq!(v["links"][0]["terms"], json!(["red umbrella"]));
        let v: Value = serde_json::from_str(&c(LlmScenario::UnknownRegion)).unwrap();
        assert_eq!(v["links"][0]["region"], "R99");
        let v: Value = serde_json::from_str(&c(LlmScenario::DisagreeReferenced)).unwrap();
        assert_eq!(v["disagreements"][0]["term"], "red_umbrella");
        let v: Value = serde_json::from_str(&c(LlmScenario::TooManyLinks)).unwrap();
        assert_eq!(v["links"].as_array().unwrap().len(), 600);
        let v: Value = serde_json::from_str(&c(LlmScenario::Nested)).unwrap();
        assert_eq!(v["links"][0]["text"], "red umbrella stand");
        // 没有 References 时用 red_umbrella
        let v: Value =
            serde_json::from_str(&llm_content(LlmScenario::UnknownTerm, &[], false)).unwrap();
        assert_eq!(v["links"][0]["terms"], json!(["nonexistent_term"]));
    }
}
