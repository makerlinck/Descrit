//! M4b 用例测试（端口的内存实现）：提示词预设，标注时解析提示词，调用记录与重新生成的图像。

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use descrit_domain::prompt::{BUILTIN_NAME, PromptPurpose, body_sha256, desc};
use descrit_domain::{
    AssetId, CallAttemptKind, CallOutcome, CallRecord, CallStep, ErrorCode, ItemStatus, JobId,
    JobStatus, JsonMode, LlmProtocol, LlmReplyVerdict, Proposal, ProposalKind, RegionBox,
    RegionQuery, RegionQueryKind, RegionReply, RegionResult, RegionStatus, ResourceClass,
};

use crate::testing::{self, Harness};
use crate::testing_remote::{chat_reply, region_info};
use crate::{
    AnnotateRequest, AnnotatorRun, AppError, ChatReply, ChatRequest, DescriptionRunRequest, Event,
    Finish, LlmModelInput, LlmProviderInput, Part, PromptRefRequest, RegionProviderInput,
    RegionRunRequest, RemoteError, Role, Step, UnavailableKind,
};

const LLM: &str = "llm:local/qwen";
const REGION: &str = "region:la";
const BUILTIN: &str = "builtin:acquire.description";

const GOOD: &str = r#"{"nl": "A girl holds a red umbrella in the rain on a quiet street.",
    "links": [], "disagreements": []}"#;

fn setup(h: &Harness, concurrency: u32) {
    h.app
        .put_llm_provider(
            "local",
            LlmProviderInput {
                protocol: LlmProtocol::OpenAi,
                base_url: "http://127.0.0.1:8000/v1".into(),
                credential: None,
                concurrency,
                timeout_seconds: 60,
                models: vec![LlmModelInput {
                    key: None,
                    model: "qwen".into(),
                    json_mode: JsonMode::JsonSchema,
                    max_output_tokens: 4096,
                    max_image_edge: 1568,
                    revision: None,
                }],
            },
        )
        .unwrap();
    h.app
        .put_region_provider(
            "la",
            RegionProviderInput {
                base_url: "http://10.0.0.5:9000".into(),
                credential: None,
                concurrency,
                timeout_seconds: 60,
                max_image_edge: 1280,
            },
        )
        .unwrap();
    h.remote.region.on_info(|_| Ok(region_info("la-model")));
    h.remote
        .region
        .on_locate(|_, queries, _| Ok(boxes(queries)));
    h.remote.llm.on_chat(|_, _| Ok(chat_reply(GOOD)));
}

fn boxes(queries: &[RegionQuery]) -> RegionReply {
    RegionReply {
        model: "la-model".into(),
        revision: None,
        results: queries
            .iter()
            .map(|q| RegionResult {
                id: q.id.clone(),
                status: RegionStatus::Ok,
                boxes: vec![RegionBox {
                    bbox: [0.1, 0.1, 0.4, 0.6],
                    score: Some(0.8),
                    text: Some("© someone".into()),
                }],
                points: vec![],
                message: None,
            })
            .collect(),
        dropped_results: 0,
        invalid_boxes: 0,
    }
}

fn description(prompt: Option<(&str, Option<i64>)>) -> AnnotatorRun {
    AnnotatorRun::Description(DescriptionRunRequest {
        provider: LLM.into(),
        prompt: prompt.map(|(preset, version)| PromptRefRequest {
            preset: preset.into(),
            version,
        }),
        ..Default::default()
    })
}

fn watermark() -> AnnotatorRun {
    AnnotatorRun::Region(RegionRunRequest {
        provider: REGION.into(),
        localizable_terms: Some(false),
        fixed: Some(vec![RegionQueryKind::Watermark]),
        ..Default::default()
    })
}

fn annotate(h: &Harness, assets: &[AssetId], runs: Vec<AnnotatorRun>) -> JobId {
    h.app
        .annotate(AnnotateRequest {
            assets: assets.to_vec(),
            runs,
        })
        .unwrap()
}

fn set_width(h: &Harness, a: &AssetId, width: usize) {
    h.edit(|s| {
        let mut bytes = s.cas[a].clone();
        bytes.resize(width, 0);
        s.cas.insert(a.clone(), bytes);
    });
}

fn image_width(req: &ChatRequest) -> u32 {
    req.messages
        .iter()
        .flat_map(|m| &m.parts)
        .find_map(|p| match p {
            Part::Image { image, .. } => Some(image.width),
            _ => None,
        })
        .unwrap()
}

fn system_text(req: &ChatRequest) -> String {
    let m = &req.messages[0];
    assert_eq!(m.role, Role::System);
    match &m.parts[..] {
        [Part::Text(t)] => t.clone(),
        other => panic!("{other:?}"),
    }
}

fn call(h: &Harness, a: &AssetId, step: CallStep) -> CallRecord {
    h.state()
        .annotation_calls
        .get(&(a.clone(), step))
        .cloned()
        .unwrap_or_else(|| panic!("no {step:?} call for {a}"))
}

fn proposal(h: &Harness, a: &AssetId, provider: &str, kind: ProposalKind) -> Proposal {
    h.state()
        .proposals
        .values()
        .filter(|p| &p.asset_id == a && p.provider == provider && p.kind == kind)
        .max_by_key(|p| (p.created_at, p.id))
        .cloned()
        .unwrap_or_else(|| panic!("no {provider} {kind:?} proposal"))
}

fn kinds(r: &CallRecord) -> Vec<CallAttemptKind> {
    r.attempts.iter().map(|a| a.kind).collect()
}

fn verdicts(r: &CallRecord) -> Vec<Option<LlmReplyVerdict>> {
    r.attempts
        .iter()
        .map(|a| a.extracted.as_ref().map(|e| e.verdict))
        .collect()
}

#[test]
fn prompt_call_port_conformance_in_memory() {
    testing::prompt_call_port_conformance(testing::mem_store().as_ref());
}

#[test]
fn presets_are_created_renamed_versioned_and_deleted() {
    let h = Harness::new();
    let purpose = PromptPurpose::AcquireDescription;

    // 内置预设：来自程序，只有版本 1
    let list = h.app.prompt_presets(None).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].preset_id.to_string(), BUILTIN);
    assert_eq!(
        (list[0].name.as_str(), list[0].builtin),
        (BUILTIN_NAME, true)
    );
    assert_eq!(list[0].latest.sha256, body_sha256(desc::BUILTIN_BODY));
    assert_eq!(list[0].latest.created_at, None);
    let builtin = h.app.prompt_preset(BUILTIN).unwrap();
    assert_eq!(builtin.versions.len(), 1);
    assert_eq!(builtin.versions[0].body, desc::BUILTIN_BODY);

    // 新建：正文规范化；名称与正文不合法时 400，名称已存在（含内置预设的名称）时 409
    h.clear_events();
    let mine = h
        .app
        .create_prompt_preset(purpose, "  Mine ", "  Describe it.\r\nBriefly.\r  ")
        .unwrap();
    assert_eq!(mine.name, "Mine");
    assert_eq!(mine.versions.len(), 1);
    assert_eq!(mine.versions[0].body, "Describe it.\nBriefly.");
    assert_eq!(
        mine.versions[0].sha256,
        body_sha256("Describe it.\nBriefly.")
    );
    assert_eq!(h.events(), vec![Event::PromptsChanged]);
    let id = mine.preset_id.to_string();
    let path = |r: Result<crate::PromptPresetView, AppError>| match r {
        Err(AppError::InvalidAt { path, .. }) => path,
        other => panic!("{other:?}"),
    };
    let conflict = |r: Result<crate::PromptPresetView, AppError>| {
        assert!(matches!(r, Err(AppError::Conflict(_))), "{r:?}");
    };
    assert_eq!(path(h.app.create_prompt_preset(purpose, " ", "x")), "name");
    assert_eq!(
        path(h.app.create_prompt_preset(purpose, &"n".repeat(65), "x")),
        "name"
    );
    assert_eq!(
        path(h.app.create_prompt_preset(purpose, "a\tb", "x")),
        "name"
    );
    assert_eq!(
        path(h.app.create_prompt_preset(purpose, "ok", " \n ")),
        "body"
    );
    assert_eq!(
        path(h.app.create_prompt_preset(purpose, "ok", "a\u{7}b")),
        "body"
    );
    assert_eq!(
        path(h.app.create_prompt_preset(purpose, "ok", &"x".repeat(8001))),
        "body"
    );
    h.app
        .create_prompt_preset(purpose, "ok", &"语".repeat(8000))
        .unwrap();
    conflict(h.app.create_prompt_preset(purpose, BUILTIN_NAME, "x"));
    conflict(h.app.create_prompt_preset(purpose, "Mine", "x"));
    h.app.create_prompt_preset(purpose, "mine", "x").unwrap();

    // 列表：内置预设在前，其余按名称
    let names: Vec<_> = h
        .app
        .prompt_presets(Some(purpose))
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, [BUILTIN_NAME, "Mine", "mine", "ok"]);

    // 内置预设只读
    conflict(h.app.rename_prompt_preset(BUILTIN, "x"));
    assert!(matches!(
        h.app.delete_prompt_preset(BUILTIN),
        Err(AppError::Conflict(_))
    ));
    assert!(matches!(
        h.app.save_prompt_version(BUILTIN, "x"),
        Err(AppError::Conflict(_))
    ));

    // 改名：不产生版本；与其它预设或内置预设同名时 409
    let renamed = h.app.rename_prompt_preset(&id, "Mine 2").unwrap();
    assert_eq!(
        (renamed.name.as_str(), renamed.versions.len()),
        ("Mine 2", 1)
    );
    conflict(h.app.rename_prompt_preset(&id, "ok"));
    conflict(h.app.rename_prompt_preset(&id, BUILTIN_NAME));
    assert_eq!(path(h.app.rename_prompt_preset(&id, "")), "name");

    // 保存版本：与最新版本相同（规范化之后）时不产生版本
    h.clear_events();
    let (same, created) = h
        .app
        .save_prompt_version(&id, "Describe it.\r\nBriefly.\n")
        .unwrap();
    assert!(!created);
    assert_eq!(same.versions.len(), 1);
    assert!(h.events().is_empty());
    let (v2, created) = h.app.save_prompt_version(&id, "Two.").unwrap();
    assert!(created);
    let numbers: Vec<_> = v2.versions.iter().map(|v| v.version).collect();
    assert_eq!(numbers, [2, 1]);
    assert_eq!(h.events(), vec![Event::PromptsChanged]);
    // 回到更早的内容：同样产生新版本
    let (v3, created) = h
        .app
        .save_prompt_version(&id, "Describe it.\nBriefly.")
        .unwrap();
    assert!(created);
    assert_eq!(v3.versions[0].version, 3);
    assert_eq!(v3.versions[0].sha256, v3.versions[2].sha256);
    assert!(matches!(
        h.app.save_prompt_version(&id, ""),
        Err(AppError::InvalidAt { .. })
    ));

    // 不存在（含 id 不合法）：404
    for missing in [
        "01ARZ3NDEKTSV4RRFFQ69G5FAV",
        "garbage",
        "builtin:other",
        "builtin:",
    ] {
        assert!(
            matches!(h.app.prompt_preset(missing), Err(AppError::NotFound(_))),
            "{missing}"
        );
        assert!(matches!(
            h.app.delete_prompt_preset(missing),
            Err(AppError::NotFound(_))
        ));
        assert!(matches!(
            h.app.save_prompt_version(missing, "x"),
            Err(AppError::NotFound(_))
        ));
    }

    // 删除：连同版本
    h.app.delete_prompt_preset(&id).unwrap();
    assert!(matches!(
        h.app.prompt_preset(&id),
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        h.app.delete_prompt_preset(&id),
        Err(AppError::NotFound(_))
    ));
    assert!(
        h.state()
            .prompt_versions
            .keys()
            .all(|(p, _)| p.to_string() != id)
    );
}

#[test]
fn submit_checks_the_prompt_reference() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    setup(&h, 2);
    let id = h
        .app
        .create_prompt_preset(PromptPurpose::AcquireDescription, "Mine", "Body.")
        .unwrap()
        .preset_id
        .to_string();
    let invalid = |prompt: (&str, Option<i64>)| match h.app.annotate(AnnotateRequest {
        assets: vec![a.clone()],
        runs: vec![watermark(), description(Some(prompt))],
    }) {
        Err(AppError::InvalidAt { path, .. }) => path,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        invalid(("01ARZ3NDEKTSV4RRFFQ69G5FAV", None)),
        "runs[1].prompt"
    );
    assert_eq!(invalid(("garbage", None)), "runs[1].prompt");
    assert_eq!(invalid(("builtin:other", None)), "runs[1].prompt");
    assert_eq!(invalid((&id, Some(2))), "runs[1].prompt");
    assert_eq!(invalid((BUILTIN, Some(2))), "runs[1].prompt");
    assert_eq!(invalid((&id, Some(0))), "runs[1].prompt.version");
    for ok in [
        (id.as_str(), None),
        (id.as_str(), Some(1)),
        (BUILTIN, Some(1)),
    ] {
        h.app
            .annotate(AnnotateRequest {
                assets: vec![a.clone()],
                runs: vec![description(Some(ok))],
            })
            .unwrap();
    }
}

#[test]
fn each_execution_resolves_the_prompt() {
    let h = Harness::new();
    let assets: Vec<AssetId> = (1..=4).map(|n| h.seed_asset(n)).collect();
    setup(&h, 2);
    let purpose = PromptPurpose::AcquireDescription;
    let mine = h
        .app
        .create_prompt_preset(purpose, "Short", "Write one short sentence.")
        .unwrap();
    let id = mine.preset_id.to_string();

    // 跟随最新版本：system 消息为正文、一个换行与输出约定；提议记下预设、版本与正文的 SHA-256
    annotate(&h, &assets[..1], vec![description(Some((&id, None)))]);
    annotate(&h, &assets[1..2], vec![description(None)]);
    h.run_all();
    let chats = h.remote.llm.calls();
    assert_eq!(chats.len(), 2);
    let systems: Vec<String> = chats.iter().map(|c| system_text(&c.request)).collect();
    assert!(systems.contains(&format!(
        "Write one short sentence.\n{}",
        desc::OUTPUT_CONTRACT
    )));
    assert!(systems.contains(&desc::system_message(desc::BUILTIN_BODY)));
    let nl = proposal(&h, &assets[0], LLM, ProposalKind::Nl);
    let payload: serde_json::Value = serde_json::from_str(&nl.payload_json).unwrap();
    assert_eq!(payload["run"]["prompt_version"], "desc.v2");
    assert_eq!(
        payload["run"]["prompt"],
        serde_json::json!({
            "preset": id,
            "version": 1,
            "sha256": body_sha256("Write one short sentence."),
        })
    );
    let builtin_nl = proposal(&h, &assets[1], LLM, ProposalKind::Nl);
    let payload: serde_json::Value = serde_json::from_str(&builtin_nl.payload_json).unwrap();
    assert_eq!(payload["run"]["prompt"]["preset"], BUILTIN);
    assert_ne!(nl.params_hash, builtin_nl.params_hash, "正文不同，参数不同");
    // 改名不改变参数
    h.app.rename_prompt_preset(&id, "Renamed").unwrap();
    annotate(&h, &assets[..1], vec![description(Some((&id, None)))]);
    h.run_all();
    assert_eq!(
        h.state()
            .proposals
            .values()
            .filter(|p| p.asset_id == assets[0] && p.kind == ProposalKind::Nl)
            .count(),
        1,
        "同样的结果、同样的参数：不产生新的提议"
    );

    // 第一次执行失败；保存新版本之后重试：重新解析为新版本
    h.remote.llm.on_chat(|_, _| {
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::Server,
            status: Some(503),
            message: "HTTP 503".into(),
        })
    });
    let follow = annotate(&h, &assets[2..3], vec![description(Some((&id, None)))]);
    let pinned = annotate(&h, &assets[3..4], vec![description(Some((&id, Some(1))))]);
    h.run_all();
    assert_eq!(h.state().jobs[&follow].failed, 1);
    h.app.save_prompt_version(&id, "Version two.").unwrap();
    h.remote.llm.on_chat(|_, _| Ok(chat_reply(GOOD)));
    let before = h.remote.llm.calls().len();
    h.app.retry_job(follow).unwrap();
    h.app.retry_job(pinned).unwrap();
    h.run_all();
    let systems: Vec<String> = h.remote.llm.calls()[before..]
        .iter()
        .map(|c| system_text(&c.request))
        .collect();
    assert_eq!(systems.len(), 2);
    assert!(systems.contains(&format!("Version two.\n{}", desc::OUTPUT_CONTRACT)));
    assert!(systems.contains(&format!(
        "Write one short sentence.\n{}",
        desc::OUTPUT_CONTRACT
    )));
    let used = |a: &AssetId| {
        let nl = proposal(&h, a, LLM, ProposalKind::Nl);
        let payload: serde_json::Value = serde_json::from_str(&nl.payload_json).unwrap();
        payload["run"]["prompt"]["version"].as_u64().unwrap()
    };
    assert_eq!((used(&assets[2]), used(&assets[3])), (2, 1));

    // 预设被删除：引用它的任务在开始执行时整体失败（prompt_not_found），不能重试
    let job = annotate(&h, &assets[..1], vec![description(Some((&id, None)))]);
    h.app.delete_prompt_preset(&id).unwrap();
    let before = h.remote.llm.calls().len();
    h.run_all();
    let j = h.state().jobs[&job].clone();
    assert_eq!(j.status, JobStatus::Failed);
    assert_eq!(
        j.error.as_ref().map(|e| e.code),
        Some(ErrorCode::PromptNotFound)
    );
    assert_eq!(h.remote.llm.calls().len(), before, "没有发出请求");
    assert!(matches!(h.app.retry_job(job), Err(AppError::Conflict(_))));
    // 固定版本同样在开始执行时检查
    let other = h
        .app
        .create_prompt_preset(purpose, "Other", "Other body.")
        .unwrap()
        .preset_id
        .to_string();
    let job = annotate(&h, &assets[..1], vec![description(Some((&other, Some(1))))]);
    h.app.delete_prompt_preset(&other).unwrap();
    h.run_all();
    assert_eq!(
        h.state().jobs[&job].error.as_ref().map(|e| e.code),
        Some(ErrorCode::PromptNotFound)
    );
}

#[test]
fn successful_steps_record_their_calls_and_proposals() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    set_width(&h, &a, 3000);
    setup(&h, 2);
    let job = annotate(
        &h,
        std::slice::from_ref(&a),
        vec![watermark(), description(None)],
    );
    h.run_all();
    assert_eq!(h.state().jobs[&job].status, JobStatus::Done);

    let region = call(&h, &a, CallStep::Region);
    let described = call(&h, &a, CallStep::Description);
    for r in [&region, &described] {
        assert_eq!(r.outcome, CallOutcome::Ok);
        assert_eq!((r.job_id, r.item_key.as_str()), (job, a.as_str()));
        assert_eq!(kinds(r), [CallAttemptKind::Initial]);
        assert_eq!(r.error, None);
        assert!(!r.truncated);
        // 解码时的长边为两步中较大的上限
        assert_eq!(r.decode_edge, 1568);
        assert_eq!(r.images.len(), 1);
        assert!(r.attempts[0].request.body.contains(r#"{"$image":0}"#));
    }
    assert_ne!(region.call_id, described.call_id);
    assert_eq!(region.provider, REGION);
    assert_eq!(region.provider_version, "la-model@-");
    assert_eq!(region.images[0].max_edge, 1280);
    assert_eq!(region.prompt, None);
    assert_eq!(described.provider, LLM);
    assert_eq!(described.images[0].max_edge, 1568);
    assert_eq!(
        verdicts(&described),
        [Some(LlmReplyVerdict::Ok)],
        "回复的解析结论"
    );
    let prompt = described.prompt.clone().unwrap();
    assert_eq!(prompt.preset.to_string(), BUILTIN);
    assert_eq!(prompt.version, 1);
    assert_eq!(prompt.sha256, body_sha256(desc::BUILTIN_BODY));
    assert_eq!(prompt.prompt_version, "desc.v2");
    assert_eq!(
        prompt.body_length as usize,
        desc::BUILTIN_BODY.encode_utf16().count()
    );
    // 各步带它产生的提议，参数与提议相同
    let items = proposal(&h, &a, REGION, ProposalKind::Items);
    let nl = proposal(&h, &a, LLM, ProposalKind::Nl);
    assert_eq!(region.proposal_ids, [items.id]);
    assert_eq!(described.proposal_ids, [nl.id]);
    assert_eq!(region.params_hash, items.params_hash);
    assert_eq!(described.params_hash, nl.params_hash);

    // 发送的图像：原图（3000 宽）解码时缩小到 1568，区域一步再缩小到 1280
    assert_eq!(described.images[0].width, 1568);
    assert_eq!(region.images[0].width, 1280);
    // 重新生成发送的图像：与当时发送的相同
    for r in [&described, &region] {
        let image = h.app.call_image(&r.call_id.to_string(), 0).unwrap();
        assert!(image.matches, "{:?}", r.step);
        assert_eq!(descrit_domain::sha256_of(&image.jpeg), r.images[0].sha256);
    }
    // 生成图像的处理方式变了：同样返回，结论为不一致
    h.remote.llm.change_encoding();
    let image = h.app.call_image(&described.call_id.to_string(), 0).unwrap();
    assert!(!image.matches);
    for (id, index) in [
        (described.call_id.to_string(), 1),
        ("01ARZ3NDEKTSV4RRFFQ69G5FAV".to_string(), 0),
        ("garbage".to_string(), 0),
    ] {
        assert!(
            matches!(h.app.call_image(&id, index), Err(AppError::NotFound(_))),
            "{id} {index}"
        );
    }

    // 再运行一次：结果不变（不写提议），记录整条替换为新的调用（没有提议）
    let again = annotate(&h, std::slice::from_ref(&a), vec![description(None)]);
    h.run_all();
    let replaced = call(&h, &a, CallStep::Description);
    assert_ne!(replaced.call_id, described.call_id);
    assert_eq!(replaced.job_id, again);
    assert!(replaced.proposal_ids.is_empty());
    assert_eq!(
        call(&h, &a, CallStep::Region).call_id,
        region.call_id,
        "区域一步没有运行"
    );
    assert!(matches!(
        h.app.call_image(&described.call_id.to_string(), 0),
        Err(AppError::NotFound(_))
    ));
}

#[test]
fn failed_steps_record_every_attempt() {
    let h = Harness::new();
    let assets: Vec<AssetId> = (1..=6).map(|n| h.seed_asset(n)).collect();
    for (a, w) in assets.iter().zip([30, 40, 50, 60, 70, 80]) {
        set_width(&h, a, w);
    }
    setup(&h, 2);
    let seen: Arc<Mutex<HashMap<u32, usize>>> = Arc::default();
    let counts = seen.clone();
    h.remote.llm.on_chat(move |_, req| {
        let width = image_width(req);
        let n = {
            let mut c = counts.lock().unwrap();
            let n = c.entry(width).or_default();
            *n += 1;
            *n
        };
        match (width, n) {
            // 传输重试一次之后成功
            (30, _) => Ok(ChatReply {
                attempts: 2,
                ..chat_reply(GOOD)
            }),
            // 重试用尽
            (40, _) => Err(RemoteError::Unavailable {
                kind: UnavailableKind::Server,
                status: Some(503),
                message: "HTTP 503".into(),
            }),
            // 拒绝回答
            (50, _) => Ok(ChatReply {
                finish: Finish::Refused,
                ..chat_reply("")
            }),
            // 无效的回复，修复之后可用
            (60, 1) => Ok(chat_reply("not json at all")),
            // 修复之后仍然无效
            (70, _) => Ok(chat_reply("still not json")),
            _ => Ok(chat_reply(GOOD)),
        }
    });
    let job = annotate(&h, &assets[..5], vec![description(None)]);
    h.run_all();
    let j = h.state().jobs[&job].clone();
    assert_eq!((j.done, j.failed), (2, 3), "{:?}", j.error);

    let retried = call(&h, &assets[0], CallStep::Description);
    assert_eq!(retried.outcome, CallOutcome::Ok);
    assert_eq!(
        kinds(&retried),
        [CallAttemptKind::Initial, CallAttemptKind::Retry]
    );
    let statuses: Vec<_> = retried.attempts.iter().map(|a| a.response.status).collect();
    assert_eq!(statuses, [Some(503), Some(200)]);
    assert_eq!(retried.proposal_ids.len(), 1);

    let exhausted = call(&h, &assets[1], CallStep::Description);
    assert_eq!(exhausted.outcome, CallOutcome::Failed);
    assert_eq!(
        kinds(&exhausted),
        [
            CallAttemptKind::Initial,
            CallAttemptKind::Retry,
            CallAttemptKind::Retry
        ]
    );
    let error = exhausted.error.clone().unwrap();
    assert_eq!(error.code, ErrorCode::LlmUnavailable);
    assert_eq!(error.provider.as_deref(), Some(LLM));
    assert_eq!(
        Some(&error),
        h.state().items[&job][1].error.as_ref(),
        "同任务项的错误"
    );
    assert!(exhausted.proposal_ids.is_empty());

    let refused = call(&h, &assets[2], CallStep::Description);
    assert_eq!(refused.outcome, CallOutcome::Failed);
    assert_eq!(verdicts(&refused), [Some(LlmReplyVerdict::Refused)]);
    assert_eq!(refused.error.unwrap().code, ErrorCode::ProviderRefused);

    let repaired = call(&h, &assets[3], CallStep::Description);
    assert_eq!(repaired.outcome, CallOutcome::Ok);
    assert_eq!(
        kinds(&repaired),
        [CallAttemptKind::Initial, CallAttemptKind::Repair]
    );
    assert_eq!(
        verdicts(&repaired),
        [Some(LlmReplyVerdict::NotJson), Some(LlmReplyVerdict::Ok)]
    );
    assert_eq!(repaired.images.len(), 1, "修复轮重复发送的图像只列一次");
    assert!(
        repaired.attempts[1]
            .request
            .body
            .contains(r#"{"$image":0}"#)
    );

    let invalid = call(&h, &assets[4], CallStep::Description);
    assert_eq!(invalid.outcome, CallOutcome::Failed);
    assert_eq!(
        kinds(&invalid),
        [CallAttemptKind::Initial, CallAttemptKind::Repair]
    );
    assert_eq!(
        invalid.error.unwrap().code,
        ErrorCode::ProviderOutputInvalid
    );
    assert!(
        !h.state()
            .annotation_calls
            .contains_key(&(assets[5].clone(), CallStep::Description)),
        "没有运行的资源没有记录"
    );

    // 区域一步失败：画面描述没有开始，没有它的记录
    h.remote.region.on_locate(|_, _, _| {
        Err(RemoteError::Rejected {
            status: 422,
            message: "HTTP 422".into(),
        })
    });
    annotate(&h, &assets[5..], vec![watermark(), description(None)]);
    h.run_all();
    let rejected = call(&h, &assets[5], CallStep::Region);
    assert_eq!(rejected.outcome, CallOutcome::Failed);
    assert_eq!(rejected.attempts.len(), 1);
    assert_eq!(rejected.error.unwrap().code, ErrorCode::ProviderRefused);
    assert!(
        !h.state()
            .annotation_calls
            .contains_key(&(assets[5].clone(), CallStep::Description))
    );
}

#[test]
fn cancelled_steps_are_recorded() {
    let h = Harness::new();
    let assets: Vec<AssetId> = (1..=2).map(|n| h.seed_asset(n)).collect();
    setup(&h, 2);
    // 之前的一次成功的记录
    annotate(&h, &assets, vec![description(None)]);
    h.run_all();
    let before = call(&h, &assets[0], CallStep::Description);

    let started = Arc::new(AtomicUsize::new(0));
    let seen = started.clone();
    h.remote.llm.on_chat_concurrent(move |_, _, cancel| {
        seen.fetch_add(1, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if cancel.load(Ordering::SeqCst) {
                return Err(RemoteError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(chat_reply(GOOD))
    });
    let job = annotate(&h, &assets, vec![description(Some((BUILTIN, Some(1))))]);
    assert_eq!(
        h.app.claim_next_job(&[ResourceClass::Llm]).unwrap(),
        Some(job)
    );
    assert!(matches!(h.app.run_job_step(job), Ok(Step::Continue(_))));
    let app = h.app.clone();
    std::thread::scope(|scope| {
        let step = scope.spawn(move || app.run_job_step(job));
        let deadline = Instant::now() + Duration::from_secs(10);
        while started.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        h.app.cancel_job(job).unwrap();
        assert!(matches!(step.join().unwrap(), Ok(Step::Continue(_))));
    });
    assert!(
        h.state().items[&job]
            .iter()
            .all(|i| i.status == ItemStatus::Pending),
        "被中止的项不写结果"
    );
    for a in &assets {
        let r = call(&h, a, CallStep::Description);
        assert_eq!(r.outcome, CallOutcome::Cancelled);
        assert_eq!(r.job_id, job);
        assert_eq!(r.error, None);
        assert_eq!(r.attempts.len(), 1);
        assert_eq!(r.attempts[0].response.status, None);
        assert!(r.proposal_ids.is_empty());
    }
    assert_ne!(
        call(&h, &assets[0], CallStep::Description).call_id,
        before.call_id
    );
}

/// 没有取消请求却报告了中止（适配器的问题）：这一项按不可用失败，调用记录同样为 failed、带这一步的错误。
#[test]
fn uncancelled_interruption_is_recorded_as_failure() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    setup(&h, 1);
    h.remote.llm.on_chat(|_, _| Err(RemoteError::Cancelled));
    let job = annotate(&h, std::slice::from_ref(&a), vec![description(None)]);
    h.run_all();
    let item = h.state().items[&job][0].clone();
    assert_eq!(item.status, ItemStatus::Failed);
    let r = call(&h, &a, CallStep::Description);
    assert_eq!(r.outcome, CallOutcome::Failed);
    let error = r.error.clone().unwrap();
    assert_eq!(error.code, ErrorCode::LlmUnavailable);
    assert!(
        error.message.contains("without a cancel request"),
        "{error:?}"
    );
    assert_eq!(Some(&error), item.error.as_ref(), "同任务项的错误");
    assert_eq!(r.attempts.len(), 1);
}

/// 一个请求都没有发出就结束的一步（排队时被取消）不写记录，也不替换已有的记录；发出了请求的一步照常写入。
#[test]
fn steps_without_requests_leave_no_record() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    setup(&h, 1);
    let first = annotate(
        &h,
        std::slice::from_ref(&a),
        vec![watermark(), description(None)],
    );
    h.run_all();
    let before = call(&h, &a, CallStep::Description);
    assert_eq!(before.job_id, first);

    // 区域一步返回之后任务被中止：画面描述的调用进入时取消标记已经置位，没有发出请求
    let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let once = fired.clone();
    h.remote
        .region
        .on_locate_cancellable(move |_, queries, _, cancel| {
            if !once.swap(true, Ordering::SeqCst) {
                cancel.store(true, Ordering::SeqCst);
            }
            Ok(boxes(queries))
        });
    let job = annotate(
        &h,
        std::slice::from_ref(&a),
        vec![watermark(), description(None)],
    );
    assert_eq!(
        h.app
            .claim_next_job(&[
                ResourceClass::Cpu,
                ResourceClass::Gpu,
                ResourceClass::Net,
                ResourceClass::Llm,
            ])
            .unwrap(),
        Some(job)
    );
    for _ in 0..5 {
        if fired.load(Ordering::SeqCst) {
            break;
        }
        assert!(matches!(h.app.run_job_step(job), Ok(Step::Continue(_))));
    }
    assert!(fired.load(Ordering::SeqCst));
    let llm_calls = h.remote.llm.calls().len();
    assert_eq!(h.state().items[&job][0].status, ItemStatus::Pending);
    let region = call(&h, &a, CallStep::Region);
    assert_eq!((region.job_id, region.outcome), (job, CallOutcome::Ok));
    assert_eq!(
        call(&h, &a, CallStep::Description),
        before,
        "没有发出请求：之前的记录不被替换"
    );
    let last = h.remote.llm.logs().pop().unwrap();
    assert!(last.attempts.is_empty() && last.images.is_empty());

    // 之后继续执行：这一步发出了请求，记录被替换
    for _ in 0..10 {
        if matches!(h.app.run_job_step(job).unwrap(), Step::Finished(_)) {
            break;
        }
    }
    assert!(h.remote.llm.calls().len() > llm_calls);
    let after = call(&h, &a, CallStep::Description);
    assert_eq!((after.job_id, after.outcome), (job, CallOutcome::Ok));
}

/// app 层把适配器交回的调用记录原样交给存储：尝试（只改写解析结论）与图像的清单都与适配器记下的相同。
#[test]
fn records_hold_the_adapter_logs() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    setup(&h, 1);
    let n = Arc::new(AtomicUsize::new(0));
    let seen = n.clone();
    h.remote.llm.on_chat(move |_, _| {
        if seen.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(chat_reply("not json at all"))
        } else {
            Ok(ChatReply {
                attempts: 2,
                ..chat_reply(GOOD)
            })
        }
    });
    annotate(
        &h,
        std::slice::from_ref(&a),
        vec![watermark(), description(None)],
    );
    h.run_all();
    let region = call(&h, &a, CallStep::Region);
    let log = h.remote.region.logs().pop().unwrap();
    assert_eq!(region.attempts, log.attempts);
    assert_eq!(region.images, log.images);

    let described = call(&h, &a, CallStep::Description);
    let mut log = h.remote.llm.logs().pop().unwrap();
    assert_eq!(
        kinds(&described),
        [
            CallAttemptKind::Initial,
            CallAttemptKind::Repair,
            CallAttemptKind::Retry
        ]
    );
    assert_eq!(
        verdicts(&described),
        [
            Some(LlmReplyVerdict::NotJson),
            None,
            Some(LlmReplyVerdict::Ok)
        ]
    );
    for (logged, stored) in log.attempts.iter_mut().zip(&described.attempts) {
        if let (Some(l), Some(s)) = (logged.extracted.as_mut(), stored.extracted.as_ref()) {
            l.verdict = s.verdict;
        }
    }
    assert_eq!(described.attempts, log.attempts);
    assert_eq!(described.images, log.images);
}
