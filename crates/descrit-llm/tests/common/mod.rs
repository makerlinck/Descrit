//! 测试的公共部分：生产路径的 descrit-net 客户端（不经代理）、记录等待时长的退避、端点与请求的构造。

#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use descrit_app::{
    Cancel, ChatMessage, ChatRequest, LlmEndpoint, OutputSchema, Part, RegionEndpoint, RgbaImage,
    Role, Secret,
};
use descrit_domain::{JsonMode, LlmProtocol};
use descrit_llm::{RemoteClients, Sleeper};
use descrit_net::{Client, NetConfig, ProxySetting};

pub fn net() -> Client {
    let mut config = NetConfig::new("descrit-llm-tests/0");
    config.proxy = ProxySetting::Disabled;
    config.connect_timeout = Duration::from_secs(5);
    Client::new(config).expect("descrit-net client")
}

/// 不真正等待，记录每次等待的时长（被取消时返回 false）。
#[derive(Default)]
pub struct RecordingSleeper {
    waits: Mutex<Vec<Duration>>,
}

impl RecordingSleeper {
    pub fn waits(&self) -> Vec<Duration> {
        self.waits.lock().unwrap().clone()
    }
}

impl Sleeper for RecordingSleeper {
    fn sleep(&self, duration: Duration, cancel: &AtomicBool) -> bool {
        self.waits.lock().unwrap().push(duration);
        !cancel.load(Ordering::SeqCst)
    }
}

/// 注入了 [`RecordingSleeper`] 的客户端。
pub fn clients() -> (RemoteClients, Arc<RecordingSleeper>) {
    let sleeper = Arc::new(RecordingSleeper::default());
    (RemoteClients::with_sleeper(net(), sleeper.clone()), sleeper)
}

pub fn cancel() -> Cancel {
    Arc::new(AtomicBool::new(false))
}

/// `delay` 之后置位取消标记。
pub fn cancel_after(delay: Duration) -> (Cancel, thread::JoinHandle<Instant>) {
    let flag = cancel();
    let f = flag.clone();
    let handle = thread::spawn(move || {
        thread::sleep(delay);
        f.store(true, Ordering::SeqCst);
        Instant::now()
    });
    (flag, handle)
}

pub fn llm_endpoint(protocol: LlmProtocol, base_url: String, secret: Option<&str>) -> LlmEndpoint {
    LlmEndpoint {
        protocol,
        base_url,
        secret: secret.map(Secret::new),
        timeout: Duration::from_secs(20),
        limiter: None,
        retry: false,
    }
}

pub fn region_endpoint(base_url: String, secret: Option<&str>) -> RegionEndpoint {
    RegionEndpoint {
        base_url,
        secret: secret.map(Secret::new),
        timeout: Duration::from_secs(20),
        limiter: None,
        retry: false,
    }
}

pub const REFERENCES: &str = r#"{"terms":[{"name":"red_umbrella","wording":"red umbrella"},{"name":"wooden_table","wording":"wooden table"}],"regions":[{"id":"R1","label":"object","terms":["red_umbrella"],"box":[360,120,610,540]}]}"#;

pub fn schema() -> OutputSchema {
    OutputSchema {
        name: "descrit_nl".into(),
        schema: serde_json::json!({
            "type": "object",
            "properties": {"nl": {"type": "string"}},
            "required": ["nl"],
            "additionalProperties": false
        }),
    }
}

/// system + user（图像与带 References 的文字）。
pub fn chat_request(model: &str, json_mode: JsonMode, image: Option<RgbaImage>) -> ChatRequest {
    let mut parts = Vec::new();
    if let Some(image) = image {
        parts.push(Part::Image {
            image: Arc::new(image),
            max_edge: 1568,
        });
    }
    parts.push(Part::Text(format!(
        "Describe the image.\nReferences:\n{REFERENCES}\nReply with JSON only."
    )));
    ChatRequest {
        model: model.into(),
        json_mode,
        schema: (json_mode == JsonMode::JsonSchema).then(schema),
        max_output_tokens: 1024,
        messages: vec![
            ChatMessage {
                role: Role::System,
                parts: vec![Part::Text("You are a careful image annotator.".into())],
            },
            ChatMessage {
                role: Role::User,
                parts,
            },
        ],
    }
}
