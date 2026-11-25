//! NL 语言检测（docs/plans/M2a-annotation.md §3.5.7）。
//!
//! 纯函数，不做 IO。前 5 步只遍历字符、不分配内存；只有落到第 6 步时才调用 `whatlang`。
//!
//! 按 B9 的 fixture 实测，与 §3.5.7 原文相比有两处细化：
//! - 第 5 步：a、an、in、on 等词在其它常见拉丁文字语言中也是高频词（葡语冠词 a，德语 in、an……），
//!   只靠这类词凑够 15% 的文本不直接判为英语，继续交给第 6 步；
//! - 第 6 步：`is_reliable()` 衡量的是第一名与第二名的差距，而西、葡、意等近亲语言之间常常分不开，
//!   第一名不可靠但明显不是英语。所以第一名不可靠时，去掉它的近亲语言再判断一次。

use std::sync::LazyLock;

use descrit_domain::NlVerdict;
use whatlang::{Detector, Lang};

/// 第 6 步的候选：常见的拉丁文字语言。
///
/// 不含瑞典语、丹麦语、挪威语：whatlang 常把英文 tag 列表（`1girl, solo, long_hair, …`）
/// 判为这几种语言。
const CANDIDATES: [Lang; 18] = [
    Lang::Eng,
    Lang::Fra,
    Lang::Spa,
    Lang::Ita,
    Lang::Por,
    Lang::Cat,
    Lang::Ron,
    Lang::Deu,
    Lang::Nld,
    Lang::Pol,
    Lang::Ces,
    Lang::Slk,
    Lang::Hrv,
    Lang::Hun,
    Lang::Fin,
    Lang::Tur,
    Lang::Vie,
    Lang::Ind,
];

/// whatlang 在组内常常分不开的近亲语言。英语不与任何语言同组。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Family {
    Romance,
    ContinentalGermanic,
    WestSlavic,
}

fn family(lang: Lang) -> Option<Family> {
    match lang {
        Lang::Fra | Lang::Spa | Lang::Ita | Lang::Por | Lang::Cat | Lang::Ron => {
            Some(Family::Romance)
        }
        Lang::Deu | Lang::Nld => Some(Family::ContinentalGermanic),
        Lang::Pol | Lang::Ces | Lang::Slk => Some(Family::WestSlavic),
        _ => None,
    }
}

static DETECTOR: LazyLock<Detector> =
    LazyLock::new(|| Detector::with_allowlist(CANDIDATES.to_vec()));

/// 每个有近亲的候选语言一个检测器：候选中去掉它的近亲（保留它自己）。
static WITHOUT_SIBLINGS: LazyLock<Vec<(Lang, Detector)>> = LazyLock::new(|| {
    CANDIDATES
        .iter()
        .filter_map(|&lang| {
            let f = family(lang)?;
            let list = CANDIDATES
                .iter()
                .copied()
                .filter(|&c| c == lang || family(c) != Some(f))
                .collect();
            Some((lang, Detector::with_allowlist(list)))
        })
        .collect()
});

/// docs/plans/M2a-annotation.md §3.5.7
pub fn nl_language(text: &str) -> NlVerdict {
    // 1. 统计字母（汉字、假名等也算字母）
    let mut letters = 0usize;
    let mut non_latin = 0usize;
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        letters += 1;
        if !is_latin(c) {
            non_latin += 1;
        }
    }
    if letters < 4 {
        return NlVerdict::Undetermined;
    }
    // 2. 非拉丁字母占比 > 20%；放在长度检查之前，短的中文、日文也会被提示
    if non_latin * 5 > letters {
        return NlVerdict::NotEnglish;
    }
    // 3.
    if letters < 12 {
        return NlVerdict::Undetermined;
    }
    // 4. 按非字母切词（保留撇号）
    let mut words = 0usize;
    let mut hits = 0usize;
    let mut english_only = false;
    for word in split_words(text) {
        words += 1;
        match function_word(word) {
            Some(FunctionWord::Shared) => hits += 1,
            Some(FunctionWord::EnglishOnly) => {
                hits += 1;
                english_only = true;
            }
            None => {}
        }
    }
    if words < 3 {
        return NlVerdict::Undetermined;
    }
    // 5. 功能词占比 ≥ 15%，且其中至少有一个英语独有的功能词
    if english_only && hits * 20 >= words * 3 {
        return NlVerdict::English;
    }
    // 6.
    by_whatlang(text)
}

/// 第 6 步：在候选语言中判断。
fn by_whatlang(text: &str) -> NlVerdict {
    let Some(info) = DETECTOR.detect(text) else {
        return NlVerdict::Undetermined;
    };
    let lang = info.lang();
    if lang == Lang::Eng {
        return NlVerdict::English;
    }
    if info.is_reliable() {
        return NlVerdict::NotEnglish;
    }
    // 第一名不可靠时，去掉它的近亲再判断：近亲之间分不开，不影响“不是英语”的结论
    let Some((_, detector)) = WITHOUT_SIBLINGS.iter().find(|(l, _)| *l == lang) else {
        return NlVerdict::Undetermined;
    };
    match detector.detect(text) {
        Some(again) if again.lang() == lang && again.is_reliable() => NlVerdict::NotEnglish,
        _ => NlVerdict::Undetermined,
    }
}

/// 拉丁字母：U+0041–U+024F 与 U+1E00–U+1EFF（只对字母调用）。
fn is_latin(c: char) -> bool {
    matches!(c, '\u{0041}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}')
}

fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '\u{2019}')
}

/// 按非字母切词，撇号算词的一部分；去掉词首尾的撇号，跳过空词。
fn split_words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphabetic() || is_apostrophe(c)))
        .map(|w| w.trim_matches(is_apostrophe))
        .filter(|w| !w.is_empty())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FunctionWord {
    /// 在其它常见拉丁文字语言中也是高频词
    Shared,
    EnglishOnly,
}

/// 功能词表中最长的词（字节数）。
const MAX_FUNCTION_WORD_LEN: usize = 8;

/// 英语功能词（不区分大小写，`’` 视同 `'`）。表中都是 ASCII 词，含其它字母的词直接不算。
///
/// 刻意不收与其它常见语言高频词同形的词：die、am、was、so（德）、do、no、as（葡）、me、i、
/// or、per 等。
fn function_word(word: &str) -> Option<FunctionWord> {
    let mut buf = [0u8; MAX_FUNCTION_WORD_LEN];
    let mut len = 0;
    for c in word.chars() {
        if len == MAX_FUNCTION_WORD_LEN {
            return None;
        }
        buf[len] = match c {
            'a'..='z' => c as u8,
            'A'..='Z' => c.to_ascii_lowercase() as u8,
            '\'' | '\u{2019}' => b'\'',
            _ => return None,
        };
        len += 1;
    }
    match &buf[..len] {
        // a（法、西、意、葡；捷、斯“和”）、an（德）、in（德、意、荷；斯洛文尼亚“和”）、
        // on（法；波、捷“他”）、is（荷）、to（波、捷、克“这”）、her（丹、挪“这里”）、
        // for（丹、挪）、by（北欧“城镇”）、over（荷、丹、挪）、under（瑞、丹、挪）
        b"a" | b"an" | b"in" | b"on" | b"is" | b"to" | b"her" | b"for" | b"by" | b"over"
        | b"under" => Some(FunctionWord::Shared),
        // 冠词、限定词
        b"the" | b"this" | b"that" | b"these" | b"those" | b"its" | b"their" | b"each"
        | b"every" | b"some" | b"both" | b"another"
        // 代词
        | b"he" | b"she" | b"it" | b"they" | b"them" | b"him" | b"his" | b"who" | b"which"
        | b"whose" | b"there" | b"it's" | b"he's" | b"she's" | b"there's" | b"they're"
        // 介词
        | b"of" | b"at" | b"with" | b"without" | b"from" | b"into" | b"onto" | b"above"
        | b"below" | b"behind" | b"beside" | b"between" | b"through" | b"across"
        | b"around" | b"along" | b"against" | b"toward" | b"towards" | b"near" | b"next"
        | b"inside" | b"outside" | b"beneath" | b"upon" | b"within" | b"up" | b"out"
        | b"off" | b"down" | b"about" | b"after" | b"before"
        // 连词
        | b"and" | b"but" | b"while" | b"where" | b"when" | b"than"
        // 描述里常见的动词
        | b"are" | b"be" | b"being" | b"been" | b"has" | b"have" | b"wearing" | b"holding"
        | b"sitting" | b"standing" | b"looking" | b"lying" | b"wears" | b"holds" | b"sits"
        | b"stands" | b"looks"
        // 其它
        | b"very" | b"not" => Some(FunctionWord::EnglishOnly),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use NlVerdict::{English, NotEnglish, Undetermined};

    const ENGLISH: &str = include_str!("../tests/fixtures/nl/english.txt");
    const NON_LATIN: &str = include_str!("../tests/fixtures/nl/non_latin.txt");
    const LATIN: &str = include_str!("../tests/fixtures/nl/latin.txt");
    const TAGS: &str = include_str!("../tests/fixtures/nl/tags.txt");

    /// fixture 的有效行（跳过空行与 # 注释）。
    fn lines(fixture: &str) -> Vec<&str> {
        fixture
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect()
    }

    /// 带语言代码的行：`<代码> <文本>`。
    fn tagged(fixture: &str) -> Vec<(&str, &str)> {
        lines(fixture)
            .into_iter()
            .map(|l| l.split_once(' ').expect("缺少语言代码"))
            .collect()
    }

    fn letters(text: &str) -> usize {
        text.chars().filter(|c| c.is_alphabetic()).count()
    }

    fn assert_codes(rows: &[(&str, &str)], codes: &[&str]) {
        for code in codes {
            assert!(rows.iter().any(|(c, _)| c == code), "fixture 缺少 {code}");
        }
    }

    #[test]
    fn nl_english_fixtures_are_english() {
        let rows = lines(ENGLISH);
        assert!(rows.len() >= 30, "英文 fixture 只有 {} 条", rows.len());
        for text in rows {
            assert_eq!(nl_language(text), English, "{text}");
        }
    }

    #[test]
    fn nl_non_latin_fixtures_are_not_english() {
        let rows = tagged(NON_LATIN);
        assert_codes(&rows, &["zh", "ja", "ko", "ru"]);
        let short = rows
            .iter()
            .filter(|(_, t)| (4..=11).contains(&letters(t)))
            .count();
        assert!(short >= 5, "4–11 个字的短句只有 {short} 条");
        for (code, text) in rows {
            assert_eq!(nl_language(text), NotEnglish, "{code} {text}");
        }
    }

    #[test]
    fn nl_latin_fixtures_are_mostly_not_english() {
        let rows = tagged(LATIN);
        assert_codes(&rows, &["fr", "de", "es", "it", "pt"]);
        assert!(
            rows.len() + tagged(NON_LATIN).len() >= 30,
            "非英文 fixture 不足 30 条"
        );
        let mut not_english = 0;
        let mut undetermined = Vec::new();
        for (code, text) in &rows {
            match nl_language(text) {
                NotEnglish => not_english += 1,
                Undetermined => undetermined.push(*text),
                English => panic!("拉丁文字的非英文被判为 english：{code} {text}"),
            }
        }
        assert!(
            not_english * 10 >= rows.len() * 9,
            "not_english {not_english}/{}，undetermined：{undetermined:?}",
            rows.len()
        );
    }

    #[test]
    fn nl_tag_lists_are_not_flagged() {
        let rows = lines(TAGS);
        assert!(rows.len() >= 5);
        for text in rows {
            assert_ne!(nl_language(text), NotEnglish, "{text}");
        }
    }

    #[test]
    fn nl_short_latin_text_is_undetermined() {
        for text in [
            "red dress",
            "Hello there",
            "A small dog",
            "Le chat noir",
            "Ein Hund",
            "Rote Rose!",
            "niña bonita",
            "1girl, solo",
        ] {
            assert!(letters(text) < 12, "{text}");
            assert_eq!(nl_language(text), Undetermined, "{text}");
        }
    }

    #[test]
    fn nl_edge_cases() {
        for text in [
            "",
            "   \n\t  ",
            "12345 !!! --- 3.14 (42)",
            "😀🎉🐱",
            "😀 a 🎉 b",
            // 少于 4 个字母的中文也不判断
            "猫",
            "女孩",
            // 字母够多但不足 3 个词
            "Extraordinarily",
            "Supercalifragilistic expialidocious",
        ] {
            assert_eq!(nl_language(text), Undetermined, "{text:?}");
        }
        // 4 个字母起就看文字
        assert_eq!(nl_language("銀髪少女"), NotEnglish);
        assert_eq!(nl_language("Кошка"), NotEnglish);
    }

    #[test]
    fn nl_non_latin_share_boundary() {
        // 26 个拉丁字母 + 6 个汉字：18.75%，不超过 20%，按英文判断
        let base = "the girl with the hat and the dog";
        assert_eq!(letters(base), 26);
        assert_eq!(nl_language(&format!("{base} 帽子帽子帽子")), English);
        // 7 个汉字：21.2%
        assert_eq!(nl_language(&format!("{base} 帽子帽子帽子帽")), NotEnglish);
        // 带重音的拉丁字母与越南文字母仍算拉丁字母
        assert!(is_latin('é') && is_latin('ß') && is_latin('ǿ') && is_latin('ạ'));
        assert!(!is_latin('ж') && !is_latin('α') && !is_latin('の') && !is_latin('Ａ'));
    }

    #[test]
    fn nl_function_words() {
        assert_eq!(function_word("The"), Some(FunctionWord::EnglishOnly));
        assert_eq!(function_word("WEARING"), Some(FunctionWord::EnglishOnly));
        assert_eq!(function_word("it’s"), Some(FunctionWord::EnglishOnly));
        assert_eq!(function_word("in"), Some(FunctionWord::Shared));
        assert_eq!(function_word("A"), Some(FunctionWord::Shared));
        assert_eq!(function_word("girls"), None);
        assert_eq!(function_word("über"), None);
        assert_eq!(function_word("throughout"), None);
        // 大小写与弯撇号
        assert_eq!(
            nl_language("SHE’S WEARING THE HAT AND IT'S RAINING"),
            English
        );
        // 撇号算词的一部分，首尾的撇号去掉
        let words: Vec<_> = split_words("'girl's' l’eau, 1girl_solo").collect();
        assert_eq!(words, ["girl's", "l’eau", "girl", "solo"]);
    }

    #[test]
    fn nl_shared_words_alone_do_not_make_english() {
        // 德语里两个 in、葡语里两个 a 就够 15%；没有英语独有的功能词时交给 whatlang
        for text in [
            "Ein kleiner Junge in einer gelben Regenjacke springt in eine Pfütze am Straßenrand.",
            "A menina abraça o urso de pelúcia e olha para a janela.",
        ] {
            assert_eq!(nl_language(text), NotEnglish, "{text}");
        }
    }

    #[test]
    fn nl_family_detectors_cover_every_sibling() {
        for lang in CANDIDATES {
            let has = WITHOUT_SIBLINGS.iter().any(|(l, _)| *l == lang);
            assert_eq!(has, family(lang).is_some(), "{lang:?}");
        }
        assert_eq!(family(Lang::Eng), None);
    }
}
