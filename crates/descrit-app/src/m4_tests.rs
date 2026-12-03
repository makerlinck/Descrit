//! M4 用例测试（端口的内存实现）：提交时显式接受 nl 提议的条目。

use descrit_domain::{
    AssetId, BaselineContent, EntryResolution, Proposal, ProposalEntry, ProposalId, ProposalKind,
    ProposalStatus, Timestamp,
};

use crate::testing::Harness;
use crate::{AppError, BaselineCommitRequest, ProposalAcceptance, ProposalRejection};

const NL: &str = "A girl with long hair holds a red umbrella in the rain.";

fn insert_proposal(h: &Harness, a: &AssetId, n: u128, kind: ProposalKind) -> Proposal {
    let entries = match kind {
        ProposalKind::Nl => vec![ProposalEntry::nl(NL, vec![])],
        _ => vec![ProposalEntry::add("hat", 0.5)],
    };
    let p = Proposal {
        id: ProposalId(ulid::Ulid(n)),
        asset_id: a.clone(),
        provider: "llm:local/qwen".into(),
        provider_version: "qwen@-".into(),
        params_hash: "h".into(),
        kind,
        payload_json: "{}".into(),
        entries,
        base_revision: 0,
        status: ProposalStatus::Pending,
        created_at: Timestamp::from_unix_millis(0),
        closed_at: None,
    };
    h.edit(|s| {
        s.proposals.insert(p.id, p.clone());
    });
    p
}

fn content(nl: Option<&str>) -> BaselineContent {
    BaselineContent {
        nl: nl.map(str::to_string),
        ..Default::default()
    }
}

fn verify(
    nl: Option<&str>,
    accept: Vec<(ProposalId, &str)>,
    reject: Vec<(ProposalId, &str)>,
) -> BaselineCommitRequest {
    BaselineCommitRequest::Verify {
        expected_revision: 0,
        content: content(nl),
        reject: reject
            .into_iter()
            .map(|(proposal_id, k)| ProposalRejection {
                proposal_id,
                keys: vec![k.into()],
            })
            .collect(),
        accept: accept
            .into_iter()
            .map(|(proposal_id, k)| ProposalAcceptance {
                proposal_id,
                keys: vec![k.into()],
            })
            .collect(),
    }
}

fn invalid_path(r: Result<crate::CommitResult, AppError>) -> String {
    match r {
        Err(AppError::InvalidAt { path, .. }) => path,
        other => panic!("{other:?}"),
    }
}

#[test]
fn edited_nl_is_accepted_explicitly() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    let p = insert_proposal(&h, &a, 1, ProposalKind::Nl);
    let key = p.entries[0].key.clone();
    let edited = "A girl with long hair holds a red umbrella in the light rain.";

    // 不显式接受：编辑过的 NL 不满足条目，保持 open
    let r = h
        .app
        .commit_baseline(
            &a,
            BaselineCommitRequest::SaveDraft {
                expected_revision: 0,
                content: content(Some(edited)),
                reject: vec![],
                accept: vec![],
            },
        )
        .unwrap();
    assert!(r.changed);
    assert_eq!(h.state().proposals[&p.id].status, ProposalStatus::Pending);

    let r = h
        .app
        .commit_baseline(
            &a,
            BaselineCommitRequest::Verify {
                expected_revision: 1,
                content: content(Some(edited)),
                reject: vec![],
                accept: vec![ProposalAcceptance {
                    proposal_id: p.id,
                    keys: vec![key.clone()],
                }],
            },
        )
        .unwrap();
    assert_eq!(r.revision, 2);
    let stored = &h.state().proposals[&p.id];
    assert_eq!(stored.entries[0].resolution, EntryResolution::Accepted);
    assert_eq!(stored.status, ProposalStatus::Accepted);
    let revs = h.state().revisions;
    assert_eq!(
        revs[&(a.clone(), 2)].proposal_ids,
        vec![p.id],
        "修订记录接受的提议"
    );
}

#[test]
fn acceptance_rules() {
    let h = Harness::new();
    let a = h.seed_asset(1);
    let b = h.seed_asset(2);
    let p = insert_proposal(&h, &a, 1, ProposalKind::Nl);
    let tags = insert_proposal(&h, &a, 2, ProposalKind::Tags);
    let other = insert_proposal(&h, &b, 3, ProposalKind::Nl);
    let key = p.entries[0].key.as_str();

    // content.nl 为 null
    assert_eq!(
        invalid_path(
            h.app
                .commit_baseline(&a, verify(None, vec![(p.id, key)], vec![]))
        ),
        "accept[0]"
    );
    // 不是 set:* 条目
    assert_eq!(
        invalid_path(
            h.app
                .commit_baseline(&a, verify(Some(NL), vec![(tags.id, "add:hat")], vec![]))
        ),
        "accept[0].keys[0]"
    );
    // 不是 nl 提议、或不属于该资源
    let mut fake = p.entries[0].key.clone();
    fake.push('0');
    assert_eq!(
        invalid_path(
            h.app
                .commit_baseline(&a, verify(Some(NL), vec![(tags.id, &fake)], vec![]))
        ),
        "accept[0].proposal_id"
    );
    assert_eq!(
        invalid_path(
            h.app
                .commit_baseline(&a, verify(Some(NL), vec![(other.id, key)], vec![]))
        ),
        "accept[0].proposal_id"
    );
    // 提议中没有这个条目
    assert_eq!(
        invalid_path(
            h.app
                .commit_baseline(&a, verify(Some(NL), vec![(p.id, &fake)], vec![]))
        ),
        "accept[0].keys[0]"
    );
    // 同时在 reject 中
    assert_eq!(
        invalid_path(h.app.commit_baseline(
            &a,
            verify(Some("Another text."), vec![(p.id, key)], vec![(p.id, key)])
        )),
        "accept[0].keys[0]"
    );
    // 以上都没有修改任何东西
    assert_eq!(h.state().baselines[&a].revision, 0);
    assert_eq!(h.state().proposals[&p.id].status, ProposalStatus::Pending);
}

// ---------- 标注任务：区域定位与画面描述 ----------

mod acquire {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use descrit_domain::{
        AssetId, BaselineContent, BaselineDocument, EntryOp, EntryValue, ErrorCode, ItemLabel,
        ItemStatus, ItemsSignals, JobId, JobParams, JobStatus, JsonMode, LlmProtocol, NlSignals,
        PROVIDER_WD14, Proposal, ProposalKind, ProposalStatus, RegionBox, RegionQuery,
        RegionQueryKind, RegionReply, RegionResult, RegionStatus, ResourceClass,
    };

    use crate::testing::{Harness, TEST_MODEL};
    use crate::testing_remote::{chat_reply, region_info};
    use crate::{
        AnnotateRequest, AnnotatorRun, AppError, AutofillPatch, ChatRequest, DescriptionRunRequest,
        Finish, LlmModelInput, LlmProviderInput, Part, RegionProviderInput, RegionRunRequest,
        RemoteError, RemoteRunProblem, RunRequest, SettingsPatch, Step, UnavailableKind,
    };

    const LLM: &str = "llm:local/qwen";
    const REGION: &str = "region:la";

    const GOOD: &str = r#"{"nl": "Alice with long hair holds a red umbrella in the rain on a quiet street.",
        "links": [{"text": "Alice", "terms": ["alice"], "region": "R2"},
                  {"text": "long hair", "terms": ["long_hair"], "region": null}],
        "disagreements": [{"term": "solo", "reason": "there are two people in the picture"}]}"#;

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

    /// 每个查询一个框（位置随查询的序号变化）；watermark 带原文。
    fn boxes(queries: &[RegionQuery]) -> RegionReply {
        RegionReply {
            model: "la-model".into(),
            revision: None,
            results: queries
                .iter()
                .enumerate()
                .map(|(i, q)| {
                    let x = 0.1 + 0.1 * i as f64;
                    RegionResult {
                        id: q.id.clone(),
                        status: RegionStatus::Ok,
                        boxes: vec![RegionBox {
                            bbox: [x, 0.1, x + 0.3, 0.6],
                            score: Some(0.8),
                            text: (q.kind == RegionQueryKind::Watermark)
                                .then(|| "© someone".to_string()),
                        }],
                        points: vec![],
                        message: None,
                    }
                })
                .collect(),
            dropped_results: 0,
            invalid_boxes: 0,
        }
    }

    fn tagger() -> AnnotatorRun {
        RunRequest {
            provider: PROVIDER_WD14.into(),
            model_id: TEST_MODEL.into(),
            kinds: None,
            general_threshold: None,
            character_threshold: None,
        }
        .into()
    }

    fn region(fixed: Vec<RegionQueryKind>) -> AnnotatorRun {
        AnnotatorRun::Region(RegionRunRequest {
            provider: REGION.into(),
            fixed: Some(fixed),
            ..Default::default()
        })
    }

    fn description() -> AnnotatorRun {
        AnnotatorRun::Description(DescriptionRunRequest {
            provider: LLM.into(),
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

    fn autofill(h: &Harness, patch: AutofillPatch) {
        h.app
            .update_settings(SettingsPatch {
                autofill: Some(patch),
                nl_gate: None,
            })
            .unwrap();
    }

    fn content(h: &Harness, a: &AssetId) -> BaselineContent {
        let s = h.state();
        let doc: BaselineDocument =
            serde_json::from_str(&s.blobs[&s.baselines[a].content_hash]).unwrap();
        doc.content()
    }

    fn proposals(h: &Harness, a: &AssetId) -> Vec<Proposal> {
        let mut v: Vec<_> = h
            .state()
            .proposals
            .values()
            .filter(|p| &p.asset_id == a)
            .cloned()
            .collect();
        v.sort_by_key(|p| (p.created_at, p.id));
        v
    }

    fn find(ps: &[Proposal], provider: &str, kind: ProposalKind) -> Proposal {
        ps.iter()
            .rev()
            .find(|p| p.provider == provider && p.kind == kind)
            .unwrap_or_else(|| panic!("no {provider} {kind:?} proposal in {ps:#?}"))
            .clone()
    }

    fn items(h: &Harness, job: JobId) -> Vec<crate::testing::MemItem> {
        h.state().items[&job].clone()
    }

    /// 资源的内容长度即内存解码器给出的宽度：用它区分批中的项。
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

    #[test]
    fn submit_checks_runs_and_remote_providers() {
        let h = Harness::new();
        let a = h.seed_asset(1);
        let invalid = |runs: Vec<AnnotatorRun>| match h.app.annotate(AnnotateRequest {
            assets: vec![a.clone()],
            runs,
        }) {
            Err(AppError::InvalidAt { path, .. }) => path,
            other => panic!("{other:?}"),
        };
        let other_region = AnnotatorRun::Region(RegionRunRequest {
            provider: "region:other".into(),
            ..Default::default()
        });
        assert_eq!(invalid(vec![region(vec![]), other_region]), "runs[1]");
        assert_eq!(invalid(vec![tagger(), tagger()]), "runs[1].provider");
        assert_eq!(
            invalid(vec![description(), description()]),
            "runs[1].provider"
        );
        for (run, path) in [
            (
                RegionRunRequest {
                    provider: "region:Bad".into(),
                    ..Default::default()
                },
                "runs[0].provider",
            ),
            (
                RegionRunRequest {
                    provider: REGION.into(),
                    fixed: Some(vec![RegionQueryKind::Term]),
                    ..Default::default()
                },
                "runs[0].queries.fixed[0]",
            ),
            (
                RegionRunRequest {
                    provider: REGION.into(),
                    fixed: Some(vec![RegionQueryKind::Text, RegionQueryKind::Text]),
                    ..Default::default()
                },
                "runs[0].queries.fixed[1]",
            ),
            (
                RegionRunRequest {
                    provider: REGION.into(),
                    custom: Some(vec!["cat".into(), "cat".into()]),
                    ..Default::default()
                },
                "runs[0].queries.custom[1]",
            ),
            (
                RegionRunRequest {
                    provider: REGION.into(),
                    custom: Some(vec!["a\nb".into()]),
                    ..Default::default()
                },
                "runs[0].queries.custom[0]",
            ),
            (
                RegionRunRequest {
                    provider: REGION.into(),
                    localizable_terms: Some(false),
                    ..Default::default()
                },
                "runs[0].queries",
            ),
            (
                RegionRunRequest {
                    provider: REGION.into(),
                    max_boxes_per_query: Some(17),
                    ..Default::default()
                },
                "runs[0].max_boxes_per_query",
            ),
        ] {
            assert_eq!(invalid(vec![AnnotatorRun::Region(run)]), path);
        }
        for (run, path) in [
            (
                DescriptionRunRequest {
                    provider: "llm:local".into(),
                    ..Default::default()
                },
                "runs[0].provider",
            ),
            (
                DescriptionRunRequest {
                    provider: LLM.into(),
                    max_reference_terms: Some(129),
                    ..Default::default()
                },
                "runs[0].max_reference_terms",
            ),
        ] {
            assert_eq!(invalid(vec![AnnotatorRun::Description(run)]), path);
        }

        // 提供方不存在、模型不存在、凭据不存在：409
        let unavailable = |runs: Vec<AnnotatorRun>| match h.app.annotate(AnnotateRequest {
            assets: vec![a.clone()],
            runs,
        }) {
            Err(AppError::RemoteUnavailable {
                code,
                provider,
                problem,
                ..
            }) => (code, provider, problem),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            unavailable(vec![tagger(), region(vec![])]),
            (
                ErrorCode::RegionUnavailable,
                REGION.to_string(),
                RemoteRunProblem::NotFound
            )
        );
        setup(&h, 2);
        let missing_model = AnnotatorRun::Description(DescriptionRunRequest {
            provider: "llm:local/other".into(),
            ..Default::default()
        });
        assert_eq!(
            unavailable(vec![missing_model]),
            (
                ErrorCode::LlmUnavailable,
                "llm:local/other".to_string(),
                RemoteRunProblem::NotFound
            )
        );
        h.app.put_credential("key", "sk-1").unwrap();
        h.app
            .put_region_provider(
                "la",
                RegionProviderInput {
                    base_url: "http://10.0.0.5:9000".into(),
                    credential: Some("key".into()),
                    concurrency: 2,
                    timeout_seconds: 60,
                    max_image_edge: 1280,
                },
            )
            .unwrap();
        h.remote.secrets.delete_raw("key");
        assert_eq!(
            unavailable(vec![region(vec![])]),
            (
                ErrorCode::RegionUnavailable,
                REGION.to_string(),
                RemoteRunProblem::CredentialMissing
            )
        );
        h.app.put_credential("key", "sk-1").unwrap();

        // 资源类、标签与参数（默认值补全，自定义查询去掉首尾空白）
        let job = annotate(
            &h,
            std::slice::from_ref(&a),
            vec![
                description(),
                tagger(),
                AnnotatorRun::Region(RegionRunRequest {
                    provider: "region:la".into(),
                    custom: Some(vec!["  red car ".into()]),
                    ..Default::default()
                }),
            ],
        );
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.resource_class, ResourceClass::Llm);
        assert_eq!(
            j.subject.as_deref(),
            Some("llm:local/qwen, wd-test, region:la")
        );
        let JobParams::Annotate {
            runs,
            region: Some(r),
            description: Some(d),
        } = &j.params
        else {
            panic!("{:?}", j.params);
        };
        assert_eq!(runs.len(), 1);
        assert_eq!(r.custom, vec!["red car".to_string()]);
        assert!(r.localizable_terms);
        assert_eq!(r.max_boxes_per_query, 4);
        assert_eq!(d.max_reference_terms, 48);
        assert!(d.character && d.localizable && d.other_general && d.regions);
        let job = annotate(&h, std::slice::from_ref(&a), vec![region(vec![])]);
        assert_eq!(h.state().jobs[&job].resource_class, ResourceClass::Net);
    }

    #[test]
    fn full_acquisition_autofills_tags_items_and_nl() {
        let h = Harness::new();
        let a = h.seed_asset(1);
        setup(&h, 2);
        autofill(
            &h,
            AutofillPatch {
                tags: None,
                rating: None,
                nl: Some(Some(LLM.into())),
                items: Some(Some(REGION.into())),
            },
        );
        let job = annotate(
            &h,
            std::slice::from_ref(&a),
            vec![
                description(),
                region(vec![RegionQueryKind::Watermark]),
                tagger(),
            ],
        );
        h.run_all();
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.status, JobStatus::Done, "{:?}", j.error);
        assert_eq!(j.annotate.auto_filled, 4, "tags、rating、items、nl");
        assert_eq!(j.annotate.proposed, 1, "分歧的 tags 提议");

        // 区域：固定查询在前，再是本次 tagger 加入的可定位词条
        let calls = h.remote.region.calls();
        assert_eq!(calls.len(), 1);
        let texts: Vec<_> = calls[0]
            .queries
            .iter()
            .map(|q| (q.kind, q.text.as_str()))
            .collect();
        assert_eq!(
            texts,
            vec![
                (RegionQueryKind::Watermark, "watermark"),
                (RegionQueryKind::Term, "alice")
            ]
        );
        assert_eq!(calls[0].max_edge, 1280);
        assert_eq!(calls[0].max_boxes_per_query, 4);
        // 画面描述：参考词条随图发出，结构化输出
        let chats = h.remote.llm.calls();
        assert_eq!(chats.len(), 1);
        let req = &chats[0].request;
        assert_eq!(req.model, "qwen");
        assert!(req.schema.is_some());
        let text: String = req
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .filter_map(|p| match p {
                Part::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            text.contains("alice") && text.contains("long_hair"),
            "{text}"
        );
        assert!(text.contains("R2"), "参考区域：{text}");

        let c = content(&h, &a);
        assert_eq!(c.tags, vec!["alice", "1girl", "solo", "long_hair"]);
        assert_eq!(c.items.len(), 2);
        assert_eq!(c.items[0].label, ItemLabel::Watermark);
        assert_eq!(c.items[0].content.as_deref(), Some("© someone"));
        assert_eq!(c.items[1].terms, vec!["alice".to_string()]);
        assert_eq!(
            c.nl.as_deref(),
            Some("Alice with long hair holds a red umbrella in the rain on a quiet street.")
        );
        let links: Vec<_> = c
            .nl_links
            .iter()
            .map(|l| (l.span, l.terms.clone(), l.item.clone()))
            .collect();
        assert_eq!(
            links,
            vec![
                (
                    [0, 5],
                    vec!["alice".to_string()],
                    Some(c.items[1].id.clone())
                ),
                ([11, 20], vec!["long_hair".to_string()], None),
            ]
        );

        let ps = proposals(&h, &a);
        let nl = find(&ps, LLM, ProposalKind::Nl);
        assert_eq!(nl.status, ProposalStatus::Applied);
        assert_eq!(nl.provider_version, "qwen@-");
        let payload: serde_json::Value = serde_json::from_str(&nl.payload_json).unwrap();
        let signals: NlSignals = serde_json::from_value(payload["signals"].clone()).unwrap();
        assert!(signals.gate.passed);
        assert!(signals.base_nl_empty);
        assert_eq!(signals.covered_terms, vec!["alice".to_string()]);
        assert_eq!(
            signals.reference_terms,
            vec!["alice", "1girl", "solo", "long_hair"]
        );
        assert!(signals.disagreements_outside_base.is_empty());
        assert_eq!(payload["run"]["prompt_version"], "desc.v2");
        let it = find(&ps, REGION, ProposalKind::Items);
        assert_eq!(it.status, ProposalStatus::Applied);
        assert_eq!(it.provider_version, "la-model@-");
        assert_eq!(it.entries.len(), 2);
        let payload: serde_json::Value = serde_json::from_str(&it.payload_json).unwrap();
        let signals: ItemsSignals = serde_json::from_value(payload["signals"].clone()).unwrap();
        assert_eq!(signals.queries.len(), 2);
        assert!(signals.not_located.is_empty());
        // 分歧：solo 在写入后的 tags 中 → 同一提供方名下的 tags 提议，只有带理由的 remove 条目
        let d = find(&ps, LLM, ProposalKind::Tags);
        assert_eq!(d.status, ProposalStatus::Pending);
        assert_eq!(d.entries.len(), 1);
        assert_eq!(d.entries[0].op, EntryOp::Remove);
        assert_eq!(
            d.entries[0].value,
            EntryValue::Tag {
                tag: "solo".into(),
                confidence: None,
                reason: Some("there are two people in the picture".into()),
            }
        );

        // 再运行一次：结果与基准、上一次的提议相同，什么都不写
        let revision = h.state().baselines[&a].revision;
        let count = h.state().proposals.len();
        let again = annotate(
            &h,
            std::slice::from_ref(&a),
            vec![
                tagger(),
                region(vec![RegionQueryKind::Watermark]),
                description(),
            ],
        );
        h.run_all();
        let j = h.state().jobs[&again].clone();
        assert_eq!(j.status, JobStatus::Done);
        assert_eq!(
            (
                j.annotate.auto_filled,
                j.annotate.proposed,
                j.annotate.unchanged
            ),
            (0, 0, 5)
        );
        assert_eq!(h.state().baselines[&a].revision, revision);
        assert_eq!(h.state().proposals.len(), count);
    }

    /// 未受保护的草稿已有 NL（上一次自动填充的）：再次运行得到不同的 NL 时进入待审，基准不变。
    #[test]
    fn existing_nl_in_an_unprotected_draft_goes_to_review() {
        let h = Harness::new();
        let a = h.seed_asset(1);
        setup(&h, 2);
        autofill(
            &h,
            AutofillPatch {
                tags: None,
                rating: None,
                nl: Some(Some(LLM.into())),
                items: None,
            },
        );
        annotate(&h, std::slice::from_ref(&a), vec![description(), tagger()]);
        h.run_all();
        let before = content(&h, &a);
        assert!(before.nl.is_some());
        let base = h.state().baselines[&a].clone();
        assert_eq!(base.review_state, descrit_domain::ReviewState::Draft);
        assert!(!base.protected);

        h.remote.llm.on_chat(|_, _| {
            Ok(chat_reply(
                r#"{"nl": "Alice with long hair walks under a red umbrella along a wet street at dusk.",
                    "links": [{"text": "Alice", "terms": ["alice"], "region": null},
                              {"text": "long hair", "terms": ["long_hair"], "region": null}],
                    "disagreements": []}"#,
            ))
        });
        let job = annotate(&h, std::slice::from_ref(&a), vec![description()]);
        h.run_all();
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.status, JobStatus::Done, "{:?}", j.error);
        assert_eq!((j.annotate.auto_filled, j.annotate.proposed), (0, 1));
        assert_eq!(h.state().baselines[&a].revision, base.revision);
        assert_eq!(content(&h, &a), before, "基准不变");
        let nl = find(&proposals(&h, &a), LLM, ProposalKind::Nl);
        assert_eq!(nl.status, ProposalStatus::Pending);
        let payload: serde_json::Value = serde_json::from_str(&nl.payload_json).unwrap();
        let signals: NlSignals = serde_json::from_value(payload["signals"].clone()).unwrap();
        assert!(signals.gate.passed, "门槛通过也不覆盖已有的 NL");
        assert!(!signals.base_nl_empty);
    }

    #[test]
    fn nl_and_items_go_to_review_and_rejections_stick() {
        let h = Harness::new();
        let a = h.seed_asset(1);
        setup(&h, 2);
        // tags 不自动填充：tagger 的词条在待审中
        autofill(
            &h,
            AutofillPatch {
                tags: Some(None),
                rating: None,
                nl: Some(Some(LLM.into())),
                items: None,
            },
        );
        // 没有提到 alice：显著参考词条的覆盖率为 0，门槛不通过；alice 的分歧在基准之外
        h.remote.llm.on_chat(|_, _| {
            Ok(chat_reply(
                r#"{"nl": "A person with long hair stands in the rain on a quiet street at night.",
                    "links": [{"text": "long hair", "terms": ["long_hair"], "region": null}],
                    "disagreements": [{"term": "alice", "reason": "the face is not visible"}]}"#,
            ))
        });
        let job = annotate(
            &h,
            std::slice::from_ref(&a),
            vec![tagger(), region(vec![]), description()],
        );
        h.run_all();
        assert_eq!(h.state().jobs[&job].status, JobStatus::Done);
        let c = content(&h, &a);
        assert!(c.tags.is_empty() && c.items.is_empty() && c.nl.is_none());
        let ps = proposals(&h, &a);
        let nl = find(&ps, LLM, ProposalKind::Nl);
        assert_eq!(nl.status, ProposalStatus::Pending);
        let signals: NlSignals = serde_json::from_value(
            serde_json::from_str::<serde_json::Value>(&nl.payload_json).unwrap()["signals"].clone(),
        )
        .unwrap();
        assert!(!signals.gate.passed);
        assert_eq!(signals.disagreements_outside_base.len(), 1);
        assert_eq!(signals.disagreements_outside_base[0].term, "alice");
        assert!(
            !ps.iter()
                .any(|p| p.provider == LLM && p.kind == ProposalKind::Tags),
            "分歧都在基准之外：没有 tags 提议"
        );
        let it = find(&ps, REGION, ProposalKind::Items);
        assert_eq!(it.status, ProposalStatus::Pending);
        assert_eq!(it.entries.len(), 1, "可定位词条 alice（待审中）");
        let EntryValue::Item { item, query, .. } = &it.entries[0].value else {
            panic!()
        };
        assert_eq!(item.terms, vec!["alice".to_string()]);
        assert_eq!(query.text, "alice");

        // 拒绝之后，同一提供方、同样参数的重跑不再提出被拒绝的 NL 与区域
        h.app.reject_proposal(nl.id, None).unwrap();
        h.app.reject_proposal(it.id, None).unwrap();
        let count = h.state().proposals.len();
        let again = annotate(
            &h,
            std::slice::from_ref(&a),
            vec![tagger(), region(vec![]), description()],
        );
        h.run_all();
        assert_eq!(h.state().jobs[&again].status, JobStatus::Done);
        let added: Vec<_> = proposals(&h, &a)
            .into_iter()
            .filter(|p| p.kind == ProposalKind::Nl || p.kind == ProposalKind::Items)
            .filter(|p| p.status == ProposalStatus::Pending)
            .collect();
        assert!(added.is_empty(), "{added:#?}");
        assert_eq!(h.state().proposals.len(), count);

        // 模型的最大输出 token、区域提供方的图像长边上限改变：不再是同样的参数，被拒绝的条目重新提出
        h.app
            .put_llm_provider(
                "local",
                LlmProviderInput {
                    protocol: LlmProtocol::OpenAi,
                    base_url: "http://127.0.0.1:8000/v1".into(),
                    credential: None,
                    concurrency: 2,
                    timeout_seconds: 60,
                    models: vec![LlmModelInput {
                        key: Some("qwen".into()),
                        model: "qwen".into(),
                        json_mode: JsonMode::JsonSchema,
                        max_output_tokens: 2048,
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
                    concurrency: 2,
                    timeout_seconds: 60,
                    max_image_edge: 1024,
                },
            )
            .unwrap();
        let changed = annotate(
            &h,
            std::slice::from_ref(&a),
            vec![tagger(), region(vec![]), description()],
        );
        h.run_all();
        assert_eq!(h.state().jobs[&changed].status, JobStatus::Done);
        let ps = proposals(&h, &a);
        for (provider, kind) in [(LLM, ProposalKind::Nl), (REGION, ProposalKind::Items)] {
            let p = find(&ps, provider, kind);
            assert_eq!(p.status, ProposalStatus::Pending, "{kind:?}");
            assert_eq!(p.entries.len(), 1, "{kind:?}");
        }
        assert_ne!(
            find(&ps, LLM, ProposalKind::Nl).params_hash,
            nl.params_hash,
            "参数改变后哈希不同"
        );
        for p in ps.iter().filter(|p| p.status == ProposalStatus::Pending) {
            if p.kind == ProposalKind::Nl || p.kind == ProposalKind::Items {
                h.app.reject_proposal(p.id, None).unwrap();
            }
        }

        // 基准已有 NL 时不自动填入：即使门槛通过也进入待审
        h.remote.llm.on_chat(|_, _| Ok(chat_reply(GOOD)));
        autofill(
            &h,
            AutofillPatch {
                tags: Some(Some(PROVIDER_WD14.into())),
                rating: None,
                nl: None,
                items: None,
            },
        );
        let human = BaselineContent {
            nl: Some("Written by hand.".into()),
            ..content(&h, &a)
        };
        h.app
            .commit_baseline(
                &a,
                crate::BaselineCommitRequest::SaveDraft {
                    expected_revision: h.state().baselines[&a].revision,
                    content: human,
                    reject: vec![],
                    accept: vec![],
                },
            )
            .unwrap();
        let last = annotate(&h, std::slice::from_ref(&a), vec![tagger(), description()]);
        h.run_all();
        assert_eq!(h.state().jobs[&last].status, JobStatus::Done);
        assert_eq!(content(&h, &a).nl.as_deref(), Some("Written by hand."));
        let nl = find(&proposals(&h, &a), LLM, ProposalKind::Nl);
        assert_eq!(nl.status, ProposalStatus::Pending);
        let signals: NlSignals = serde_json::from_value(
            serde_json::from_str::<serde_json::Value>(&nl.payload_json).unwrap()["signals"].clone(),
        )
        .unwrap();
        assert!(signals.gate.passed && !signals.base_nl_empty);
    }

    #[test]
    fn failures_are_classified_per_item_and_retried() {
        let h = Harness::new();
        let assets: Vec<AssetId> = (1..=5).map(|n| h.seed_asset(n)).collect();
        for (a, w) in assets.iter().zip([30, 40, 50, 60]) {
            set_width(&h, a, w);
        }
        // 最后一张无法解码
        h.edit(|s| s.cas.get_mut(&assets[4]).unwrap().extend_from_slice(b"BAD"));
        setup(&h, 2);
        h.remote.region.on_locate(|_, queries, long_edge| {
            if long_edge == 30 {
                return Err(RemoteError::Unavailable {
                    kind: UnavailableKind::Server,
                    status: Some(503),
                    message: "HTTP 503".into(),
                });
            }
            Ok(boxes(queries))
        });
        h.remote.llm.on_chat(|_, req| match image_width(req) {
            40 => Ok(crate::ChatReply {
                finish: Finish::Refused,
                ..chat_reply("")
            }),
            50 => Ok(chat_reply("not json at all")),
            _ => Ok(chat_reply(GOOD)),
        });
        let runs = || {
            vec![
                AnnotatorRun::Region(RegionRunRequest {
                    provider: REGION.into(),
                    custom: Some(vec!["umbrella".into()]),
                    ..Default::default()
                }),
                description(),
            ]
        };
        let job = annotate(&h, &assets, runs());
        h.run_all();
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.status, JobStatus::Done, "{:?}", j.error);
        assert_eq!((j.done, j.failed), (1, 4));
        let errors: Vec<_> = items(&h, job)
            .into_iter()
            .map(|i| i.error.map(|e| (e.code, e.message, e.provider)))
            .collect();
        let (code, message, provider) = errors[0].clone().unwrap();
        assert_eq!(code, ErrorCode::RegionUnavailable);
        assert!(message.starts_with("region step failed"), "{message}");
        assert_eq!(provider.as_deref(), Some(REGION), "出错的提供方");
        let (code, message, provider) = errors[1].clone().unwrap();
        assert_eq!(code, ErrorCode::ProviderRefused);
        assert!(message.starts_with("description step failed"), "{message}");
        assert_eq!(provider.as_deref(), Some(LLM));
        let (code, _, provider) = errors[2].clone().unwrap();
        assert_eq!(code, ErrorCode::ProviderOutputInvalid);
        assert_eq!(provider.as_deref(), Some(LLM));
        assert!(errors[3].is_none());
        let (code, _, provider) = errors[4].clone().unwrap();
        assert_eq!(code, ErrorCode::UnsupportedMedia);
        assert_eq!(provider, None, "不来自远程提供方的错误不带 provider");
        assert_eq!(
            h.remote
                .llm
                .calls()
                .iter()
                .filter(|c| image_width(&c.request) == 50)
                .count(),
            2,
            "追问修复一次"
        );
        // 失败的项什么都不写
        assert!(proposals(&h, &assets[0]).is_empty());
        assert!(proposals(&h, &assets[2]).is_empty());

        // 重试：不可用与输出无效的项重做，拒绝回答的保持失败
        h.remote
            .region
            .on_locate(|_, queries, _| Ok(boxes(queries)));
        h.remote.llm.on_chat(|_, req| match image_width(req) {
            40 => Ok(crate::ChatReply {
                finish: Finish::Refused,
                ..chat_reply("")
            }),
            _ => Ok(chat_reply(GOOD)),
        });
        h.app.retry_job(job).unwrap();
        h.run_all();
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.status, JobStatus::Done);
        assert_eq!((j.done, j.failed), (3, 2));
        assert_eq!(
            items(&h, job)[1].error.as_ref().map(|e| e.code),
            Some(ErrorCode::ProviderRefused)
        );
    }

    #[test]
    fn breaker_fails_the_job_and_leaves_in_flight_items_pending() {
        let h = Harness::new();
        let assets: Vec<AssetId> = (1..=8).map(|n| h.seed_asset(n)).collect();
        setup(&h, 1); // 一批 2 项
        h.remote.llm.on_chat(|_, _| {
            Err(RemoteError::Unavailable {
                kind: UnavailableKind::Timeout,
                status: None,
                message: "timed out".into(),
            })
        });
        let job = annotate(&h, &assets, vec![description()]);
        h.run_all();
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.status, JobStatus::Failed);
        let error = j.error.clone().unwrap();
        assert_eq!(error.code, ErrorCode::LlmUnavailable);
        assert_eq!(error.provider.as_deref(), Some(LLM));
        assert!(error.message.contains(LLM), "{}", error.message);
        let statuses: Vec<_> = items(&h, job).into_iter().map(|i| i.status).collect();
        let failed = statuses
            .iter()
            .filter(|s| **s == ItemStatus::Failed)
            .count();
        assert_eq!(failed, 5, "{statuses:?}");
        assert_eq!(
            statuses
                .iter()
                .filter(|s| **s == ItemStatus::Pending)
                .count(),
            3
        );

        // 修好之后重试：失败的项与 pending 的项都继续
        h.remote.llm.on_chat(|_, _| Ok(chat_reply(GOOD)));
        h.app.retry_job(job).unwrap();
        h.run_all();
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.status, JobStatus::Done, "{:?}", j.error);
        assert_eq!((j.done, j.failed), (8, 0));

        // 鉴权失败：第一次就熔断，项保持 pending
        h.remote.llm.on_chat(|_, _| {
            Err(RemoteError::Auth {
                status: 401,
                message: "invalid api key".into(),
            })
        });
        let job = annotate(&h, &assets[..2], vec![description()]);
        h.run_all();
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.status, JobStatus::Failed);
        assert_eq!(j.error.unwrap().code, ErrorCode::LlmUnavailable);
        assert!(
            items(&h, job)
                .iter()
                .all(|i| i.status == ItemStatus::Pending)
        );

        // 连续 10 项输出无效
        let many: Vec<AssetId> = (10..=21).map(|n| h.seed_asset(n)).collect();
        h.remote
            .llm
            .on_chat(|_, _| Ok(chat_reply("still not json")));
        let job = annotate(&h, &many, vec![description()]);
        h.run_all();
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.status, JobStatus::Failed);
        let error = j.error.unwrap();
        assert_eq!(error.code, ErrorCode::ProviderOutputInvalid);
        assert_eq!(error.provider.as_deref(), Some(LLM));
        assert_eq!(j.failed, 10);
    }

    /// 熔断时在途的请求被中止：一项挂起，另一项鉴权失败，挂起的一项在 1 秒内结束，两项都保持 pending。
    #[test]
    fn breaker_aborts_requests_in_flight() {
        let h = Harness::new();
        let assets: Vec<AssetId> = (1..=2).map(|n| h.seed_asset(n)).collect();
        set_width(&h, &assets[0], 30);
        set_width(&h, &assets[1], 40);
        setup(&h, 1); // 一批 2 项，同时执行
        let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let aborted = std::sync::Arc::new(std::sync::Mutex::new(None::<Instant>));
        let (seen, done) = (started.clone(), aborted.clone());
        h.remote.llm.on_chat_concurrent(move |_, req, cancel| {
            let deadline = Instant::now() + Duration::from_secs(10);
            if image_width(req) == 30 {
                seen.store(true, Ordering::SeqCst);
                while Instant::now() < deadline {
                    if cancel.load(Ordering::SeqCst) {
                        *done.lock().unwrap() = Some(Instant::now());
                        return Err(RemoteError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                return Ok(chat_reply(GOOD));
            }
            // 挂起的请求发出之后再鉴权失败
            while !seen.load(Ordering::SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(RemoteError::Auth {
                status: 401,
                message: "invalid api key".into(),
            })
        });
        let job = annotate(&h, &assets, vec![description()]);
        h.app
            .claim_next_job(&[ResourceClass::Llm])
            .unwrap()
            .unwrap();
        assert!(matches!(h.app.run_job_step(job), Ok(Step::Continue(_))));
        let t = Instant::now();
        // 熔断的这一步返回这一批的变化，任务已经失败
        assert!(matches!(h.app.run_job_step(job), Ok(Step::Continue(_))));
        assert!(started.load(Ordering::SeqCst));
        let tripped_after = t.elapsed();
        assert!(
            tripped_after < Duration::from_secs(1),
            "挂起的请求在 1 秒内被中止：{tripped_after:?}"
        );
        assert!(aborted.lock().unwrap().is_some(), "挂起的请求收到了取消");
        assert_eq!(
            h.app.run_job_step(job).unwrap(),
            Step::Finished(JobStatus::Failed)
        );
        let j = h.state().jobs[&job].clone();
        let error = j.error.unwrap();
        assert_eq!(error.code, ErrorCode::LlmUnavailable);
        assert_eq!(error.provider.as_deref(), Some(LLM));
        assert!(
            items(&h, job)
                .iter()
                .all(|i| i.status == ItemStatus::Pending && i.error.is_none()),
            "{:?}",
            items(&h, job)
        );
        assert!(proposals(&h, &assets[0]).is_empty() && proposals(&h, &assets[1]).is_empty());
    }

    #[test]
    fn start_fails_when_the_provider_is_gone_or_info_fails() {
        let h = Harness::new();
        let a = h.seed_asset(1);
        setup(&h, 2);
        h.remote.region.on_info(|_| {
            Err(RemoteError::Auth {
                status: 403,
                message: "forbidden".into(),
            })
        });
        let job = annotate(&h, std::slice::from_ref(&a), vec![region(vec![])]);
        h.run_all();
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.status, JobStatus::Failed);
        let error = j.error.unwrap();
        assert_eq!(error.code, ErrorCode::RegionUnavailable);
        assert_eq!(error.provider.as_deref(), Some(REGION));
        assert!(h.remote.region.calls().is_empty());

        // 重试时重新读取配置：提供方已被删除
        h.remote.region.on_info(|_| Ok(region_info("la-model")));
        h.app.delete_region_provider("la").unwrap();
        h.app.retry_job(job).unwrap();
        h.run_all();
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.status, JobStatus::Failed);
        let error = j.error.unwrap();
        assert_eq!(error.code, ErrorCode::RegionUnavailable);
        assert!(
            error.message.contains("no longer exists"),
            "{}",
            error.message
        );
        assert_eq!(error.provider.as_deref(), Some(REGION));
    }

    /// 取消请求在读出任务之后、登记取消标记之前到达：这一步不发出请求，下一步结束任务。
    #[test]
    fn cancel_between_reading_the_job_and_registering_the_flag_is_seen() {
        let h = Harness::new();
        let assets: Vec<AssetId> = (1..=2).map(|n| h.seed_asset(n)).collect();
        setup(&h, 2);
        let job = annotate(&h, &assets, vec![description()]);
        h.app
            .claim_next_job(&[ResourceClass::Llm])
            .unwrap()
            .unwrap();
        assert!(matches!(h.app.run_job_step(job), Ok(Step::Continue(_))));
        // 执行这一步时读出的任务（还没有取消请求）
        let stale = h.state().jobs[&job].clone();
        assert!(!stale.cancel_requested);
        h.app.cancel_job(job).unwrap();
        let JobParams::Annotate {
            runs, description, ..
        } = &stale.params
        else {
            panic!("{:?}", stale.params)
        };
        let step = h
            .app
            .annotate_remote_step(&stale, runs, None, description.as_ref())
            .unwrap();
        assert!(matches!(step, Step::Continue(_)), "{step:?}");
        assert!(h.remote.llm.calls().is_empty(), "没有发出请求");
        assert_eq!(
            h.app.run_job_step(job).unwrap(),
            Step::Finished(JobStatus::Cancelled)
        );
        assert_eq!(h.state().jobs[&job].skipped, 2);
    }

    #[test]
    fn cancel_aborts_in_flight_requests_and_the_job_can_resume() {
        let h = Harness::new();
        let assets: Vec<AssetId> = (1..=4).map(|n| h.seed_asset(n)).collect();
        setup(&h, 2);
        let started = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = started.clone();
        h.remote.llm.on_chat_cancellable(move |_, _, cancel| {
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
        let job = annotate(&h, &assets, vec![description()]);
        let id = h
            .app
            .claim_next_job(&[ResourceClass::Llm])
            .unwrap()
            .unwrap();
        assert_eq!(id, job);
        assert!(
            matches!(h.app.run_job_step(job), Ok(Step::Continue(_))),
            "第一步确认任务项"
        );
        let app = h.app.clone();
        std::thread::scope(|scope| {
            let step = scope.spawn(move || app.run_job_step(job));
            let deadline = Instant::now() + Duration::from_secs(10);
            while started.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(started.load(Ordering::SeqCst) > 0, "请求已发出");
            let t = Instant::now();
            h.app.cancel_job(job).unwrap();
            assert!(matches!(step.join().unwrap(), Ok(Step::Continue(_))));
            assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
        });
        assert!(
            items(&h, job)
                .iter()
                .all(|i| i.status == ItemStatus::Pending),
            "被中止的项不写结果"
        );
        assert_eq!(
            h.app.run_job_step(job).unwrap(),
            Step::Finished(JobStatus::Cancelled)
        );
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.skipped, 4);

        // 被取消的标注任务可以重试：跳过的项继续处理
        h.remote.llm.on_chat(|_, _| Ok(chat_reply(GOOD)));
        let infos = h.remote.region.infos().len();
        h.app.retry_job(job).unwrap();
        h.run_all();
        let j = h.state().jobs[&job].clone();
        assert_eq!(j.status, JobStatus::Done);
        assert_eq!(j.done, 4);
        assert_eq!(h.remote.region.infos().len(), infos, "没有区域 run");
    }

    /// 可定位词条的等价类与蕴含闭包来自词表（每次开始执行时读取）：同一等价组的词条合并为一个查询，
    /// 按等价类的蕴含（含间接蕴含）判定相关查询，重叠的框并入最具体的查询。
    #[test]
    fn region_relations_come_from_the_vocabulary() {
        use descrit_domain::{
            OverlapOutcome, QueryRelation, RegionQueryHit, RelationVia, TermCategory,
        };

        use crate::{MemberRef, TermCreate, TermPatch};

        let h = Harness::new();
        let a = h.seed_asset(1);
        setup(&h, 2);
        // 每个查询都给出同一个框，分数随查询的序号变化
        h.remote.region.on_locate(|_, queries, _| {
            let mut r = boxes(queries);
            for (i, res) in r.results.iter_mut().enumerate() {
                res.boxes[0].bbox = [0.2, 0.2, 0.6, 0.7];
                res.boxes[0].score = Some(0.5 + 0.1 * i as f64);
            }
            Ok(r)
        });
        let term = |name: &str| {
            let id = h
                .app
                .create_term(TermCreate {
                    name: name.into(),
                    category: TermCategory::General,
                    traits: vec![],
                    aliases: vec![],
                    allow_near_duplicate: true,
                })
                .unwrap();
            h.app
                .patch_term(
                    id,
                    TermPatch {
                        localizable: Some(Some(true)),
                        ..TermPatch::default()
                    },
                )
                .unwrap();
            id
        };
        let implies = |id, implied: Vec<_>| {
            h.app
                .patch_term(
                    id,
                    TermPatch {
                        implies: Some(implied),
                        ..TermPatch::default()
                    },
                )
                .unwrap();
        };
        let accessory = term("accessory");
        let ornament = term("hair_ornament");
        let bow = term("hair_bow");
        let alias = term("hairbow");
        h.app
            .add_equivalence(MemberRef::Library(bow), MemberRef::Library(alias))
            .unwrap();
        // hair_bow → hair_ornament → accessory：hairbow 与 hair_bow 同一等价类，间接蕴含 accessory
        implies(bow, vec![ornament]);
        implies(ornament, vec![accessory]);
        h.app
            .commit_baseline(
                &a,
                crate::BaselineCommitRequest::SaveDraft {
                    expected_revision: 0,
                    content: BaselineContent {
                        tags: ["accessory", "hair_ornament", "hairbow", "hair_bow"]
                            .map(String::from)
                            .to_vec(),
                        ..BaselineContent::default()
                    },
                    reject: vec![],
                    accept: vec![],
                },
            )
            .unwrap();

        let run = |n: usize| {
            let job = annotate(&h, std::slice::from_ref(&a), vec![region(vec![])]);
            h.run_all();
            assert_eq!(h.state().jobs[&job].status, JobStatus::Done);
            let calls = h.remote.region.calls();
            assert_eq!(calls.len(), n);
            let texts: Vec<String> = calls[n - 1]
                .queries
                .iter()
                .map(|q| q.text.clone())
                .collect();
            let it = find(&proposals(&h, &a), REGION, ProposalKind::Items);
            assert_eq!(it.status, ProposalStatus::Pending);
            let payload: serde_json::Value = serde_json::from_str(&it.payload_json).unwrap();
            let signals: ItemsSignals = serde_json::from_value(payload["signals"].clone()).unwrap();
            (texts, it, signals)
        };
        let item_of = |p: &Proposal, i: usize| match &p.entries[i].value {
            EntryValue::Item {
                item,
                also_matched,
                overlaps,
                ..
            } => (item.clone(), also_matched.clone(), overlaps.clone()),
            other => panic!("{other:?}"),
        };
        let hit = |text: &str, score: f64| RegionQueryHit {
            text: text.into(),
            score: Some(score),
        };

        let (texts, it, signals) = run(1);
        assert_eq!(
            texts,
            ["accessory", "hair ornament", "hairbow"],
            "同一等价组的词条只查一次，查询文字取最先出现的"
        );
        assert_eq!(it.entries.len(), 1);
        let (item, also_matched, overlaps) = item_of(&it, 0);
        assert_eq!(item.text, "hairbow");
        assert_eq!(
            item.terms,
            ["hairbow", "hair_bow", "accessory", "hair_ornament"]
        );
        assert_eq!(
            also_matched,
            vec![hit("accessory", 0.5), hit("hair ornament", 0.6)]
        );
        assert!(overlaps.is_empty());
        assert_eq!(signals.merged_boxes, 2);
        assert_eq!(
            signals.queries.iter().map(|q| q.merged).collect::<Vec<_>>(),
            [1, 1, 0]
        );
        assert!(signals.not_located.is_empty());
        let pairs: Vec<(&str, &str)> = signals
            .overlap_pairs
            .iter()
            .map(|p| (p.a.text.as_str(), p.b.text.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("accessory", "hair ornament"),
                ("accessory", "hairbow"),
                ("hair ornament", "hairbow")
            ]
        );
        assert!(signals.overlap_pairs.iter().all(|p| {
            p.relation == QueryRelation::Generic
                && p.via == Some(RelationVia::Implication)
                && p.outcome == OverlapOutcome::Merged
        }));

        // 去掉 hair_ornament → accessory：下一次执行读到新的蕴含，accessory 与其余两者无关
        implies(ornament, vec![]);
        let (texts, it, signals) = run(2);
        assert_eq!(texts, ["accessory", "hair ornament", "hairbow"]);
        assert_eq!(it.entries.len(), 2);
        assert_eq!(item_of(&it, 0).0.text, "accessory");
        let (item, also_matched, _) = item_of(&it, 1);
        assert_eq!(item.text, "hairbow");
        assert_eq!(item.terms, ["hairbow", "hair_bow", "hair_ornament"]);
        assert_eq!(also_matched, vec![hit("hair ornament", 0.6)]);
        assert_eq!(signals.merged_boxes, 1);
        let outcomes: Vec<(&str, &str, QueryRelation, OverlapOutcome)> = signals
            .overlap_pairs
            .iter()
            .map(|p| (p.a.text.as_str(), p.b.text.as_str(), p.relation, p.outcome))
            .collect();
        assert_eq!(
            outcomes,
            [
                (
                    "accessory",
                    "hair ornament",
                    QueryRelation::Unrelated,
                    OverlapOutcome::None
                ),
                (
                    "accessory",
                    "hairbow",
                    QueryRelation::Unrelated,
                    OverlapOutcome::None
                ),
                (
                    "hair ornament",
                    "hairbow",
                    QueryRelation::Generic,
                    OverlapOutcome::Merged
                ),
            ]
        );
    }
}
