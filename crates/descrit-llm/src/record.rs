//! 调用记录（docs/05 §6.5）：请求体的原文（图像数据换成占位）、每次尝试的回复，以及 LLM 回复中提取出的内容。
//!
//! - 请求体先构造为一个 JSON 值，序列化一次作为发出的字节；记录时在同一个值上把每张图像的数据所在的字符串整个
//!   换成 `{"$image": <下标>}`，再以同样的方式序列化。所以把占位换回原来的字符串就得到发出的字节。图像在发出
//!   请求的第一次尝试时才登记（一个请求都没有发出时记录中什么都没有）；
//! - 记录中没有请求头。回复体、错误信息与提取出的文本中回显的凭据明文换成 `***`，发送的图像数据（base64 字符串、
//!   data URL，以及它们在 JSON 中把 `/` 转义为 `\/` 的形式）换成 `{"$image":<下标>}` 字样的文本：先替换、后截断，
//!   只解码输出需要的前缀（[`Scrub`]）。

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use descrit_app::{CallLog, RemoteError, Secret, SentImageRecord};
use descrit_domain::{
    CallExtraction, CallResponse, CallUsage, LlmReplyVerdict, MAX_CALL_TEXT_BYTES, Timestamp,
    sha256_of, truncate_utf8,
};
use memchr::memmem;
use serde_json::{Value, json};

use crate::image::EncodedImage;
use crate::llm::local_rejection;

/// 现在的时间（尝试的开始时间）。
pub(crate) fn now() -> Timestamp {
    Timestamp::from_unix_millis(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64),
    )
}

/// 记入调用记录的图像信息（JPEG）。
pub(crate) fn sent_image(image: &EncodedImage, max_edge: u32) -> SentImageRecord {
    SentImageRecord {
        sent: image.sent,
        media_type: "image/jpeg".into(),
        sha256: sha256_of(&image.jpeg),
        max_edge,
    }
}

/// 回显的敏感文本的替换：凭据的明文换成 `***`，发送的图像数据换成占位。先替换、后截断。
///
/// 没有 `Debug`：其中有凭据的明文。
#[derive(Clone, Default)]
pub(crate) struct Scrub {
    /// (要找的字节, 替换成的文本)；都是有效的 UTF-8
    needles: Vec<(Vec<u8>, String)>,
}

impl Scrub {
    pub fn new(secret: Option<&Secret>) -> Self {
        let mut scrub = Self::default();
        if let Some(plain) = secret.map(Secret::expose).filter(|p| !p.is_empty()) {
            scrub
                .needles
                .push((plain.as_bytes().to_vec(), "***".into()));
        }
        scrub
    }

    /// 一张发送的图像的数据（base64，或 `data:<类型>;base64,` 开头的 data URL）：整个字符串、data URL 中的
    /// base64 部分，以及把 `/` 转义为 `\/` 的形式，都换成这张图像的占位。
    fn add_image(&mut self, data: &str, index: u32) {
        let shown = json!({ "$image": index }).to_string();
        let mut forms = vec![data.to_string()];
        if let Some((_, b64)) = data
            .strip_prefix("data:")
            .and_then(|d| d.split_once(";base64,"))
        {
            forms.push(b64.to_string());
        }
        let escaped: Vec<String> = forms
            .iter()
            .filter(|f| f.contains('/'))
            .map(|f| f.replace('/', "\\/"))
            .collect();
        for form in forms.into_iter().chain(escaped) {
            if !form.is_empty() && !self.needles.iter().any(|(n, _)| n == form.as_bytes()) {
                self.needles.push((form.into_bytes(), shown.clone()));
            }
        }
    }

    /// `bytes` 按 UTF-8 宽容解码（无效的字节替换为 U+FFFD）、替换之后的前 `limit` 个字节（不截断在字符中间），以及
    /// 是否截短了。结果与「整个解码、替换、再截断」相同，但只解码输出需要的部分。
    ///
    /// 查找文本都是有效的 UTF-8，所以在字节中的出现与在解码后的文本中的出现一一对应；宽容解码不会让文本变短，
    /// 所以剩余的输出额度为 n 时，之后至多 n + 3 个字节（另加不完整的字符）就足以确定输出。
    pub fn excerpt(&self, bytes: &[u8], limit: usize) -> (String, bool) {
        // 每个查找文本下一处出现的位置（不早于已输出到的位置时有效；None 为之后没有）；逐个向后查找
        let mut next: Vec<Option<usize>> = self
            .needles
            .iter()
            .map(|(n, _)| memmem::find(bytes, n))
            .collect();
        let mut out = String::new();
        let mut pos = 0;
        while out.len() <= limit {
            let budget = limit - out.len();
            let mut best: Option<(usize, usize)> = None;
            for (i, (needle, _)) in self.needles.iter().enumerate() {
                // 与已替换的部分重叠：从已输出到的位置重新查找
                if let Some(at) = next[i]
                    && at < pos
                {
                    next[i] = memmem::find(&bytes[pos..], needle).map(|k| pos + k);
                }
                if let Some(at) = next[i] {
                    let better = best.is_none_or(|(b, j)| {
                        at < b || (at == b && needle.len() > self.needles[j].0.len())
                    });
                    if better {
                        best = Some((at, i));
                    }
                }
            }
            match best {
                Some((at, i)) if at - pos <= budget => {
                    out.push_str(&String::from_utf8_lossy(&bytes[pos..at]));
                    out.push_str(&self.needles[i].1);
                    pos = at + self.needles[i].0.len();
                }
                _ => {
                    let stop = bytes
                        .len()
                        .min(pos.saturating_add(budget).saturating_add(4));
                    out.push_str(&String::from_utf8_lossy(&bytes[pos..stop]));
                    pos = stop;
                    break;
                }
            }
        }
        let truncated = truncate_utf8(&mut out, limit) | (pos < bytes.len());
        (out, truncated)
    }

    /// 替换之后的整个文本。
    pub fn text(&self, text: &str) -> String {
        if self.needles.is_empty() {
            return text.to_string();
        }
        self.excerpt(text.as_bytes(), usize::MAX).0
    }

    /// 替换之后的前 `chars` 个字符（错误信息中的摘录）。
    pub fn head(&self, bytes: &[u8], chars: usize) -> String {
        self.excerpt(bytes, chars.saturating_mul(4))
            .0
            .chars()
            .take(chars)
            .collect()
    }

    /// 错误信息中的替换。
    pub fn error(&self, error: RemoteError) -> RemoteError {
        let r = |m: String| self.text(&m);
        match error {
            RemoteError::Unavailable {
                kind,
                status,
                message,
            } => RemoteError::Unavailable {
                kind,
                status,
                message: r(message),
            },
            RemoteError::Auth { status, message } => RemoteError::Auth {
                status,
                message: r(message),
            },
            RemoteError::NotFound { status, message } => RemoteError::NotFound {
                status,
                message: r(message),
            },
            RemoteError::Rejected { status, message } => RemoteError::Rejected {
                status,
                message: r(message),
            },
            RemoteError::BadResponse(message) => RemoteError::BadResponse(r(message)),
            RemoteError::ProtocolUnsupported(message) => {
                RemoteError::ProtocolUnsupported(r(message))
            }
            RemoteError::Cancelled => RemoteError::Cancelled,
        }
    }
}

/// 一个 JSON 请求体：要发出的值，以及其中每张图像的数据（一个 JSON 字符串）所在的位置（JSON Pointer）。
pub(crate) struct JsonBody {
    pub value: Value,
    pub images: Vec<(String, SentImageRecord)>,
}

/// 编码好的请求体。
pub(crate) struct FinishedBody {
    /// 发出的字节
    pub sent: Vec<u8>,
    /// 记录的原文（图像数据换成占位）
    pub shown: String,
    /// 请求中的图像，按出现的顺序（发出第一次尝试时登记到调用记录）
    pub images: Vec<SentImageRecord>,
    /// 回复中回显的凭据与这些图像数据的替换
    pub scrub: Scrub,
}

impl JsonBody {
    /// 发出的字节与记录的原文。占位中的下标为图像登记之后在 `log` 的清单中的位置（同样的字节只列一次）。
    ///
    /// 每个位置都必须是这张图像的数据（解码后的 SHA-256 与登记的相同）：否则是适配器的错误，不发出请求，返回
    /// 本地的错误（调试构建中 panic），记录中不会出现图像数据。
    pub fn finish(
        self,
        log: &CallLog,
        secret: Option<&Secret>,
    ) -> Result<FinishedBody, RemoteError> {
        let sent = serde_json::to_vec(&self.value).map_err(|e| local_rejection(&e.to_string()))?;
        let (pointers, images): (Vec<String>, Vec<SentImageRecord>) =
            self.images.into_iter().unzip();
        let indices = log.image_indices(&images);
        let mut shown = self.value;
        let mut scrub = Scrub::new(secret);
        for ((pointer, image), index) in pointers.iter().zip(&images).zip(indices) {
            let data = match shown.pointer_mut(pointer) {
                Some(slot) if slot.as_str().is_some_and(|s| holds(s, &image.sha256)) => {
                    std::mem::replace(slot, json!({ "$image": index }))
                }
                _ => {
                    debug_assert!(false, "{pointer} does not hold the image data");
                    return Err(local_rejection(&format!(
                        "the request body does not hold the image data at {pointer}"
                    )));
                }
            };
            if let Value::String(data) = data {
                scrub.add_image(&data, index);
            }
        }
        let shown = serde_json::to_string(&shown).map_err(|e| local_rejection(&e.to_string()))?;
        Ok(FinishedBody {
            sent,
            shown,
            images,
            scrub,
        })
    }
}

/// 字符串（base64，或 `data:<类型>;base64,` 开头的 data URL）解码后的 SHA-256 为 `sha256`。
fn holds(data: &str, sha256: &str) -> bool {
    let b64 = match data.strip_prefix("data:") {
        Some(rest) => match rest.split_once(";base64,") {
            Some((_, b64)) => b64,
            None => return false,
        },
        None => data,
    };
    base64::engine::general_purpose::STANDARD
        .decode(b64)
        .is_ok_and(|bytes| sha256_of(&bytes) == sha256)
}

/// 一次尝试的回复：回复体按 UTF-8 宽容解码，回显的凭据与图像数据替换之后至多 256 KiB。
pub(crate) fn response(
    status: Option<u16>,
    error: Option<String>,
    latency: Duration,
    body: Option<&[u8]>,
    scrub: &Scrub,
) -> CallResponse {
    let (text, body_bytes, truncated) = match body {
        Some(bytes) => {
            let (text, truncated) = scrub.excerpt(bytes, MAX_CALL_TEXT_BYTES);
            (Some(text), bytes.len() as u64, truncated)
        }
        None => (None, 0, false),
    };
    CallResponse {
        status,
        error: error.map(|e| scrub.text(&e)),
        latency_ms: latency.as_secs_f64() * 1000.0,
        body: text,
        body_bytes,
        truncated,
    }
}

/// LLM 回复中提取出的内容：正文与思考链中回显的凭据与图像数据替换之后各自至多 256 KiB。
pub(crate) fn extraction(
    scrub: &Scrub,
    content: Option<&str>,
    reasoning: Option<&str>,
    finish: Option<String>,
    usage: Option<CallUsage>,
    verdict: LlmReplyVerdict,
) -> CallExtraction {
    let mut cut = false;
    let mut clean = |text: Option<&str>| {
        text.map(|t| {
            let (t, truncated) = scrub.excerpt(t.as_bytes(), MAX_CALL_TEXT_BYTES);
            cut |= truncated;
            t
        })
    };
    let (content, reasoning) = (clean(content), clean(reasoning));
    let mut e = CallExtraction::new(content, reasoning, finish, usage, verdict);
    e.truncated |= cut;
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use descrit_app::SentImage;

    fn encoded(bytes: &[u8]) -> EncodedImage {
        EncodedImage {
            jpeg: bytes.to_vec(),
            sent: SentImage {
                width: 4,
                height: 2,
                bytes: bytes.len() as u64,
            },
        }
    }

    fn data_url(e: &EncodedImage) -> String {
        format!("data:image/jpeg;base64,{}", e.base64())
    }

    /// 把记录中的占位换回图像数据，得到与发出的完全相同的字节；图像在发出第一次尝试时才登记。
    #[test]
    fn placeholders_restore_the_sent_bytes() {
        let a = encoded(b"\xff\xd8first");
        let b = encoded(b"\xff\xd8second");
        let value = json!({
            "model": "m",
            "messages": [
                {"role": "system", "content": "Say \"hi\" \u{1F600}\n<tag>"},
                {"role": "user", "content": [
                    {"type": "image_url", "image_url": {"url": data_url(&a)}},
                    {"type": "text", "text": "References:\n{\"terms\":[]}"},
                    {"type": "image_url", "image_url": {"url": data_url(&b)}},
                    {"type": "image_url", "image_url": {"url": data_url(&a)}},
                ]},
            ],
            "max_tokens": 64,
        });
        let body = JsonBody {
            value,
            images: vec![
                (
                    "/messages/1/content/0/image_url/url".into(),
                    sent_image(&a, 1024),
                ),
                (
                    "/messages/1/content/2/image_url/url".into(),
                    sent_image(&b, 1024),
                ),
                (
                    "/messages/1/content/3/image_url/url".into(),
                    sent_image(&a, 1024),
                ),
            ],
        };
        let mut log = CallLog::new();
        let body = body.finish(&log, None).unwrap();
        assert!(log.images.is_empty(), "发出请求之前不登记");
        log.add_images(&body.images);
        let (sent, shown) = (&body.sent, &body.shown);
        assert!(!shown.contains("base64"), "{shown}");
        assert_eq!(log.images.len(), 2, "同样的字节只列一次");
        assert_eq!(log.images[0].sha256, sha256_of(&a.jpeg));
        assert_eq!(log.images[1].index, 1);
        assert_eq!(shown.matches(r#"{"$image":0}"#).count(), 2);
        assert_eq!(shown.matches(r#"{"$image":1}"#).count(), 1);
        let restored = shown
            .replace(r#"{"$image":0}"#, &Value::from(data_url(&a)).to_string())
            .replace(r#"{"$image":1}"#, &Value::from(data_url(&b)).to_string());
        assert_eq!(restored.as_bytes(), sent.as_slice());

        // 下一个请求（修复轮）：已登记的图像下标不变，新的排在后面
        let c = encoded(b"\xff\xd8third");
        let body = JsonBody {
            value: json!({"image": [c.base64(), b.base64()]}),
            images: vec![
                ("/image/0".into(), sent_image(&c, 512)),
                ("/image/1".into(), sent_image(&b, 1024)),
            ],
        }
        .finish(&log, None)
        .unwrap();
        assert_eq!(body.shown, r#"{"image":[{"$image":2},{"$image":1}]}"#);
        log.add_images(&body.images);
        assert_eq!(log.images.len(), 3);
        assert_eq!(
            (log.images[2].sha256.as_str(), log.images[2].max_edge),
            (sha256_of(&c.jpeg).as_str(), 512)
        );
    }

    /// 位置上不是这张图像的数据（指针没有命中、不是字符串、是别的图像或不是 base64）：不发出请求，返回本地的
    /// 错误（调试构建中 panic），记录中不会出现图像数据。
    #[test]
    fn mismatched_image_pointers_are_refused() {
        let a = encoded(b"\xff\xd8first");
        let b = encoded(b"\xff\xd8second");
        for (pointer, value) in [
            ("/missing", json!({"data": a.base64()})),
            ("/data", json!({"data": 7})),
            ("/data", json!({"data": b.base64()})),
            ("/data", json!({"data": data_url(&b)})),
            ("/data", json!({"data": "data:image/jpeg,plain"})),
        ] {
            let body = JsonBody {
                value,
                images: vec![(pointer.into(), sent_image(&a, 64))],
            };
            let result = std::panic::catch_unwind(move || {
                body.finish(&CallLog::new(), None).map(|b| b.shown)
            });
            if cfg!(debug_assertions) {
                assert!(result.is_err(), "{pointer}");
            } else {
                assert!(
                    matches!(
                        result.unwrap(),
                        Err(RemoteError::Rejected { status: 0, .. })
                    ),
                    "{pointer}"
                );
            }
        }
    }

    /// 参照：整个解码、按长度降序依次替换、再截断（查找文本互不部分重叠时与 [`Scrub::excerpt`] 相同）。
    fn reference(scrub: &Scrub, bytes: &[u8], limit: usize) -> (String, bool) {
        let mut text = String::from_utf8_lossy(bytes).into_owned();
        let mut needles = scrub.needles.clone();
        needles.sort_by_key(|(n, _)| std::cmp::Reverse(n.len()));
        for (needle, shown) in &needles {
            text = text.replace(std::str::from_utf8(needle).unwrap(), shown);
        }
        let truncated = truncate_utf8(&mut text, limit);
        (text, truncated)
    }

    /// 每一个上限下都与「整个解码、替换、再截断」相同：无效的字节、不完整的多字节字符、凭据、data URL、裸的
    /// base64 与 `\/` 转义的形式。
    #[test]
    fn excerpts_match_full_replacement_at_every_limit() {
        let img = encoded(b"\xff\xd8\x00\x01image bytes \xfe\xfd");
        let b64 = img.base64();
        assert!(b64.contains('/'));
        let mut scrub = Scrub::new(Some(&Secret::new("sk-12345")));
        scrub.add_image(&data_url(&img), 0);
        let mut body = Vec::new();
        body.extend_from_slice("前缀 ".as_bytes());
        body.extend_from_slice(b"sk-12345\xff\xfe");
        body.extend_from_slice(data_url(&img).as_bytes());
        body.extend_from_slice("字".as_bytes());
        body.extend_from_slice(b64.as_bytes());
        body.extend_from_slice(b"\xe5\xad");
        body.extend_from_slice(data_url(&img).replace('/', "\\/").as_bytes());
        body.extend_from_slice(b64.replace('/', "\\/").as_bytes());
        body.extend_from_slice(b"sk-12345 tail");
        for limit in 0..=body.len() + 8 {
            assert_eq!(
                scrub.excerpt(&body, limit),
                reference(&scrub, &body, limit),
                "limit {limit}"
            );
        }
        let (full, cut) = scrub.excerpt(&body, usize::MAX);
        assert!(!cut);
        assert!(
            !full.contains("sk-") && !full.contains("base64") && !full.contains(&b64[..8]),
            "{full}"
        );
        assert_eq!(full.matches(r#"{"$image":0}"#).count(), 4);
        assert_eq!(full.matches("***").count(), 2);
        assert_eq!(scrub.text("x sk-12345"), "x ***");
        assert_eq!(scrub.head(b"sk-12345 ab", 5), "*** a");
    }

    /// 跨过 256 KiB 边界的凭据与图像数据整个替换；替换之后变短时，原本在边界之后的内容可以留下。
    #[test]
    fn replacements_straddling_the_cap_happen_before_the_cut() {
        const KEY: &str = "sk-straddle-0123456789";
        let img = encoded(
            &(0..3000u32)
                .map(|i| (i * 7 % 256) as u8)
                .collect::<Vec<_>>(),
        );
        let b64 = img.base64();
        let mut scrub = Scrub::new(Some(&Secret::new(KEY)));
        scrub.add_image(&b64, 0);

        let mut body = vec![b'a'; MAX_CALL_TEXT_BYTES - 5];
        body.extend_from_slice(KEY.as_bytes());
        body.extend_from_slice(&[b'z'; 100]);
        let r = response(Some(200), None, Duration::ZERO, Some(&body), &scrub);
        let text = r.body.unwrap();
        assert!(r.truncated);
        assert_eq!(r.body_bytes, body.len() as u64);
        assert_eq!(text.len(), MAX_CALL_TEXT_BYTES);
        assert!(text.ends_with("a***zz") && !text.contains("sk-"));

        let mut body = vec![b'a'; MAX_CALL_TEXT_BYTES - 100];
        body.extend_from_slice(b64.as_bytes());
        let (text, cut) = scrub.excerpt(&body, MAX_CALL_TEXT_BYTES);
        assert!(!cut);
        assert!(text.ends_with(r#"a{"$image":0}"#));

        let mut body = b64.repeat(100).into_bytes();
        assert!(body.len() > MAX_CALL_TEXT_BYTES);
        body.extend_from_slice(b"tail");
        let (text, cut) = scrub.excerpt(&body, MAX_CALL_TEXT_BYTES);
        assert!(!cut);
        assert_eq!(text, format!("{}tail", r#"{"$image":0}"#.repeat(100)));

        // 截短不落在字符中间；无效的字节按 U+FFFD 计
        let body = "字".repeat(MAX_CALL_TEXT_BYTES);
        let (text, cut) = scrub.excerpt(body.as_bytes(), MAX_CALL_TEXT_BYTES);
        assert!(cut && text.len() > MAX_CALL_TEXT_BYTES - 3 && text.len() <= MAX_CALL_TEXT_BYTES);
        let (text, cut) = scrub.excerpt(&vec![0xff; MAX_CALL_TEXT_BYTES], MAX_CALL_TEXT_BYTES);
        assert!(cut && text.chars().all(|c| c == '\u{fffd}'));
        assert_eq!(text.len(), MAX_CALL_TEXT_BYTES / 3 * 3);
    }

    /// 提取出的正文与思考链：先替换、后截断。
    #[test]
    fn extracted_texts_are_replaced_before_they_are_cut() {
        const KEY: &str = "sk-straddle-0123456789";
        let scrub = Scrub::new(Some(&Secret::new(KEY)));
        let content = format!(
            "{}{KEY}{}",
            "c".repeat(MAX_CALL_TEXT_BYTES - 5),
            "z".repeat(10)
        );
        let e = extraction(
            &scrub,
            Some(&content),
            Some(&format!("r {KEY}")),
            None,
            None,
            LlmReplyVerdict::Ok,
        );
        assert!(e.truncated);
        let c = e.content.unwrap();
        assert_eq!(c.len(), MAX_CALL_TEXT_BYTES);
        assert!(c.ends_with("c***zz") && !c.contains("sk-"));
        assert_eq!(e.reasoning.as_deref(), Some("r ***"));
        let e = extraction(&scrub, Some("ok"), None, None, None, LlmReplyVerdict::Ok);
        assert!(!e.truncated);
        assert_eq!((e.content.as_deref(), e.reasoning), (Some("ok"), None));
    }

    #[test]
    fn responses_are_decoded_redacted_and_capped() {
        let secret = Secret::new("sk-live-123");
        let scrub = Scrub::new(Some(&secret));
        let r = response(
            Some(401),
            None,
            Duration::from_millis(15),
            Some(b"{\"error\":\"bad key sk-live-123\"}\xff"),
            &scrub,
        );
        let body = r.body.unwrap();
        assert!(
            !body.contains("sk-live-123") && body.contains("***"),
            "{body}"
        );
        assert!(body.ends_with('\u{FFFD}'));
        assert_eq!(r.body_bytes, 32);
        assert!((r.latency_ms - 15.0).abs() < 1e-9);
        let big = vec![b'x'; MAX_CALL_TEXT_BYTES + 10];
        let r = response(
            Some(200),
            None,
            Duration::ZERO,
            Some(&big),
            &Scrub::default(),
        );
        assert!(r.truncated);
        assert_eq!(r.body.unwrap().len(), MAX_CALL_TEXT_BYTES);
        assert_eq!(r.body_bytes, big.len() as u64);
        let r = response(
            None,
            Some("connect failed: sk-live-123".into()),
            Duration::ZERO,
            None,
            &scrub,
        );
        assert_eq!(
            (r.body, r.body_bytes, r.error.as_deref()),
            (None, 0, Some("connect failed: ***"))
        );
    }
}
