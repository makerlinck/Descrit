//! 下载原图的文件名（契约 `getOriginal` 的 `download` 参数；M2b 计划 §3.4.7）。前端用同样的规则生成拖出导出
//! （`DownloadURL`）中的文件名，两边共用 `tests::DOWNLOAD_VECTORS` 中带编号的测试向量。只处理字符串，不涉及任何
//! 平台的路径语义。

use crate::{AssetId, MediaType};

/// 第 3 步截断后名称的字节上限（第 5 步加上的 `_` 与扩展名不计）。
pub const MAX_DOWNLOAD_STEM_BYTES: usize = 200;

/// 文件名中不允许的字符（另加 Unicode Cc 控制字符），换成 `_`。
const ILLEGAL: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// Windows 的保留设备名（不区分大小写；带扩展名同样保留）：契约 `ae4426f` 起含 COM0、LPT0 与上标数字
/// ¹ ² ³（U+00B9、U+00B2、U+00B3）的 COM、LPT。
const WINDOWS_RESERVED: [&str; 30] = [
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "COM0",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "COM\u{b9}",
    "COM\u{b2}",
    "COM\u{b3}",
    "LPT0",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "LPT\u{b9}",
    "LPT\u{b2}",
    "LPT\u{b3}",
];

impl MediaType {
    /// 下载文件名的扩展名（带点）。
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => ".jpg",
            Self::Png => ".png",
            Self::Webp => ".webp",
        }
    }

    /// 名称以其中之一结尾（不区分大小写）时不再添加扩展名：jpeg 另外接受 `.jpeg`。
    fn accepted_extensions(self) -> &'static [&'static str] {
        match self {
            Self::Jpeg => &[".jpg", ".jpeg"],
            Self::Png => &[".png"],
            Self::Webp => &[".webp"],
        }
    }
}

/// 第 2 步：反复去掉首尾的空白（Unicode White_Space，`str::trim`；U+FEFF 不是空白）与末尾的点，直到不再变化
/// （`"a . ."` → `"a"`）。
fn trim_name(s: &str) -> &str {
    let mut s = s;
    loop {
        let t = s.trim().trim_end_matches('.');
        if t.len() == s.len() {
            return t;
        }
        s = t;
    }
}

/// 截断到 `max` 字节以内，不切开 UTF-8 字符。
fn truncate_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// 第一个点之前的部分去掉末尾的空白（Unicode White_Space，`str::trim_end`；U+FEFF 不算）后，不区分大小写地等于
/// Windows 保留名（Windows 解析路径时去掉末尾的空格，`CON .txt` 同样指向设备）。保留名的字母都是 ASCII，上标
/// 数字没有大小写，所以按 ASCII 不区分大小写比较。
fn is_windows_reserved(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name).trim_end();
    WINDOWS_RESERVED
        .iter()
        .any(|r| base.eq_ignore_ascii_case(r))
}

/// `name` 以 `ext`（ASCII）结尾，不区分大小写。扩展名是 ASCII，按字节比较末尾不会切开字符。
fn ends_with_ignore_case(name: &str, ext: &str) -> bool {
    name.len() >= ext.len()
        && name.as_bytes()[name.len() - ext.len()..].eq_ignore_ascii_case(ext.as_bytes())
}

/// 下载文件名，按契约的步骤：
///
/// 1. 把 `\ / : * ? " < > |` 与控制字符（Unicode Cc，含 U+0080–U+009F）换成 `_`；
/// 2. 反复去掉首尾的空白（Unicode White_Space）与末尾的点，直到不再变化；
/// 3. 截断到 200 字节以内（不切开字符），再做一次第 2 步；
/// 4. 为空时用 asset_id 的前 12 位；
/// 5. 第一个点之前的部分去掉末尾空白后（不区分大小写）是 Windows 保留名时在前面加 `_`；
/// 6. 加上按 mime 的扩展名，名称已以它结尾（不区分大小写；jpeg 另外接受 `.jpeg`）时不加。
pub fn download_filename(title: &str, media: MediaType, asset: &AssetId) -> String {
    let stem = clean_stem(title);
    let stem = if stem.is_empty() {
        &asset.as_str()[..12]
    } else {
        stem.as_str()
    };
    let mut name = reserved_safe(stem);
    if !media
        .accepted_extensions()
        .iter()
        .any(|ext| ends_with_ignore_case(&name, ext))
    {
        name.push_str(media.extension());
    }
    name
}

/// 第 1–3 步：替换非法字符与控制字符、去掉首尾空白与末尾的点、截断到 200 字节。结果可能为空。
fn clean_stem(raw: &str) -> String {
    let replaced: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || ILLEGAL.contains(&c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    trim_name(truncate_bytes(
        trim_name(&replaced),
        MAX_DOWNLOAD_STEM_BYTES,
    ))
    .to_string()
}

/// 第 5 步：Windows 保留名前加 `_`。
fn reserved_safe(stem: &str) -> String {
    let mut name = String::with_capacity(stem.len() + 6);
    if is_windows_reserved(stem) {
        name.push('_');
    }
    name.push_str(stem);
    name
}

/// 按下载文件名规则的第 1–3、5 步清理一个文件或目录名（导出的 `subdir`、zip 下载的文件名）；清理后为空时为
/// None。结果不含 `/`、`\`，不以点结尾，所以不会是 `.` 或 `..`。
pub fn clean_file_stem(raw: &str) -> Option<String> {
    let stem = clean_stem(raw);
    (!stem.is_empty()).then(|| reserved_safe(&stem))
}

/// `filename*` 中可以原样出现的字符（RFC 5987 的 attr-char），其余按 UTF-8 字节百分号编码。
fn is_attr_char(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
        )
}

/// `Content-Disposition: attachment; filename="<ASCII 回退名>"; filename*=UTF-8''<百分号编码的名称>`。
/// ASCII 回退名把每个非 ASCII 字符换成 `_`（名称中已没有 `"`、`\` 与控制字符，可以直接放进引号）。
pub fn content_disposition(filename: &str) -> String {
    let fallback: String = filename
        .chars()
        .map(|c| if c.is_ascii() { c } else { '_' })
        .collect();
    let mut encoded = String::with_capacity(filename.len() * 3);
    for b in filename.bytes() {
        if is_attr_char(b) {
            encoded.push(char::from(b));
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset() -> AssetId {
        AssetId::parse(&"ab".repeat(32)).unwrap()
    }

    /// 一个测试向量：`id` 稳定不变（前端 `downloadFileName` 的测试按同样的编号镜像这张表，实现记录列出全部），
    /// 新增的向量用新的编号，不重新编号。asset_id 为 `ab` × 32，前 12 位 `abababababab`。
    struct Vector {
        id: &'static str,
        title: String,
        media: MediaType,
        want: String,
    }

    fn v(
        id: &'static str,
        title: impl Into<String>,
        media: MediaType,
        want: impl Into<String>,
    ) -> Vector {
        Vector {
            id,
            title: title.into(),
            media,
            want: want.into(),
        }
    }

    /// 共用的测试向量。编号：`dl-01` … ；含义见每行的注释。
    fn download_vectors() -> Vec<Vector> {
        use MediaType::*;
        let prefix = "abababababab";
        vec![
            // 中文标题
            v("dl-01", "雨夜街景", Png, "雨夜街景.png"),
            // ASCII
            v("dl-02", "img_0001", Jpeg, "img_0001.jpg"),
            // 非法字符与 C0 控制字符换成 _，去掉首尾空白
            v(
                "dl-03",
                " a/b\\c:d*e?f\"g<h>i|j\u{1} ",
                Webp,
                "a_b_c_d_e_f_g_h_i_j_.webp",
            ),
            // C1 控制字符（U+0085、U+009F）同样是 Cc
            v("dl-04", "a\u{85}b\u{9f}", Png, "a_b_.png"),
            // 换行与制表符是 Cc：先换成 _，不会被当作空白去掉
            v("dl-05", "line1\nline2\t", Png, "line1_line2_.png"),
            // 末尾的点
            v("dl-06", "name...", Png, "name.png"),
            // 末尾的点与空白交替
            v("dl-07", "name. . .", Png, "name.png"),
            // 开头的点保留
            v("dl-08", ".hidden", Png, ".hidden.png"),
            // 中间的点保留
            v("dl-09", "a.b.c", Png, "a.b.c.png"),
            // 已以扩展名结尾
            v("dl-10", "photo.jpg", Jpeg, "photo.jpg"),
            // 扩展名大小写不同
            v("dl-11", "photo.JPG", Jpeg, "photo.JPG"),
            // 扩展名大小写混合
            v("dl-12", "Scan.WebP", Webp, "Scan.WebP"),
            // 以别的扩展名结尾
            v("dl-13", "photo.png", Jpeg, "photo.png.jpg"),
            // jpeg 另外接受 .jpeg
            v("dl-14", "photo.jpeg", Jpeg, "photo.jpeg"),
            // 没有点的同名后缀
            v("dl-15", "photojpg", Jpeg, "photojpg.jpg"),
            // 只有扩展名
            v("dl-16", ".png", Png, ".png"),
            // 300 字节的中文截断到 200 字节以内（66 个字，198 字节）
            v(
                "dl-17",
                "字".repeat(100),
                Png,
                format!("{}.png", "字".repeat(66)),
            ),
            // 第 200 字节落在「字」的中间时退到字符边界
            v(
                "dl-18",
                format!("{}字", "a".repeat(199)),
                Png,
                format!("{}.png", "a".repeat(199)),
            ),
            // 空标题：asset_id 的前 12 位
            v("dl-19", "", Png, format!("{prefix}.png")),
            // 只有空白与点
            v("dl-20", " ... ", Png, format!("{prefix}.png")),
            // 只有非法字符时不为空
            v("dl-21", "///", Png, "___.png"),
            // 全角空格是 White_Space
            v("dl-22", "\u{3000}标题\u{3000}", Jpeg, "标题.jpg"),
            // emoji
            v("dl-23", "猫🐱", Png, "猫🐱.png"),
            // 截断后末尾是空白：再去一次
            v(
                "dl-24",
                format!("{} x", "a".repeat(199)),
                Png,
                format!("{}.png", "a".repeat(199)),
            ),
            // 截断后末尾是点：再去一次
            v(
                "dl-25",
                format!("{}.x", "a".repeat(199)),
                Png,
                format!("{}.png", "a".repeat(199)),
            ),
            // 点与空白交替两次以上（前端原来各去两遍时为「a .png」）
            v("dl-26", "a . .", Png, "a.png"),
            // U+0085（NEL）既是 Cc 又是 White_Space：第 1 步先换成 _，不会被去掉
            v("dl-27", "\u{85}title\u{85}", Png, "_title_.png"),
            // U+FEFF 不是空白（JS 的 trim 会去掉它）
            v(
                "dl-28",
                "\u{feff}title\u{feff}",
                Png,
                "\u{feff}title\u{feff}.png",
            ),
            // Windows 保留名
            v("dl-29", "CON", Png, "_CON.png"),
            // 第一个点之前的部分是保留名（不区分大小写）
            v("dl-30", "con.backup", Png, "_con.backup.png"),
            // 保留名带着本来的扩展名
            v("dl-31", "com1.jpg", Jpeg, "_com1.jpg"),
            // LPT9
            v("dl-32", "lpt9", Webp, "_lpt9.webp"),
            // 去掉首尾空白与末尾的点之后才判断保留名
            v("dl-33", " nul. ", Png, "_nul.png"),
            // 多个点：只看第一个点之前
            v("dl-34", "Aux.tar.gz", Png, "_Aux.tar.gz.png"),
            // COM0 是保留名（契约 `ae4426f`；此前的契约不含它，这一项的结果随之改变）
            v("dl-35", "COM0", Png, "_COM0.png"),
            // 不是保留名：CONSOLE、点之前不只是保留名
            v("dl-36", "CONSOLE", Png, "CONSOLE.png"),
            v("dl-37", "my.con", Png, "my.con.png"),
            // .jpeg 的大写
            v("dl-38", "photo.JPEG", Jpeg, "photo.JPEG"),
            // .jpeg 只对 jpeg 生效
            v("dl-39", "photo.jpeg", Png, "photo.jpeg.png"),
            // 正好 200 字节的多字节字符（50 个 4 字节的 emoji）不截断
            v(
                "dl-40",
                "🐱".repeat(50),
                Png,
                format!("{}.png", "🐱".repeat(50)),
            ),
            // 201 字节：最后一个 4 字节字符跨过第 200 字节，整个去掉（197 字节）
            v(
                "dl-41",
                format!("a{}", "🐱".repeat(50)),
                Png,
                format!("a{}.png", "🐱".repeat(49)),
            ),
            // 2 字节字符正好到 200 字节、之后还有字符
            v(
                "dl-42",
                format!("{}éx", "字".repeat(66)),
                Png,
                format!("{}é.png", "字".repeat(66)),
            ),
            // 其它 White_Space（NBSP、EM SPACE）去掉；U+200B 不是 White_Space，保留
            v(
                "dl-43",
                "\u{a0}\u{2003}x\u{200b}\u{a0}",
                Png,
                "x\u{200b}.png",
            ),
            // 截断之后才判断保留名；保留名前加的 _ 不受 200 字节限制
            v(
                "dl-44",
                format!("CON.{}", "a".repeat(300)),
                Png,
                format!("_CON.{}.png", "a".repeat(196)),
            ),
            // 第一个点之前的部分去掉末尾空白后再比较；原名中的空白保留
            v("dl-45", "CON .txt", Png, "_CON .txt.png"),
            // COM0 / LPT0 不区分大小写
            v("dl-46", "com0", Png, "_com0.png"),
            // 上标数字 ¹ ² ³ 的 COM、LPT
            v("dl-47", "LPT\u{b9}", Png, "_LPT\u{b9}.png"),
            v("dl-48", "Lpt\u{b2}.x", Png, "_Lpt\u{b2}.x.png"),
            v("dl-49", "COM\u{b3}", Png, "_COM\u{b3}.png"),
            // 不是保留名：上标 4（U+2074）、两位数
            v("dl-50", "COM\u{2074}", Png, "COM\u{2074}.png"),
            v("dl-51", "COM10", Png, "COM10.png"),
            // 点之前的其它 White_Space 同样去掉（U+3000）；U+FEFF 不是空白，不去掉（JS 的 trimEnd 会去掉它）
            v("dl-52", "PRN\u{3000}.txt", Png, "_PRN\u{3000}.txt.png"),
            v("dl-53", "AUX\u{feff}.txt", Png, "AUX\u{feff}.txt.png"),
            // Tab 既是 Cc 又是 White_Space：第 1 步先换成 _，第 5 步看到的是 `NUL_`，不是保留名
            v("dl-54", "NUL\t.txt", Png, "NUL_.txt.png"),
        ]
    }

    #[test]
    fn download_filename_vectors() {
        let vectors = download_vectors();
        let mut ids = std::collections::HashSet::new();
        for t in &vectors {
            assert!(ids.insert(t.id), "重复的编号 {}", t.id);
            assert_eq!(
                download_filename(&t.title, t.media, &asset()),
                t.want,
                "{}: {:?}",
                t.id,
                t.title
            );
        }
        // 第 3 步之后的名称至多 200 字节：整体至多多出保留名的 `_` 与扩展名
        for t in &vectors {
            let name = download_filename(&t.title, t.media, &asset());
            assert!(
                name.len() <= 1 + MAX_DOWNLOAD_STEM_BYTES + t.media.extension().len(),
                "{}",
                t.id
            );
        }
    }

    /// 每个保留名、大小写、带扩展名与点之前带末尾空白的情形。
    #[test]
    fn windows_reserved_names() {
        assert_eq!(WINDOWS_RESERVED.len(), 4 + 2 * (10 + 3));
        for r in WINDOWS_RESERVED {
            for name in [
                r.to_string(),
                r.to_lowercase(),
                format!("{r}.txt"),
                format!("{r} .txt"),
                format!("{r}\u{a0}\u{2003}.tar.gz"),
            ] {
                let got = download_filename(&name, MediaType::Png, &asset());
                assert_eq!(got, format!("_{name}.png"));
            }
        }
        for name in [
            "COM10",
            "LPT10",
            "COM\u{2074}",
            "LPT\u{2070}",
            "COM\u{b9}0",
            "CONx",
            "xCON",
            "_CON",
            "CON_",
            "CON\u{feff}",
            "C ON",
            "CON x.txt",
        ] {
            let got = download_filename(name, MediaType::Png, &asset());
            assert_eq!(got, format!("{name}.png"));
        }
    }

    #[test]
    fn content_disposition_vectors() {
        let cases = [
            (
                "photo.jpg",
                "attachment; filename=\"photo.jpg\"; filename*=UTF-8''photo.jpg",
            ),
            (
                "雨夜街景.png",
                "attachment; filename=\"____.png\"; filename*=UTF-8''%E9%9B%A8%E5%A4%9C%E8%A1%97%E6%99%AF.png",
            ),
            (
                "a b(1)'%;=,.webp",
                "attachment; filename=\"a b(1)'%;=,.webp\"; filename*=UTF-8''a%20b%281%29%27%25%3B%3D%2C.webp",
            ),
            (
                "猫🐱.png",
                "attachment; filename=\"__.png\"; filename*=UTF-8''%E7%8C%AB%F0%9F%90%B1.png",
            ),
            (
                "x!#$&+-^_`|~.png",
                "attachment; filename=\"x!#$&+-^_`|~.png\"; filename*=UTF-8''x!#$&+-^_`|~.png",
            ),
        ];
        for (name, want) in cases {
            assert_eq!(content_disposition(name), want, "{name}");
        }
        // 回退名与编码后的名称都只有可见的 ASCII（可以作为 HTTP 头的值）
        let header = content_disposition(&download_filename(
            "标题\u{1}\"\\ é",
            MediaType::Jpeg,
            &asset(),
        ));
        assert!(
            header.bytes().all(|b| (0x20..0x7f).contains(&b)),
            "{header}"
        );
    }
}
