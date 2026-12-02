//! 前端联调用的 LLM mock：`cargo run -p descrit-llm --features mock --example mock-llm [端口]`。
//!
//! 端口取第一个参数，或环境变量 `DESCRIT_MOCK_LLM_PORT`，默认 18081。不要求凭据（填任何值都可以）。
//! 模型名选择提供方级的行为（如 `mock/slow-500ms`、`mock/refuse`），图片左上角像素的颜色选择内容的场景，
//! 见 `descrit_llm::mock`。

use descrit_llm::mock::{LlmBehavior, MockLlm, MockLlmOptions};

fn port(var: &str, default: u16) -> u16 {
    let raw = std::env::args().nth(1).or_else(|| std::env::var(var).ok());
    match raw {
        Some(p) => p.parse().unwrap_or_else(|_| {
            eprintln!("invalid port: {p}");
            std::process::exit(2)
        }),
        None => default,
    }
}

fn main() {
    let options = MockLlmOptions {
        port: port("DESCRIT_MOCK_LLM_PORT", 18081),
        ..MockLlmOptions::default()
    };
    let mock = MockLlm::start_with(options).unwrap_or_else(|e| {
        eprintln!("cannot start the mock: {e}");
        std::process::exit(1)
    });
    println!("OpenAI-compatible base_url: {}", mock.openai_base_url());
    println!("Anthropic base_url:         {}", mock.anthropic_base_url());
    let models: Vec<&str> = LlmBehavior::ALL.iter().map(|b| b.model()).collect();
    println!("models: {}", models.join(", "));
    loop {
        std::thread::park();
    }
}
