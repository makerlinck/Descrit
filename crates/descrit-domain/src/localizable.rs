//! 词条的「可定位」默认规则与表面形式（docs/01 §3.2）。
//!
//! 可定位：词条指的是画面中能框出来的东西。默认规则带版本号（[`LOCALIZABLE_RULES_VERSION`]），版本变化后
//! 启动时重算全部非人工设置的词条；人工设置的（`localizable_manual`）不随规则变化。

use crate::{TermCategory, TermTrait};

/// 默认规则的版本。对象中心词表或规则的任何改动都要换新的版本号。
pub const LOCALIZABLE_RULES_VERSION: u32 = 1;

/// 去掉名称末尾的 `_(限定词)`（如 `hatsune_miku_(cosplay)` → `hatsune_miku`）；没有或去掉后为空时原样返回。
pub fn strip_qualifier(name: &str) -> &str {
    if !name.ends_with(')') {
        return name;
    }
    match name.rfind("_(") {
        Some(i) if i > 0 && !name[..i].trim().is_empty() => &name[..i],
        _ => name,
    }
}

/// 词条的表面形式：去掉末尾的 `_(限定词)`，下划线换成空格（区域查询的文字、画面描述的参考写法）。
pub fn surface_form(name: &str) -> String {
    let base = strip_qualifier(name).replace('_', " ");
    base.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 内置的英文对象中心词表：服装、配饰、物品、动物、载具、食物、武器、家具、植物、建筑等能框出来的东西。
/// 不收身体部位与发色、瞳色这类属性词。按字母序，便于审阅与二分查找。
const OBJECT_NOUNS: &[&str] = &[
    "airplane",
    "amulet",
    "anchor",
    "animal",
    "apple",
    "apron",
    "armband",
    "armchair",
    "armlet",
    "armor",
    "arrow",
    "axe",
    "backpack",
    "bag",
    "ball",
    "balloon",
    "banana",
    "bandage",
    "bandana",
    "bangle",
    "banner",
    "barrel",
    "baseball",
    "basket",
    "bat",
    "bathtub",
    "beanie",
    "bear",
    "bed",
    "bell",
    "belt",
    "bench",
    "beret",
    "bicycle",
    "bikini",
    "bird",
    "blanket",
    "blazer",
    "blindfold",
    "blouse",
    "boat",
    "bodysuit",
    "bonnet",
    "book",
    "bookshelf",
    "boot",
    "bottle",
    "bouquet",
    "bow",
    "bowl",
    "bowtie",
    "box",
    "bra",
    "bracelet",
    "bread",
    "bridge",
    "briefcase",
    "brooch",
    "broom",
    "bucket",
    "building",
    "bunny",
    "burger",
    "bus",
    "butterfly",
    "button",
    "cake",
    "camera",
    "can",
    "candle",
    "candy",
    "cane",
    "cannon",
    "cap",
    "cape",
    "capelet",
    "car",
    "cardigan",
    "carpet",
    "cart",
    "castle",
    "cat",
    "chain",
    "chair",
    "chandelier",
    "chocolate",
    "choker",
    "chopsticks",
    "church",
    "cigarette",
    "clipboard",
    "cloak",
    "clock",
    "coat",
    "coffee",
    "coin",
    "collar",
    "computer",
    "controller",
    "cookie",
    "corset",
    "couch",
    "cow",
    "crab",
    "cream",
    "crossbow",
    "crown",
    "crystal",
    "cup",
    "cupcake",
    "curtain",
    "cushion",
    "dagger",
    "deer",
    "desk",
    "dog",
    "doll",
    "dolphin",
    "donut",
    "door",
    "dragon",
    "dress",
    "drink",
    "drum",
    "duck",
    "earring",
    "egg",
    "elephant",
    "envelope",
    "eyepatch",
    "eyewear",
    "fan",
    "feather",
    "fence",
    "fireworks",
    "fish",
    "flag",
    "flower",
    "food",
    "fork",
    "fountain",
    "fox",
    "frog",
    "fruit",
    "gauntlet",
    "gem",
    "gift",
    "glass",
    "glasses",
    "glove",
    "goggles",
    "gown",
    "grape",
    "guitar",
    "gun",
    "hairband",
    "hairclip",
    "hairpin",
    "hakama",
    "halberd",
    "halo",
    "hammer",
    "handbag",
    "handcuffs",
    "handgun",
    "hat",
    "headband",
    "headdress",
    "headgear",
    "headphones",
    "headset",
    "headwear",
    "helmet",
    "hoodie",
    "horse",
    "house",
    "jacket",
    "jar",
    "jeans",
    "jewelry",
    "kanzashi",
    "katana",
    "kettle",
    "key",
    "keyboard",
    "kimono",
    "kite",
    "knife",
    "ladder",
    "lamp",
    "lantern",
    "laptop",
    "leaf",
    "leotard",
    "letter",
    "lingerie",
    "lion",
    "lollipop",
    "mailbox",
    "mask",
    "medal",
    "microphone",
    "mirror",
    "mittens",
    "monitor",
    "moon",
    "motorcycle",
    "mouse",
    "mug",
    "necklace",
    "necktie",
    "newspaper",
    "notebook",
    "onigiri",
    "orange",
    "ornament",
    "overalls",
    "owl",
    "paintbrush",
    "pajamas",
    "pan",
    "panda",
    "panties",
    "pants",
    "pantyhose",
    "paper",
    "parasol",
    "pen",
    "pencil",
    "pendant",
    "penguin",
    "phone",
    "piano",
    "pillow",
    "pistol",
    "pizza",
    "plant",
    "plate",
    "polearm",
    "poster",
    "pot",
    "pouch",
    "purse",
    "rabbit",
    "racket",
    "railing",
    "rifle",
    "ring",
    "robe",
    "robot",
    "rope",
    "rose",
    "sack",
    "sandal",
    "sandwich",
    "sash",
    "scarf",
    "scissors",
    "scythe",
    "serafuku",
    "shawl",
    "sheath",
    "shield",
    "ship",
    "shirt",
    "shoe",
    "shorts",
    "shrine",
    "sign",
    "skateboard",
    "skirt",
    "sleeve",
    "slippers",
    "smartphone",
    "snake",
    "sneakers",
    "sock",
    "sofa",
    "spear",
    "spoon",
    "staff",
    "stool",
    "strawberry",
    "suit",
    "suitcase",
    "sunflower",
    "sunglasses",
    "sweater",
    "swimsuit",
    "sword",
    "table",
    "tablet",
    "tank",
    "tea",
    "teacup",
    "teapot",
    "telescope",
    "tent",
    "thighhighs",
    "tiara",
    "tie",
    "tiger",
    "towel",
    "tower",
    "toy",
    "tray",
    "tree",
    "truck",
    "trumpet",
    "turtle",
    "umbrella",
    "uniform",
    "vase",
    "vehicle",
    "veil",
    "vest",
    "violin",
    "wagon",
    "wand",
    "watch",
    "weapon",
    "whale",
    "whip",
    "window",
    "wolf",
    "wristband",
    "wristwatch",
    "yukata",
];

fn is_object_noun(word: &str) -> bool {
    OBJECT_NOUNS.binary_search(&word).is_ok()
}

/// 名称的中心词（去掉 `_(限定词)` 之后按下划线、空格与连字符分出的最后一个词，转小写）是否在对象中心词表中；
/// 复数形式（`s`、`es`、`ies` 结尾）还原后再查。
fn head_is_object(name: &str) -> bool {
    let base = strip_qualifier(name);
    let Some(last) = base.split(['_', ' ', '-']).rfind(|w| !w.is_empty()) else {
        return false;
    };
    let word = last.to_lowercase();
    if is_object_noun(&word) {
        return true;
    }
    if let Some(stem) = word.strip_suffix("ies")
        && is_object_noun(&format!("{stem}y"))
    {
        return true;
    }
    if let Some(stem) = word.strip_suffix("es")
        && is_object_noun(stem)
    {
        return true;
    }
    word.strip_suffix('s').is_some_and(is_object_noun)
}

/// 默认规则：character 为是；general 在中心词属于对象中心词表、且没有 framing、directional、quality 特征时为是；
/// 其它分类为否。
pub fn default_localizable(name: &str, category: TermCategory, traits: &[TermTrait]) -> bool {
    match category {
        TermCategory::Character => true,
        TermCategory::General => {
            !traits.iter().any(|t| {
                matches!(
                    t,
                    TermTrait::Framing | TermTrait::Directional | TermTrait::Quality
                )
            }) && head_is_object(name)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vocabulary_is_sorted_unique_and_about_300_words() {
        assert!(OBJECT_NOUNS.windows(2).all(|w| w[0] < w[1]));
        assert!(
            (280..=360).contains(&OBJECT_NOUNS.len()),
            "{}",
            OBJECT_NOUNS.len()
        );
        // 不收身体部位与属性词
        for w in [
            "hair", "eyes", "hand", "smile", "viewer", "mouth", "ears", "tail",
        ] {
            assert!(!is_object_noun(w), "{w}");
        }
    }

    #[test]
    fn qualifiers_and_surface_forms() {
        assert_eq!(strip_qualifier("hatsune_miku_(cosplay)"), "hatsune_miku");
        assert_eq!(strip_qualifier("hat_(object)"), "hat");
        assert_eq!(strip_qualifier("red_umbrella"), "red_umbrella");
        assert_eq!(strip_qualifier("_(x)"), "_(x)");
        assert_eq!(strip_qualifier(":)"), ":)");
        assert_eq!(surface_form("hatsune_miku_(cosplay)"), "hatsune miku");
        assert_eq!(surface_form("red_umbrella"), "red umbrella");
        assert_eq!(surface_form("^_^"), "^ ^");
        assert_eq!(surface_form("a__b"), "a b");
    }

    #[test]
    fn default_rule_table() {
        use TermCategory::*;
        let none: &[TermTrait] = &[];
        for (name, cat, traits, want) in [
            ("red_umbrella", General, none, true),
            ("school_uniform", General, none, true),
            ("holding_umbrella", General, none, true),
            ("white_gloves", General, none, true),
            ("thighhighs", General, none, true),
            ("strawberries", General, none, true),
            ("dresses", General, none, true),
            ("hat_(object)", General, none, true),
            ("long_hair", General, none, false),
            ("smile", General, none, false),
            ("looking_at_viewer", General, none, false),
            ("blue_eyes", General, none, false),
            ("1girl", General, none, false),
            ("hatsune_miku", Character, none, true),
            ("vocaloid", Copyright, none, false),
            ("artist_x", Artist, none, false),
            ("highres", Meta, none, false),
            ("umbrella", Unknown, none, false),
            ("cowboy_shot", General, &[TermTrait::Framing][..], false),
            // 中心词是物件名词，但带构图、方向或质量的特征：不可定位
            ("hat", General, none, true),
            ("hat", General, &[TermTrait::Framing][..], false),
            ("hat", General, &[TermTrait::Directional][..], false),
            ("hat", General, &[TermTrait::Quality][..], false),
            (
                "hat",
                General,
                &[TermTrait::Verbatim, TermTrait::Quality][..],
                false,
            ),
            ("hat", General, &[TermTrait::Verbatim][..], true),
        ] {
            assert_eq!(default_localizable(name, cat, traits), want, "{name}");
        }
    }
}
