//! 片段对齐与表面补链（docs/01 §2.2、docs/05 §6.3）：纯函数。
//!
//! 不采信模型给出的下标：模型只返回片段文字与它指向的词条、区域，区间由这里确定性地算出。
//!
//! 1. 按返回顺序逐条在 NL 中查找，查找起点单调前进：每条链接从上一条对齐的链接的起点开始找（嵌套的短链接
//!    因此能找到）；同一段文字出现多次时，第 k 条同样文字的链接对应第 k 次出现（已被前面同样文字的链接用掉的
//!    出现跳过）；没有更多的出现时并入前一条同样文字的链接（同一区间合并词条），不算未对齐；
//! 2. 依次尝试：原样匹配 → 逐字符的简单小写匹配（小写后不是单个字符的字符保持原样，区间因此能映射回原文）→
//!    小写且空白规范化后匹配（连续空白当作一个空格，片段去掉首尾空白）。区间始终指向原文；仍找不到的丢弃，计入
//!    unaligned；
//! 3. 引用：词条按名称或别名解析为本次参考的词条或基准 / 本次提议中的词条，区域按 `R<n>` 解析为本次参考的
//!    区域条目；无法解析的引用去掉，去掉后既没有词条也没有条目的链接丢弃，计入 unresolved；
//! 4. 同一区间的链接合并词条（至多 16 个）；与已保留的链接部分交叉的后一条丢弃，计入 crossing；
//! 5. 表面补链（`origin: surface`）：参考词条与基准 tags 的表面形式（名称、去掉限定词的名称、全 ASCII 的别名，
//!    下划线换成空格，至少 2 个字母或数字）按词边界、不区分大小写匹配，最后一个词允许 `s` / `es` 复数；长的形式
//!    先匹配；已被一条含该词条的链接覆盖、或会造成交叉的不加；区间与已有链接相同时把词条并入该链接；
//! 6. 单位是 UTF-16 码元；结果按 (start 升序, end 降序) 排序，至多 300 条。

use std::collections::HashMap;

use crate::{
    LinkDrops, LinkOrigin, MAX_LINK_TERMS, MAX_NL_LINKS, NlLink, sort_links, spans_cross,
    strip_qualifier,
};

/// 模型给出的一条链接（解析之后，下标未知）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelLink {
    pub text: String,
    pub terms: Vec<String>,
    /// 规范化为 `R<n>` 的区域引用；None 表示没有
    pub region: Option<String>,
}

/// 引用的解析表：词条名或别名 → 词条名，区域 `R<n>` → 条目 id。
#[derive(Clone, Debug, Default)]
pub struct LinkRefs {
    names: HashMap<String, String>,
    folded: HashMap<String, Option<String>>,
    regions: HashMap<String, String>,
}

impl LinkRefs {
    /// 登记一个词条（名称与别名都解析为它）。先登记的优先：同名的后来者不覆盖。
    pub fn add_term(&mut self, name: &str, aliases: &[String]) {
        for key in std::iter::once(name).chain(aliases.iter().map(String::as_str)) {
            self.names
                .entry(key.to_string())
                .or_insert_with(|| name.to_string());
            // 只差大小写的写法：唯一时才能解析
            match self.folded.entry(key.to_lowercase()) {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(Some(name.to_string()));
                }
                std::collections::hash_map::Entry::Occupied(mut o) => {
                    if o.get().as_deref() != Some(name) {
                        o.insert(None);
                    }
                }
            }
        }
    }

    /// 登记一个区域：`R<n>` → 条目 id。
    pub fn add_region(&mut self, reference: &str, item_id: &str) {
        self.regions
            .insert(reference.to_string(), item_id.to_string());
    }

    /// 名称或别名解析为词条名：先原样，再按小写（只差大小写的写法唯一时）。
    pub fn term(&self, raw: &str) -> Option<&str> {
        let raw = raw.trim();
        if let Some(n) = self.names.get(raw) {
            return Some(n);
        }
        self.folded.get(&raw.to_lowercase())?.as_deref()
    }

    pub fn region(&self, reference: &str) -> Option<&str> {
        self.regions.get(reference).map(String::as_str)
    }
}

/// 对齐的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Aligned {
    /// 保留的模型链接（origin = model），按 (start 升序, end 降序)
    pub links: Vec<NlLink>,
    pub dropped: LinkDrops,
}

/// 一个字符（查找用的折叠形式）与它在原文中的字节区间。
#[derive(Clone, Copy)]
struct Unit {
    ch: char,
    start: usize,
    end: usize,
}

/// 简单小写：小写后是单个字符时取它，否则保持原样（保证一一对应）。
fn fold(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

/// 三种查找方式的折叠序列。
fn units(s: &str, lowercase: bool, collapse_ws: bool) -> Vec<Unit> {
    let mut out: Vec<Unit> = Vec::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        let end = i + c.len_utf8();
        if collapse_ws && c.is_whitespace() {
            if let Some(last) = out.last_mut()
                && last.ch == ' '
                && last.end == i
                && s[last.start..last.end].chars().all(char::is_whitespace)
            {
                last.end = end;
                continue;
            }
            out.push(Unit {
                ch: ' ',
                start: i,
                end,
            });
            continue;
        }
        out.push(Unit {
            ch: if lowercase { fold(c) } else { c },
            start: i,
            end,
        });
    }
    out
}

fn pattern(text: &str, lowercase: bool, collapse_ws: bool) -> Vec<char> {
    let text = if collapse_ws { text.trim() } else { text };
    units(text, lowercase, collapse_ws)
        .into_iter()
        .map(|u| u.ch)
        .collect()
}

/// 在 `hay` 中从字节位置 `from` 起找 `pat` 的全部出现（字节区间）。
fn occurrences(hay: &[Unit], pat: &[char], from: usize) -> Vec<(usize, usize)> {
    if pat.is_empty() || pat.len() > hay.len() {
        return Vec::new();
    }
    let first = hay.partition_point(|u| u.start < from);
    let mut out = Vec::new();
    for i in first..=hay.len() - pat.len() {
        if hay[i..i + pat.len()]
            .iter()
            .zip(pat)
            .all(|(u, c)| u.ch == *c)
        {
            out.push((hay[i].start, hay[i + pat.len() - 1].end));
        }
    }
    out
}

/// 字节下标 → UTF-16 下标的换算表（下标为字节位置，只在字符边界上有意义）。
fn utf16_index(s: &str) -> Vec<u32> {
    let mut out = vec![0u32; s.len() + 1];
    let mut at = 0u32;
    for (i, c) in s.char_indices() {
        out[i] = at;
        at += c.len_utf16() as u32;
    }
    out[s.len()] = at;
    out
}

struct Haystacks {
    exact: Vec<Unit>,
    lower: Vec<Unit>,
    spaced: Vec<Unit>,
}

impl Haystacks {
    fn new(nl: &str) -> Self {
        Self {
            exact: units(nl, false, false),
            lower: units(nl, true, false),
            spaced: units(nl, true, true),
        }
    }

    /// 依次用三种方式查找，返回第一种有结果的方式下、从 `from` 起的全部出现，以及所用的方式。
    fn find_all(&self, text: &str, from: usize) -> (Vec<(usize, usize)>, Level) {
        for level in Level::ALL {
            let (lower, ws) = level.flags();
            let hay = match level {
                Level::Exact => &self.exact,
                Level::Lower => &self.lower,
                Level::Spaced => &self.spaced,
            };
            let found = occurrences(hay, &pattern(text, lower, ws), from);
            if !found.is_empty() {
                return (found, level);
            }
        }
        (Vec::new(), Level::Exact)
    }
}

/// 匹配的方式（规范化的程度）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    /// 原样
    Exact,
    /// 逐字符简单小写
    Lower,
    /// 小写，连续空白当一个空格（去首尾空白）
    Spaced,
}

impl Level {
    const ALL: [Level; 3] = [Level::Exact, Level::Lower, Level::Spaced];

    /// (小写, 合并空白)
    fn flags(self) -> (bool, bool) {
        match self {
            Level::Exact => (false, false),
            Level::Lower => (true, false),
            Level::Spaced => (true, true),
        }
    }

    /// 两段文字在这种方式下是否相同。
    fn same(self, a: &str, b: &str) -> bool {
        let (lower, ws) = self.flags();
        a == b || pattern(a, lower, ws) == pattern(b, lower, ws)
    }
}

/// 把模型给出的链接对齐到 NL（`nl` 为将要保存的 NL 原文）。
pub fn align_links(nl: &str, model: &[ModelLink], refs: &LinkRefs) -> Aligned {
    let hay = Haystacks::new(nl);
    let to16 = utf16_index(nl);
    let mut dropped = LinkDrops::default();
    let mut cursor = 0usize;
    // 已用掉的 (片段文字, 字节区间)
    let mut used: Vec<(&str, (usize, usize))> = Vec::new();
    let mut kept: Vec<NlLink> = Vec::new();
    for link in model {
        let (found, level) = hay.find_all(&link.text, cursor);
        // 已用掉的出现按命中所用的方式比较文字：只差大小写或空白的两条链接对应不同的出现
        let fresh = found.iter().copied().find(|span| {
            !used
                .iter()
                .any(|(t, s)| s == span && level.same(t, &link.text))
        });
        // 从游标起没有任何出现时，按最宽的方式认定「同样文字」
        let merge_level = if found.is_empty() {
            Level::Spaced
        } else {
            level
        };
        let span = match fresh {
            Some(span) => span,
            // 没有更多的出现：并入前一条同样文字的链接
            None => match used
                .iter()
                .rev()
                .find(|(t, _)| merge_level.same(t, &link.text))
            {
                Some((_, span)) => *span,
                None => {
                    dropped.unaligned += 1;
                    continue;
                }
            },
        };
        let mut terms: Vec<String> = Vec::new();
        for raw in &link.terms {
            if let Some(name) = refs.term(raw)
                && !terms.iter().any(|t| t == name)
            {
                terms.push(name.to_string());
            }
        }
        terms.truncate(MAX_LINK_TERMS);
        let item = link
            .region
            .as_deref()
            .and_then(|r| refs.region(r))
            .map(str::to_string);
        if terms.is_empty() && item.is_none() {
            dropped.unresolved += 1;
            continue;
        }
        if fresh.is_some() {
            cursor = span.0;
            used.push((&link.text, span));
        }
        let span16 = [to16[span.0], to16[span.1]];
        if let Some(same) = kept.iter_mut().find(|l| l.span == span16) {
            // 同一区间指向不同的条目：保留第一个，这一条按交叉丢弃
            if let (Some(a), Some(b)) = (&same.item, &item)
                && a != b
            {
                dropped.crossing += 1;
                continue;
            }
            for t in terms {
                if !same.terms.contains(&t) && same.terms.len() < MAX_LINK_TERMS {
                    same.terms.push(t);
                }
            }
            if same.item.is_none() {
                same.item = item;
            }
            continue;
        }
        if kept.iter().any(|l| spans_cross(l.span, span16)) {
            dropped.crossing += 1;
            continue;
        }
        kept.push(NlLink {
            span: span16,
            terms,
            item,
            origin: LinkOrigin::Model,
        });
    }
    sort_links(&mut kept);
    Aligned {
        links: kept,
        dropped,
    }
}

/// 表面补链的一个词条：名称与别名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceTerm {
    pub name: String,
    pub aliases: Vec<String>,
}

/// 词条的表面形式（去重，下划线换成空格，连续空白合并）：名称、去掉限定词的名称、全 ASCII 的别名；至少 2 个
/// 字母或数字。
pub fn surface_forms(term: &SurfaceTerm) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let candidates = [term.name.as_str(), strip_qualifier(&term.name)]
        .into_iter()
        .chain(
            term.aliases
                .iter()
                .map(String::as_str)
                .filter(|a| a.is_ascii()),
        );
    for raw in candidates {
        let form = raw
            .replace('_', " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if form.chars().filter(|c| c.is_alphanumeric()).count() >= 2 && !out.contains(&form) {
            out.push(form);
        }
    }
    out
}

/// 字节位置 `at` 是否是词边界（两侧不同时是字母或数字）。
fn word_boundary(nl: &str, at: usize) -> bool {
    let before = nl[..at]
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric);
    let after = nl[at..].chars().next().is_some_and(char::is_alphanumeric);
    !(before && after)
}

/// 表面形式在 NL 中的全部出现（字节区间；不区分大小写，按词边界，最后一个词允许 `s` / `es` 复数）。
fn surface_matches(nl: &str, lower: &[Unit], form: &str) -> Vec<(usize, usize)> {
    let pat = pattern(form, true, false);
    let mut out = Vec::new();
    for (s, e) in occurrences(lower, &pat, 0) {
        if !word_boundary(nl, s) {
            continue;
        }
        let end = [e, e + 1, e + 2].into_iter().find(|&end| {
            end <= nl.len()
                && nl.is_char_boundary(end)
                && match end - e {
                    0 => true,
                    1 => nl[e..end].eq_ignore_ascii_case("s"),
                    _ => nl[e..end].eq_ignore_ascii_case("es"),
                }
                && word_boundary(nl, end)
        });
        if let Some(end) = end {
            out.push((s, end));
        }
    }
    out
}

/// 在已有的链接上补上表面形式的链接（返回全部链接，按 (start 升序, end 降序)，至多 300 条）。
pub fn surface_links(nl: &str, existing: Vec<NlLink>, terms: &[SurfaceTerm]) -> Vec<NlLink> {
    let lower = units(nl, true, false);
    let to16 = utf16_index(nl);
    let mut forms: Vec<(String, &str)> = terms
        .iter()
        .flat_map(|t| {
            surface_forms(t)
                .into_iter()
                .map(move |f| (f, t.name.as_str()))
        })
        .collect();
    // 长的形式先匹配；同样长时按形式、词条名，保证确定性
    forms.sort_by(|a, b| {
        b.0.chars()
            .count()
            .cmp(&a.0.chars().count())
            .then_with(|| a.0.cmp(&b.0))
            .then_with(|| a.1.cmp(b.1))
    });
    forms.dedup();
    let mut links = existing;
    for (form, name) in &forms {
        for (s, e) in surface_matches(nl, &lower, form) {
            let span = [to16[s], to16[e]];
            let covered = links.iter().any(|l| {
                l.span[0] <= span[0] && span[1] <= l.span[1] && l.terms.iter().any(|t| t == name)
            });
            if covered {
                continue;
            }
            if let Some(same) = links.iter_mut().find(|l| l.span == span) {
                if same.terms.len() < MAX_LINK_TERMS {
                    same.terms.push(name.to_string());
                }
                continue;
            }
            if links.len() >= MAX_NL_LINKS || links.iter().any(|l| spans_cross(l.span, span)) {
                continue;
            }
            links.push(NlLink {
                span,
                terms: vec![name.to_string()],
                item: None,
                origin: LinkOrigin::Surface,
            });
        }
    }
    sort_links(&mut links);
    links
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ml(text: &str, terms: &[&str], region: Option<&str>) -> ModelLink {
        ModelLink {
            text: text.into(),
            terms: terms.iter().map(|t| t.to_string()).collect(),
            region: region.map(str::to_string),
        }
    }

    fn refs() -> LinkRefs {
        let mut r = LinkRefs::default();
        r.add_term("long_hair", &["longhair".into()]);
        r.add_term("silver_hair", &[]);
        r.add_term("red_umbrella", &[]);
        r.add_term("umbrella", &["parasol".into()]);
        r.add_term("cat", &[]);
        r.add_term("1girl", &[]);
        r.add_term("雨", &[]);
        r.add_region("R1", "it_aaa");
        r.add_region("R2", "it_bbb");
        r
    }

    /// 区间对应的原文。
    fn text_of(nl: &str, l: &NlLink) -> String {
        let u: Vec<u16> = nl.encode_utf16().collect();
        String::from_utf16(&u[l.span[0] as usize..l.span[1] as usize]).unwrap()
    }

    fn texts(nl: &str, links: &[NlLink]) -> Vec<String> {
        links.iter().map(|l| text_of(nl, l)).collect()
    }

    #[test]
    fn exact_case_and_whitespace_matching() {
        let nl = "A girl with Long  Silver hair holds a red umbrella.";
        let a = align_links(
            nl,
            &[
                ml("Long  Silver hair", &["long_hair"], None),
                // 空白规范化后与上一条是同一区间：合并词条
                ml("long silver hair", &["silver_hair"], None),
                ml("RED UMBRELLA", &["red_umbrella"], Some("R1")),
            ],
            &refs(),
        );
        assert_eq!(a.dropped, LinkDrops::default());
        assert_eq!(texts(nl, &a.links), ["Long  Silver hair", "red umbrella"]);
        assert_eq!(a.links[0].terms, ["long_hair", "silver_hair"]);
        assert_eq!(a.links[1].item.as_deref(), Some("it_aaa"));
        assert!(a.links.iter().all(|l| l.origin == LinkOrigin::Model));
    }

    #[test]
    fn repeated_phrases_follow_their_order() {
        let nl = "a cat sits by a cat and another cat";
        let a = align_links(
            nl,
            &[
                ml("a cat", &["cat"], Some("R1")),
                ml("a cat", &["cat"], Some("R2")),
                ml("cat", &["cat"], None),
            ],
            &refs(),
        );
        assert_eq!(a.dropped, LinkDrops::default());
        let spans: Vec<[u32; 2]> = a.links.iter().map(|l| l.span).collect();
        assert_eq!(
            spans,
            [[0, 5], [14, 19], [16, 19]],
            "第 k 条对应第 k 次出现；嵌套的从起点找"
        );
        assert_eq!(a.links[1].item.as_deref(), Some("it_bbb"));
        // 同样的文字没有更多的出现：并入前一条（同一区间合并词条）
        let b = align_links(
            "long silver hair",
            &[
                ml("long silver hair", &["long_hair"], None),
                ml("long silver hair", &["silver_hair"], None),
            ],
            &refs(),
        );
        assert_eq!(b.links.len(), 1);
        assert_eq!(b.links[0].terms, ["long_hair", "silver_hair"]);
        assert_eq!(b.dropped, LinkDrops::default());
        // 顺序颠倒：起点单调前进，前面的片段找不到
        let c = align_links(
            "a girl with long hair",
            &[
                ml("long hair", &["long_hair"], None),
                ml("a girl", &["1girl"], None),
            ],
            &refs(),
        );
        assert_eq!(c.dropped.unaligned, 1);
    }

    #[test]
    fn used_occurrences_compare_at_the_matching_level() {
        // 两条只差大小写的链接都按小写命中：对应第一次与第二次出现，不落到同一处
        let nl = "Red umbrella here, red umbrella there";
        let a = align_links(
            nl,
            &[
                ml("RED UMBRELLA", &["red_umbrella"], Some("R1")),
                ml("Red Umbrella", &["red_umbrella"], Some("R2")),
            ],
            &refs(),
        );
        assert_eq!(a.dropped, LinkDrops::default());
        let spans: Vec<[u32; 2]> = a.links.iter().map(|l| l.span).collect();
        assert_eq!(spans, [[0, 12], [19, 31]]);
        let items: Vec<Option<&str>> = a.links.iter().map(|l| l.item.as_deref()).collect();
        assert_eq!(items, [Some("it_aaa"), Some("it_bbb")]);

        // 并入同一区间时指向不同的条目：保留第一个，后一条计入交叉
        let b = align_links(
            "a red umbrella",
            &[
                ml("red umbrella", &["red_umbrella"], Some("R1")),
                ml("Red umbrella", &["umbrella"], Some("R2")),
            ],
            &refs(),
        );
        assert_eq!(b.links.len(), 1);
        assert_eq!(b.links[0].item.as_deref(), Some("it_aaa"));
        assert_eq!(b.links[0].terms, ["red_umbrella"]);
        assert_eq!(
            b.dropped,
            LinkDrops {
                unaligned: 0,
                unresolved: 0,
                crossing: 1
            }
        );
    }

    #[test]
    fn unresolved_and_crossing_are_counted() {
        let nl = "A girl with long silver hair.";
        let a = align_links(
            nl,
            &[
                ml("girl with long", &["1girl"], None),
                ml("long silver", &["long_hair"], None),
                ml("silver hair", &["nonexistent"], Some("R99")),
                ml("hair", &["LongHair", "longhair"], None),
                ml("not in text", &["cat"], None),
                ml("", &["cat"], None),
            ],
            &refs(),
        );
        assert_eq!(
            a.dropped,
            LinkDrops {
                unaligned: 2,
                unresolved: 1,
                crossing: 1
            }
        );
        assert_eq!(texts(nl, &a.links), ["girl with long", "hair"]);
        assert_eq!(a.links[1].terms, ["long_hair"], "按小写与别名解析，去重");
    }

    #[test]
    fn emoji_and_cjk_use_utf16_units() {
        let nl = "🙂 A cat under 雨 and a red umbrella 🙂.";
        let a = align_links(
            nl,
            &[
                ml("cat", &["cat"], None),
                ml("雨", &["雨"], None),
                ml("red umbrella", &["red_umbrella"], None),
            ],
            &refs(),
        );
        assert_eq!(texts(nl, &a.links), ["cat", "雨", "red umbrella"]);
        assert_eq!(a.links[0].span, [5, 8], "emoji 占 2 个码元");
    }

    #[test]
    fn folding_keeps_one_to_one_mapping() {
        // 「İ」小写后是两个字符：保持原样；「Σ」→「σ」
        let nl = "İstanbul ΣΑΣ and cat";
        let a = align_links(
            nl,
            &[ml("σασ", &["cat"], None), ml("CAT", &["cat"], None)],
            &refs(),
        );
        assert_eq!(texts(nl, &a.links), ["ΣΑΣ", "cat"]);
    }

    #[test]
    fn surface_forms_and_matching() {
        let term = |name: &str, aliases: &[&str]| SurfaceTerm {
            name: name.into(),
            aliases: aliases.iter().map(|a| a.to_string()).collect(),
        };
        assert_eq!(
            surface_forms(&term("hatsune_miku_(cosplay)", &["初音ミク", "miku"])),
            ["hatsune miku (cosplay)", "hatsune miku", "miku"]
        );
        assert!(
            surface_forms(&term("x", &["^_^"])).is_empty(),
            "至少 2 个字母或数字"
        );

        let nl = "Two cats and a red umbrella; the umbrellas, Umbrella. Catsup! Miku waves.";
        let model = vec![NlLink {
            span: [15, 27],
            terms: vec!["red_umbrella".into()],
            item: Some("it_aaa".into()),
            origin: LinkOrigin::Model,
        }];
        let links = surface_links(
            nl,
            model,
            &[
                term("cat", &[]),
                term("umbrella", &[]),
                term("red_umbrella", &[]),
                term("hatsune_miku", &["miku"]),
            ],
        );
        let shown: Vec<(String, Vec<String>, LinkOrigin)> = links
            .iter()
            .map(|l| (text_of(nl, l), l.terms.clone(), l.origin))
            .collect();
        assert_eq!(
            shown,
            vec![
                ("cats".into(), vec!["cat".into()], LinkOrigin::Surface),
                (
                    "red umbrella".into(),
                    vec!["red_umbrella".into()],
                    LinkOrigin::Model
                ),
                (
                    "umbrella".into(),
                    vec!["umbrella".into()],
                    LinkOrigin::Surface
                ),
                (
                    "umbrellas".into(),
                    vec!["umbrella".into()],
                    LinkOrigin::Surface
                ),
                (
                    "Umbrella".into(),
                    vec!["umbrella".into()],
                    LinkOrigin::Surface
                ),
                (
                    "Miku".into(),
                    vec!["hatsune_miku".into()],
                    LinkOrigin::Surface
                ),
            ],
            "Catsup 不在词边界上；已被含该词条的链接覆盖的不加"
        );
    }

    #[test]
    fn surface_links_merge_same_span_and_skip_crossing() {
        let nl = "long silver hair";
        let model = vec![NlLink {
            span: [0, 11],
            terms: vec!["long_hair".into()],
            item: None,
            origin: LinkOrigin::Model,
        }];
        let term = |name: &str| SurfaceTerm {
            name: name.into(),
            aliases: vec![],
        };
        let links = surface_links(
            nl,
            model,
            &[term("silver_hair"), term("long_silver"), term("hair")],
        );
        let shown: Vec<(String, Vec<String>)> = links
            .iter()
            .map(|l| (text_of(nl, l), l.terms.clone()))
            .collect();
        assert_eq!(
            shown,
            vec![
                (
                    "long silver".into(),
                    vec!["long_hair".into(), "long_silver".into()]
                ),
                ("hair".into(), vec!["hair".into()]),
            ],
            "silver hair 与 long silver 交叉，不加；同一区间并入"
        );
    }
}
