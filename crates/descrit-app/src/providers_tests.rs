//! 远程提供方、凭据、设置（自动填充与 NL 门槛）、标注提供方列表与可定位词条的用例测试（端口的内存实现）。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use descrit_domain::{
    JsonMode, LlmProtocol, ProposalKind, ProviderRef, ProviderType, RegionReply, RegionResult,
    RegionStatus, RemoteProviderProblem, TermCategory,
};

use crate::testing::Harness;
use crate::testing_remote::{chat_reply, region_info};
use crate::{
    AppError, AutofillPatch, ConflictDetails, EndpointError, Event, Finish, LlmEndpointInput,
    LlmModelInput, LlmProviderInput, ModelListing, NlGatePatch, Part, RegionProviderInput,
    RemoteError, RemoteFailureKind, SettingsPatch, TermCreate, TermPatch, UnavailableKind,
};

const SECRET: &str = "sk-live-PLAINTEXT-7c1e93";

fn model(name: &str) -> LlmModelInput {
    LlmModelInput {
        key: None,
        model: name.into(),
        json_mode: JsonMode::JsonSchema,
        max_output_tokens: 4096,
        max_image_edge: 1568,
        revision: None,
    }
}

fn llm_input(credential: Option<&str>, models: Vec<LlmModelInput>) -> LlmProviderInput {
    LlmProviderInput {
        protocol: LlmProtocol::OpenAi,
        base_url: "http://127.0.0.1:8000/v1/".into(),
        credential: credential.map(Into::into),
        concurrency: 3,
        timeout_seconds: 120,
        models,
    }
}

fn region_input(credential: Option<&str>) -> RegionProviderInput {
    RegionProviderInput {
        base_url: "http://10.0.0.5:9000".into(),
        credential: credential.map(Into::into),
        concurrency: 2,
        timeout_seconds: 60,
        max_image_edge: 1280,
    }
}

fn endpoint(credential: Option<&str>) -> LlmEndpointInput {
    LlmEndpointInput {
        protocol: LlmProtocol::OpenAi,
        base_url: "http://127.0.0.1:8000/v1".into(),
        credential: credential.map(Into::into),
        timeout_seconds: 30,
    }
}

fn invalid_path(r: Result<impl std::fmt::Debug, AppError>) -> String {
    match r {
        Err(AppError::InvalidAt { path, .. }) => path,
        other => panic!("expected InvalidAt, got {other:?}"),
    }
}

fn used_by_kinds(r: Result<impl std::fmt::Debug, AppError>) -> Vec<ProposalKind> {
    match r {
        Err(AppError::ConflictWith {
            details: ConflictDetails::UsedByKinds(k),
            ..
        }) => k,
        other => panic!("expected used_by conflict, got {other:?}"),
    }
}

#[test]
fn credentials_are_normalized_listed_and_protected_by_references() {
    let h = Harness::new();
    let (info, created) = h
        .app
        .put_credential("openai", &format!("  {SECRET}\n"))
        .unwrap();
    assert!(created);
    assert_eq!((info.name.as_str(), info.used_by.len()), ("openai", 0));
    assert_eq!(
        h.remote.secrets.plaintext("openai").as_deref(),
        Some(SECRET)
    );
    assert_eq!(h.events(), vec![Event::CredentialsChanged]);
    let (_, created) = h.app.put_credential("openai", "sk-2").unwrap();
    assert!(!created);

    let long = "x".repeat(4097);
    for (name, secret, path) in [
        ("Bad", "x", "name"),
        ("models", "x", "secret-ok"),
        ("ok", "   ", "secret"),
        ("ok", "a\u{1}b", "secret"),
        ("ok", long.as_str(), "secret"),
    ] {
        let r = h.app.put_credential(name, secret);
        if path == "secret-ok" {
            // 凭据名称没有保留值
            assert!(r.is_ok());
            continue;
        }
        assert_eq!(invalid_path(r), path, "{name} {secret:?}");
    }

    h.app
        .put_llm_provider("p", llm_input(Some("openai"), vec![model("gpt-4o")]))
        .unwrap();
    h.app
        .put_region_provider("la", region_input(Some("openai")))
        .unwrap();
    let list = h.app.credentials().unwrap();
    assert_eq!(
        list.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["models", "openai"]
    );
    let refs = vec![
        ProviderRef {
            kind: ProviderType::Llm,
            name: "p".into(),
        },
        ProviderRef {
            kind: ProviderType::Region,
            name: "la".into(),
        },
    ];
    assert_eq!(list[1].used_by, refs);
    match h.app.delete_credential("openai") {
        Err(AppError::ConflictWith {
            details: ConflictDetails::UsedByProviders(r),
            ..
        }) => assert_eq!(r, refs),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        h.app.delete_credential("missing"),
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        h.app.delete_credential("Bad/Name"),
        Err(AppError::NotFound(_))
    ));
    h.clear_events();
    h.app.delete_credential("models").unwrap();
    assert_eq!(h.events(), vec![Event::CredentialsChanged]);
    assert_eq!(h.remote.secrets.plaintext("models"), None);
}

#[test]
fn llm_provider_validation() {
    let h = Harness::new();
    let ok = || llm_input(None, vec![model("gpt-4o")]);
    assert_eq!(invalid_path(h.app.put_llm_provider("models", ok())), "name");
    assert_eq!(invalid_path(h.app.put_llm_provider("test", ok())), "name");
    assert_eq!(invalid_path(h.app.put_llm_provider("Upper", ok())), "name");
    let mut i = ok();
    i.base_url = "ftp://example.com".into();
    assert_eq!(invalid_path(h.app.put_llm_provider("p", i)), "base_url");
    let mut i = ok();
    i.base_url = "http://user:pw@example.com".into();
    assert_eq!(invalid_path(h.app.put_llm_provider("p", i)), "base_url");
    let mut i = ok();
    i.credential = Some("missing".into());
    assert_eq!(invalid_path(h.app.put_llm_provider("p", i)), "credential");
    let mut i = ok();
    i.concurrency = 0;
    assert_eq!(invalid_path(h.app.put_llm_provider("p", i)), "concurrency");
    let mut i = ok();
    i.concurrency = 33;
    assert_eq!(invalid_path(h.app.put_llm_provider("p", i)), "concurrency");
    let mut i = ok();
    i.timeout_seconds = 9;
    assert_eq!(
        invalid_path(h.app.put_llm_provider("p", i)),
        "timeout_seconds"
    );
    let mut i = ok();
    i.protocol = LlmProtocol::Anthropic;
    i.models.push(LlmModelInput {
        json_mode: JsonMode::JsonObject,
        ..model("claude")
    });
    assert_eq!(
        invalid_path(h.app.put_llm_provider("p", i)),
        "models[1].json_mode"
    );
    let mut i = ok();
    i.models = vec![
        LlmModelInput {
            key: Some("a".into()),
            ..model("x")
        },
        LlmModelInput {
            key: Some("a".into()),
            ..model("y")
        },
    ];
    assert_eq!(
        invalid_path(h.app.put_llm_provider("p", i)),
        "models[1].key"
    );
    for (m, path) in [
        (
            LlmModelInput {
                max_output_tokens: 255,
                ..model("x")
            },
            "models[0].max_output_tokens",
        ),
        (
            LlmModelInput {
                max_image_edge: 4097,
                ..model("x")
            },
            "models[0].max_image_edge",
        ),
        (model("  "), "models[0].model"),
        (
            LlmModelInput {
                revision: Some("r".repeat(101)),
                ..model("x")
            },
            "models[0].revision",
        ),
        (
            LlmModelInput {
                key: Some("Bad".into()),
                ..model("x")
            },
            "models[0].key",
        ),
    ] {
        let mut i = ok();
        i.models = vec![m];
        assert_eq!(invalid_path(h.app.put_llm_provider("p", i)), path);
    }
    let mut i = ok();
    i.models = (0..65).map(|n| model(&format!("m{n}"))).collect();
    assert_eq!(invalid_path(h.app.put_llm_provider("p", i)), "models");
    assert!(h.app.llm_providers().unwrap().is_empty());
    assert!(h.events().is_empty());
}

#[test]
fn llm_provider_keys_replace_and_autofill_references() {
    let h = Harness::new();
    h.app.put_credential("k", SECRET).unwrap();
    h.clear_events();
    let (info, created) = h
        .app
        .put_llm_provider(
            "local",
            llm_input(
                Some("k"),
                vec![
                    model("Qwen/Qwen2.5-VL-7B-Instruct"),
                    model("gpt-4o"),
                    LlmModelInput {
                        revision: Some(" 2025-01 ".into()),
                        ..model("GPT-4o")
                    },
                    LlmModelInput {
                        key: Some("fixed".into()),
                        ..model("qwen2.5vl:7b")
                    },
                ],
            ),
        )
        .unwrap();
    assert!(created);
    let r = &info.record;
    assert_eq!(r.base_url, "http://127.0.0.1:8000/v1", "末尾的 / 去掉");
    assert_eq!(
        r.models.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(),
        ["fixed", "gpt-4o", "gpt-4o-2", "qwen-qwen2.5-vl-7b-instruct"],
        "按 key 升序"
    );
    assert_eq!(
        r.model("gpt-4o-2").unwrap().revision.as_deref(),
        Some("2025-01")
    );
    assert_eq!(
        r.model("gpt-4o-2").unwrap().provider_version(),
        "GPT-4o@2025-01"
    );
    assert_eq!(r.model("gpt-4o").unwrap().provider_version(), "gpt-4o@-");
    assert_eq!(info.problem, None);
    assert_eq!(info.used_by, vec![Vec::<ProposalKind>::new(); 4]);
    assert_eq!(
        h.events(),
        vec![Event::LlmProvidersChanged, Event::CredentialsChanged]
    );

    // 自动填充主来源
    h.clear_events();
    h.app
        .patch_settings(AutofillPatch {
            nl: Some(Some("llm:local/gpt-4o".into())),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        h.events(),
        vec![Event::SettingsChanged, Event::LlmProvidersChanged]
    );
    let listed = h.app.llm_providers().unwrap();
    assert_eq!(listed[0].used_by[1], vec![ProposalKind::Nl]);

    // 替换：移除主来源的模型 → 409，不做修改
    let created_at = listed[0].record.created_at;
    let keep = |key: &str, m: &str| LlmModelInput {
        key: Some(key.into()),
        ..model(m)
    };
    assert_eq!(
        used_by_kinds(h.app.put_llm_provider(
            "local",
            llm_input(Some("k"), vec![keep("fixed", "qwen2.5vl:7b")])
        )),
        vec![ProposalKind::Nl]
    );
    assert_eq!(h.app.llm_providers().unwrap()[0].record.models.len(), 4);

    // 替换：保留主来源，移除 gpt-4o-2，新增一个推导出 gpt-4o-2 的模型 → 不复用移除的 key
    h.clear_events();
    let (info, created) = h
        .app
        .put_llm_provider(
            "local",
            llm_input(
                None,
                vec![
                    LlmModelInput {
                        json_mode: JsonMode::None,
                        max_output_tokens: 1024,
                        ..keep("gpt-4o", "gpt-4o")
                    },
                    model("gpt-4o"),
                ],
            ),
        )
        .unwrap();
    assert!(!created);
    assert_eq!(info.record.created_at, created_at);
    assert!(info.record.updated_at > created_at);
    assert_eq!(
        info.record
            .models
            .iter()
            .map(|m| m.key.as_str())
            .collect::<Vec<_>>(),
        ["gpt-4o", "gpt-4o-3"]
    );
    assert_eq!(info.record.models[0].json_mode, JsonMode::None);
    assert_eq!(info.used_by, vec![vec![ProposalKind::Nl], vec![]]);
    assert_eq!(
        h.events(),
        vec![Event::LlmProvidersChanged, Event::CredentialsChanged],
        "凭据的引用变化（k → 无）"
    );
    assert!(h.app.credentials().unwrap()[0].used_by.is_empty());

    // 删除：某个模型是主来源 → 409；清除后可以删除
    assert_eq!(
        used_by_kinds(h.app.delete_llm_provider("local")),
        vec![ProposalKind::Nl]
    );
    h.app
        .patch_settings(AutofillPatch {
            nl: Some(None),
            ..Default::default()
        })
        .unwrap();
    h.clear_events();
    h.app.delete_llm_provider("local").unwrap();
    assert_eq!(h.events(), vec![Event::LlmProvidersChanged]);
    assert!(matches!(
        h.app.delete_llm_provider("local"),
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        h.app.delete_llm_provider("Bad Name"),
        Err(AppError::NotFound(_))
    ));
}

#[test]
fn region_provider_crud_and_autofill() {
    let h = Harness::new();
    assert_eq!(
        invalid_path(h.app.put_region_provider("p", region_input(Some("k")))),
        "credential"
    );
    type Edit = fn(&mut RegionProviderInput);
    let cases: [(&str, Edit); 4] = [
        ("concurrency", |i| i.concurrency = 17),
        ("timeout_seconds", |i| i.timeout_seconds = 4),
        ("max_image_edge", |i| i.max_image_edge = 255),
        ("base_url", |i| {
            i.base_url = "http://example.com/?q=1".into()
        }),
    ];
    for (path, f) in cases {
        let mut i = region_input(None);
        f(&mut i);
        assert_eq!(invalid_path(h.app.put_region_provider("p", i)), path);
    }
    let (info, created) = h.app.put_region_provider("la", region_input(None)).unwrap();
    assert!(created);
    assert_eq!(info.used_by, Vec::<ProposalKind>::new());
    assert_eq!(h.events(), vec![Event::RegionProvidersChanged]);
    h.clear_events();
    h.app
        .update_settings(SettingsPatch {
            autofill: Some(AutofillPatch {
                items: Some(Some("region:la".into())),
                ..Default::default()
            }),
            nl_gate: None,
        })
        .unwrap();
    assert_eq!(
        h.events(),
        vec![Event::SettingsChanged, Event::RegionProvidersChanged]
    );
    assert_eq!(
        h.app.region_providers().unwrap()[0].used_by,
        vec![ProposalKind::Items]
    );
    assert_eq!(
        used_by_kinds(h.app.delete_region_provider("la")),
        vec![ProposalKind::Items]
    );
    let (_, created) = h.app.put_region_provider("la", region_input(None)).unwrap();
    assert!(!created);
}

#[test]
fn annotators_include_remote_providers_and_their_problems() {
    let h = Harness::new();
    h.app.put_credential("k", SECRET).unwrap();
    h.app
        .put_llm_provider("zeta", llm_input(None, vec![model("b-model")]))
        .unwrap();
    h.app
        .put_llm_provider(
            "alpha",
            llm_input(Some("k"), vec![model("Z/upper"), model("a")]),
        )
        .unwrap();
    h.app
        .put_region_provider("rb", region_input(Some("k")))
        .unwrap();
    h.app.put_region_provider("ra", region_input(None)).unwrap();
    // 凭据文件与数据库不一致（例如换了一份凭据文件）
    h.remote.secrets.delete_raw("k");
    let a = h.app.annotators().unwrap();
    let ids: Vec<&str> = a.iter().map(|a| a.provider.as_str()).collect();
    assert_eq!(
        ids,
        [
            "builtin:wd14",
            "llm:alpha/a",
            "llm:alpha/z-upper",
            "llm:zeta/b-model",
            "region:ra",
            "region:rb"
        ]
    );
    assert_eq!(a[1].kinds, vec![ProposalKind::Nl]);
    assert_eq!(a[2].model.as_deref(), Some("Z/upper"));
    assert_eq!(
        (a[1].available, a[1].problem),
        (false, Some(RemoteProviderProblem::CredentialMissing))
    );
    assert_eq!((a[3].available, a[3].problem), (true, None));
    assert_eq!(a[4].kinds, vec![ProposalKind::Items]);
    assert_eq!((a[4].available, a[4].model.as_deref()), (true, None));
    assert_eq!(
        (a[5].available, a[5].problem),
        (false, Some(RemoteProviderProblem::CredentialMissing))
    );
    assert_eq!(
        h.app.llm_providers().unwrap()[0].problem,
        Some(RemoteProviderProblem::CredentialMissing)
    );

    // 重新创建同名凭据即恢复，并推送提供方的变化
    h.clear_events();
    let (info, created) = h.app.put_credential("k", "sk-new").unwrap();
    assert!(created);
    assert_eq!(info.used_by.len(), 2);
    assert_eq!(
        h.events(),
        vec![
            Event::CredentialsChanged,
            Event::LlmProvidersChanged,
            Event::RegionProvidersChanged
        ]
    );
    assert!(h.app.annotators().unwrap()[1..].iter().all(|a| a.available));
}

#[test]
fn settings_validate_autofill_sources_and_merge_the_nl_gate() {
    let h = Harness::new();
    h.app
        .put_llm_provider("p", llm_input(None, vec![model("m")]))
        .unwrap();
    h.app.put_region_provider("r", region_input(None)).unwrap();
    let autofill = |a: AutofillPatch| SettingsPatch {
        autofill: Some(a),
        nl_gate: None,
    };
    for (patch, path) in [
        (
            AutofillPatch {
                nl: Some(Some("llm:p/missing".into())),
                ..Default::default()
            },
            "autofill.nl",
        ),
        (
            AutofillPatch {
                nl: Some(Some("region:r".into())),
                ..Default::default()
            },
            "autofill.nl",
        ),
        (
            AutofillPatch {
                items: Some(Some("llm:p/m".into())),
                ..Default::default()
            },
            "autofill.items",
        ),
        (
            AutofillPatch {
                tags: Some(Some("llm:p/m".into())),
                ..Default::default()
            },
            "autofill.tags",
        ),
        (AutofillPatch::default(), "autofill"),
    ] {
        assert_eq!(invalid_path(h.app.update_settings(autofill(patch))), path);
    }
    h.clear_events();
    let s = h
        .app
        .update_settings(SettingsPatch {
            autofill: None,
            nl_gate: Some(NlGatePatch {
                min_chars: Some(10),
                max_unaligned_ratio: Some(0.5),
                ..Default::default()
            }),
        })
        .unwrap();
    assert_eq!(
        (s.nl_gate.min_chars, s.nl_gate.max_chars),
        (10, 4000),
        "只修改提供的字段"
    );
    assert_eq!(s.nl_gate.max_unaligned_ratio, 0.5);
    assert_eq!(h.events(), vec![Event::SettingsChanged]);
    let gate = |p: NlGatePatch| SettingsPatch {
        autofill: None,
        nl_gate: Some(p),
    };
    for (p, path) in [
        (
            NlGatePatch {
                max_chars: Some(5),
                ..Default::default()
            },
            "nl_gate.max_chars",
        ),
        (
            NlGatePatch {
                min_chars: Some(10_001),
                ..Default::default()
            },
            "nl_gate.min_chars",
        ),
        (
            NlGatePatch {
                min_reference_coverage: Some(1.5),
                ..Default::default()
            },
            "nl_gate.min_reference_coverage",
        ),
    ] {
        assert_eq!(invalid_path(h.app.update_settings(gate(p))), path);
    }
    let mut tx = h.app.ports.store.begin().unwrap();
    let stored = crate::read_nl_gate(tx.as_mut()).unwrap();
    assert_eq!((stored.min_chars, stored.max_chars), (10, 4000));
}

#[test]
fn endpoints_carry_secret_limiter_and_retry() {
    let h = Harness::new();
    h.app.put_credential("k", SECRET).unwrap();
    let (llm, _) = h
        .app
        .put_llm_provider("p", llm_input(Some("k"), vec![model("m")]))
        .unwrap();
    let (region, _) = h
        .app
        .put_region_provider("r", region_input(Some("k")))
        .unwrap();
    let ep = h.app.llm_endpoint(&llm.record, true).unwrap();
    assert_eq!(ep.secret.as_ref().unwrap().expose(), SECRET);
    assert_eq!(ep.limiter.as_ref().unwrap().key, "llm:p");
    assert_eq!(ep.limiter.as_ref().unwrap().permits, 3);
    assert_eq!(ep.timeout, Duration::from_secs(120));
    assert!(ep.retry);
    assert!(!format!("{ep:?}").contains(SECRET));
    let ep = h.app.region_endpoint(&region.record, false).unwrap();
    assert_eq!(ep.limiter.as_ref().unwrap().key, "region:r");
    assert!(!ep.retry);

    h.remote.secrets.delete_raw("k");
    assert_eq!(
        h.app.llm_endpoint(&llm.record, true).unwrap_err(),
        EndpointError::CredentialMissing("k".into())
    );
    assert_eq!(
        h.app.region_endpoint(&region.record, true).unwrap_err(),
        EndpointError::CredentialMissing("k".into())
    );
}

#[test]
fn listing_models_maps_endpoint_failures() {
    let h = Harness::new();
    h.app.put_credential("k", SECRET).unwrap();
    type Listing = Result<Vec<ModelListing>, RemoteError>;
    let results: Arc<Mutex<Vec<Listing>>> = Arc::new(Mutex::new(vec![
        Ok(vec![ModelListing {
            id: "gpt-4o".into(),
            owned_by: Some("system".into()),
        }]),
        Err(RemoteError::NotFound {
            status: 405,
            message: "method not allowed".into(),
        }),
        Err(RemoteError::Rejected {
            status: 400,
            message: "bad".into(),
        }),
        Err(RemoteError::Auth {
            status: 401,
            message: "denied".into(),
        }),
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::RateLimited,
            status: Some(429),
            message: "slow down".into(),
        }),
    ]));
    let queue = results.clone();
    h.remote
        .llm
        .on_list(move |_| queue.lock().unwrap().remove(0));
    let got = h.app.list_llm_models(&endpoint(Some("k"))).unwrap();
    assert_eq!(got.unwrap()[0].id, "gpt-4o");
    let ep = &h.remote.llm.listings()[0];
    assert_eq!(ep.secret.as_ref().unwrap().expose(), SECRET);
    assert!(!ep.retry);
    assert!(ep.limiter.is_none());
    assert_eq!(ep.timeout, Duration::from_secs(30));
    for (kind, status) in [
        (RemoteFailureKind::NotSupported, Some(405)),
        (RemoteFailureKind::BadResponse, Some(400)),
        (RemoteFailureKind::Auth, Some(401)),
        (RemoteFailureKind::RateLimited, Some(429)),
    ] {
        let e = h
            .app
            .list_llm_models(&endpoint(Some("k")))
            .unwrap()
            .unwrap_err();
        assert_eq!((e.kind, e.status), (kind, status));
    }
    let e = h
        .app
        .list_llm_models(&endpoint(Some("missing")))
        .unwrap()
        .unwrap_err();
    assert_eq!(
        (e.kind, e.status),
        (RemoteFailureKind::CredentialMissing, None)
    );
    assert_eq!(h.remote.llm.listings().len(), 5, "凭据不存在时不发请求");
    let mut bad = endpoint(None);
    bad.timeout_seconds = 601;
    assert_eq!(invalid_path(h.app.list_llm_models(&bad)), "timeout_seconds");
}

fn rejected() -> RemoteError {
    RemoteError::Rejected {
        status: 400,
        message: "response_format is not supported".into(),
    }
}

#[test]
fn testing_a_model_follows_the_contract_steps() {
    let h = Harness::new();
    let ep = endpoint(None);
    let m = model("vlm");
    let run = |replies: Vec<Result<crate::ChatReply, RemoteError>>, m: &LlmModelInput| {
        let before = h.remote.llm.calls().len();
        for r in replies {
            h.remote.llm.push_chat(r);
        }
        let r = h.app.test_llm_model(&ep, m).unwrap();
        (r, h.remote.llm.calls()[before..].to_vec())
    };

    // 1. 成功，回复包在代码围栏中也能解析
    let (r, calls) = run(
        vec![Ok(chat_reply(
            "```json\n{\"ok\": true, \"subject\": \"red circle\"}\n```",
        ))],
        &m,
    );
    assert_eq!((r.vision, r.json, r.error), (Some(true), Some(true), None));
    assert!(r.latency_ms >= 0.0);
    assert_eq!(calls.len(), 1);
    let req = &calls[0].request;
    assert_eq!(
        (req.model.as_str(), req.json_mode, req.max_output_tokens),
        ("vlm", JsonMode::JsonSchema, 4096)
    );
    assert!(req.schema.is_some());
    assert!(matches!(
        req.messages[0].parts[0],
        Part::Image { max_edge: 1568, .. }
    ));
    assert!(!calls[0].endpoint.retry);
    assert!(calls[0].endpoint.limiter.is_none());

    // 回复里没有要求的对象
    let (r, _) = run(vec![Ok(chat_reply("A red circle."))], &m);
    assert_eq!((r.vision, r.json), (Some(true), Some(false)));
    assert_eq!(r.error.unwrap().kind, RemoteFailureKind::JsonUnsupported);
    // 截断
    let mut cut = chat_reply("{\"ok\": tr");
    cut.finish = Finish::Truncated;
    let (r, _) = run(vec![Ok(cut)], &m);
    assert_eq!(r.error.unwrap().kind, RemoteFailureKind::JsonUnsupported);
    // 拒绝回答
    let mut refused = chat_reply("");
    refused.finish = Finish::Refused;
    let (r, _) = run(vec![Ok(refused)], &m);
    assert_eq!(r.error.unwrap().kind, RemoteFailureKind::Refused);

    // 2. 4xx：不带 JSON 模式重发一次
    let (r, calls) = run(vec![Err(rejected()), Ok(chat_reply("a red circle"))], &m);
    assert_eq!((r.vision, r.json), (Some(true), Some(false)));
    let e = r.error.unwrap();
    assert_eq!(
        (e.kind, e.status),
        (RemoteFailureKind::JsonUnsupported, Some(400))
    );
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].request.json_mode, JsonMode::None);
    assert!(calls[1].request.schema.is_none());
    let (r, calls) = run(vec![Err(rejected()), Err(rejected())], &m);
    assert_eq!((r.vision, r.json), (Some(false), None));
    assert_eq!(r.error.unwrap().kind, RemoteFailureKind::VisionUnsupported);
    assert_eq!(calls.len(), 2);
    // json_mode 为 none：直接判为不支持图像
    let none = LlmModelInput {
        json_mode: JsonMode::None,
        ..model("vlm")
    };
    let (r, calls) = run(vec![Err(rejected())], &none);
    assert_eq!(r.error.unwrap().kind, RemoteFailureKind::VisionUnsupported);
    assert_eq!(calls.len(), 1);

    // 其它失败原样分类，不重发
    for (err, kind, status) in [
        (
            RemoteError::NotFound {
                status: 404,
                message: "model not found".into(),
            },
            RemoteFailureKind::NotFound,
            Some(404),
        ),
        (
            RemoteError::Auth {
                status: 403,
                message: "forbidden".into(),
            },
            RemoteFailureKind::Auth,
            Some(403),
        ),
        (
            RemoteError::Unavailable {
                kind: UnavailableKind::Server,
                status: Some(503),
                message: "busy".into(),
            },
            RemoteFailureKind::ServerError,
            Some(503),
        ),
        (
            RemoteError::Unavailable {
                kind: UnavailableKind::Tls,
                status: None,
                message: "certificate".into(),
            },
            RemoteFailureKind::Tls,
            None,
        ),
        (
            RemoteError::BadResponse("not json".into()),
            RemoteFailureKind::BadResponse,
            None,
        ),
    ] {
        let (r, calls) = run(vec![Err(err)], &m);
        let e = r.error.unwrap();
        assert_eq!((e.kind, e.status, r.vision), (kind, status, None));
        assert_eq!(calls.len(), 1);
    }

    // 请求本身不合法：400，路径相对于请求体
    let mut anthropic = endpoint(None);
    anthropic.protocol = LlmProtocol::Anthropic;
    let object = LlmModelInput {
        json_mode: JsonMode::JsonObject,
        ..model("claude")
    };
    assert_eq!(
        invalid_path(h.app.test_llm_model(&anthropic, &object)),
        "model.json_mode"
    );
    let mut slow = endpoint(None);
    slow.timeout_seconds = 5;
    assert_eq!(
        invalid_path(h.app.test_llm_model(&slow, &m)),
        "endpoint.timeout_seconds"
    );
    // 凭据不存在：结果中的 credential_missing，不发请求
    let before = h.remote.llm.calls().len();
    let r = h.app.test_llm_model(&endpoint(Some("nope")), &m).unwrap();
    assert_eq!(r.error.unwrap().kind, RemoteFailureKind::CredentialMissing);
    assert_eq!(h.remote.llm.calls().len(), before);
}

fn reply(status: RegionStatus) -> RegionReply {
    RegionReply {
        model: "m".into(),
        revision: None,
        results: vec![RegionResult {
            id: "q1".into(),
            status,
            boxes: Vec::new(),
            points: Vec::new(),
            message: (status == RegionStatus::Error).then(|| "model crashed".into()),
        }],
        dropped_results: 0,
        invalid_boxes: 0,
    }
}

#[test]
fn testing_a_region_provider() {
    let h = Harness::new();
    let mut info = region_info("LocateAnything-3B");
    info.max_image_edge = Some(512);
    let reported = info.clone();
    h.remote.region.on_info(move |_| Ok(reported.clone()));
    let statuses = Arc::new(Mutex::new(vec![
        RegionStatus::Empty,
        RegionStatus::Ok,
        RegionStatus::Error,
    ]));
    let next = statuses.clone();
    h.remote
        .region
        .on_locate(move |_, _, _| Ok(reply(next.lock().unwrap().remove(0))));
    let input = region_input(None);
    let r = h.app.test_region_provider(&input).unwrap();
    assert_eq!((r.info.as_ref(), r.error), (Some(&info), None));
    let call = &h.remote.region.calls()[0];
    assert_eq!(call.image, (64, 64));
    assert_eq!(call.max_edge, 512, "/info 报告的更小的长边上限");
    assert_eq!(call.queries.len(), 1);
    assert_eq!(call.queries[0].text, "object");
    assert!(!call.endpoint.retry && call.endpoint.limiter.is_none());
    assert!(h.app.test_region_provider(&input).unwrap().error.is_none());
    let r = h.app.test_region_provider(&input).unwrap();
    assert!(r.info.is_some());
    assert_eq!(r.error.unwrap().kind, RemoteFailureKind::BadResponse);

    h.remote.region.on_locate(|_, _, _| {
        Err(RemoteError::Rejected {
            status: 413,
            message: "too large".into(),
        })
    });
    let e = h.app.test_region_provider(&input).unwrap().error.unwrap();
    assert_eq!((e.kind, e.status), (RemoteFailureKind::Rejected, Some(413)));
    h.remote
        .region
        .on_info(|_| Err(RemoteError::ProtocolUnsupported("other.v2".into())));
    let r = h.app.test_region_provider(&input).unwrap();
    assert_eq!(r.info, None);
    assert_eq!(
        r.error.unwrap().kind,
        RemoteFailureKind::ProtocolUnsupported
    );
    let mut bad = region_input(None);
    bad.max_image_edge = 100;
    assert_eq!(
        invalid_path(h.app.test_region_provider(&bad)),
        "max_image_edge"
    );
}

#[test]
fn localizable_follows_the_default_rule_until_set_by_hand() {
    let h = Harness::new();
    let id = h
        .app
        .create_term(TermCreate {
            name: "saber".into(),
            category: TermCategory::Character,
            traits: vec![],
            aliases: vec![],
            allow_near_duplicate: false,
        })
        .unwrap();
    let term = |h: &Harness| h.state().terms[&id].clone();
    assert!(term(&h).localizable && !term(&h).localizable_manual);
    // 分类变化：按默认规则重算
    h.app
        .patch_term(
            id,
            TermPatch {
                category: Some(TermCategory::Copyright),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!term(&h).localizable);
    // 人工设置：之后不随分类变化
    h.app
        .patch_term(
            id,
            TermPatch {
                localizable: Some(Some(true)),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(term(&h).localizable && term(&h).localizable_manual);
    h.app
        .patch_term(
            id,
            TermPatch {
                category: Some(TermCategory::Meta),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(term(&h).localizable && term(&h).localizable_manual);
    // null：回到默认规则
    h.app
        .patch_term(
            id,
            TermPatch {
                localizable: Some(None),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!term(&h).localizable && !term(&h).localizable_manual);
}

/// 日志的缓冲区。
#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

thread_local! {
    /// 正在捕获日志的线程的缓冲区（只在 `capture_logs` 期间设置）
    static CAPTURE: std::cell::RefCell<Option<LogBuf>> = const { std::cell::RefCell::new(None) };
}

fn capture_buffer() -> Option<LogBuf> {
    CAPTURE.with(|c| c.borrow().clone())
}

/// 日志写到当前线程的捕获缓冲区，没有时丢弃。
struct ThreadWriter;

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for ThreadWriter {
    type Writer = Box<dyn std::io::Write + 'a>;

    fn make_writer(&'a self) -> Self::Writer {
        match capture_buffer() {
            Some(buf) => Box::new(buf),
            None => Box::new(std::io::sink()),
        }
    }
}

/// 捕获这个线程上的全部日志（含 trace 级别）。
///
/// 用进程级的全局订阅者（这个测试二进制中只装一次）记录全部事件，由写入端按线程分流：正在捕获的线程写到
/// 它的缓冲区，其它线程的丢弃。订阅者上不加任何过滤：调用点的 interest 是全局缓存的，按线程判断的过滤
/// （包括 `filter_fn`，它的判断结果会被缓存为 always / never）或线程内的 `with_default`，都会在调用点先由
/// 其它线程触发时被缓存成「不记录」，日志就漏掉了。
fn capture_logs(f: impl FnOnce()) -> String {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        use tracing_subscriber::layer::SubscriberExt;
        let layer = tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(ThreadWriter);
        tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer))
            .expect("no other global subscriber in this test binary");
    });
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            CAPTURE.with(|c| *c.borrow_mut() = None);
        }
    }
    let buf = LogBuf::default();
    CAPTURE.with(|c| *c.borrow_mut() = Some(buf.clone()));
    let reset = Reset;
    f();
    drop(reset);
    let out = buf.0.lock().unwrap().clone();
    String::from_utf8(out).unwrap()
}

/// 凭据的明文不出现在日志、错误信息、Debug 输出与事件中（只在端点的 secret 中传给适配器）。
#[test]
fn credential_plaintext_is_never_logged_or_shown() {
    let h = Harness::new();
    let mut shown = Vec::new();
    let logs = capture_logs(|| {
        let (info, _) = h.app.put_credential("k", SECRET).unwrap();
        shown.push(format!("{info:?}"));
        shown.push(format!("{:?}", h.app.credentials().unwrap()));
        // 不合法的明文：错误信息不回显
        let bad = format!("{SECRET}\u{7}");
        let e = h.app.put_credential("k", &bad).unwrap_err();
        shown.push(format!("{e} {e:?}"));
        let (p, _) = h
            .app
            .put_llm_provider("p", llm_input(Some("k"), vec![model("m")]))
            .unwrap();
        shown.push(format!("{p:?}"));
        let (r, _) = h
            .app
            .put_region_provider("r", region_input(Some("k")))
            .unwrap();
        shown.push(format!("{r:?}"));
        let ep = h.app.llm_endpoint(&p.record, true).unwrap();
        assert_eq!(ep.secret.as_ref().unwrap().expose(), SECRET);
        shown.push(format!("{ep:?}"));
        shown.push(format!("{:?}", h.app.region_endpoint(&r.record, true)));
        // 上游的错误摘录由适配器脱敏；这里确认用例不把端点或明文写进结果
        h.remote.llm.on_list(|_| {
            Err(RemoteError::Auth {
                status: 401,
                message: "invalid api key".into(),
            })
        });
        shown.push(format!(
            "{:?}",
            h.app.list_llm_models(&endpoint(Some("k"))).unwrap()
        ));
        h.remote.llm.push_chat(Err(rejected()));
        h.remote.llm.push_chat(Err(rejected()));
        shown.push(format!(
            "{:?}",
            h.app
                .test_llm_model(&endpoint(Some("k")), &model("m"))
                .unwrap()
        ));
        shown.push(format!("{:?}", h.remote.llm.calls()));
        shown.push(format!(
            "{:?}",
            h.app.test_region_provider(&region_input(Some("k")))
        ));
        shown.push(format!("{:?}", h.app.annotators().unwrap()));
        let e = h.app.delete_credential("k").unwrap_err();
        shown.push(format!("{e} {e:?}"));
        h.app.delete_llm_provider("p").unwrap();
        h.app.delete_region_provider("r").unwrap();
        h.app.delete_credential("k").unwrap();
        shown.push(format!("{:?}", h.events()));
    });
    assert!(logs.contains("credential saved"), "日志确实被捕获：{logs}");
    assert!(!logs.contains(SECRET), "{logs}");
    for s in shown {
        assert!(!s.contains(SECRET), "{s}");
    }
}
