//! 前端联调用的区域提供方 mock：`cargo run -p descrit-llm --features mock --example mock-region [端口]`。
//!
//! 端口取第一个参数，或环境变量 `DESCRIT_MOCK_REGION_PORT`，默认 18082。不要求凭据。base_url 的路径前缀
//! 选择提供方级的行为（如 `{base}/slow`、`{base}/429`），图片左上角像素的颜色选择单张图片的场景，
//! 见 `descrit_llm::mock`。

use descrit_llm::mock::{MockRegion, MockRegionOptions, RegionBehavior};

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
    let options = MockRegionOptions {
        port: port("DESCRIT_MOCK_REGION_PORT", 18082),
        ..MockRegionOptions::default()
    };
    let mock = MockRegion::start_with(options).unwrap_or_else(|e| {
        eprintln!("cannot start the mock: {e}");
        std::process::exit(1)
    });
    println!("region base_url: {}", mock.base_url());
    for b in RegionBehavior::ALL.iter().skip(1) {
        println!("  {:<18} {}", b.segment(), mock.url(*b));
    }
    loop {
        std::thread::park();
    }
}
