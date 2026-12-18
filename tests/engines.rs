use acs::engine::{
    CognitiveEngine, CognitivePurpose, CognitiveRequest, EngineConfig, EngineRouter,
    HttpEngineConfig, JevEngine, KevEngine, LlmEngine,
};
use cognitive_core::{Error, Id};

#[tokio::test]
async fn oversized_response_content_length_is_protocol_failure_without_fallback() {
    use acs::engine::{CognitiveResponse, MAX_RESPONSE_BYTES};
    struct MustNotRun;
    impl CognitiveEngine for MustNotRun {
        fn decide<'a>(
            &'a self,
            _: &'a CognitiveRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = cognitive_core::Result<CognitiveResponse>>
                    + Send
                    + 'a,
            >,
        > {
            panic!("oversized engine response must not trigger fallback")
        }
    }
    for kind in 0..3 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/decision", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request_bytes = [0; 4096];
            assert!(stream.read(&mut request_bytes).unwrap() > 0);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                MAX_RESPONSE_BYTES + 1
            ).unwrap();
            // Headers alone suffice: the client must reject without reading the body.
        });
        let cfg = HttpEngineConfig {
            endpoint,
            model: "test-model".into(),
            api_key_env: None,
            timeout_ms: 3000,
            max_tokens: 128,
            max_input_tokens: 4096,
            seed: 7,
        };
        let engine: Box<dyn CognitiveEngine> = match kind {
            0 => Box::new(KevEngine::new(cfg).unwrap()),
            1 => Box::new(JevEngine::new(cfg).unwrap()),
            _ => Box::new(LlmEngine::new(cfg).unwrap()),
        };
        let router = EngineRouter::new(vec![engine, Box::new(MustNotRun)]).unwrap();
        let err = router.decide(&request()).await.unwrap_err();
        assert!(
            matches!(&err, Error::EngineProtocol(reason) if reason == "engine response exceeds byte limit")
        );
        handle.join().unwrap();
    }
}
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    net::TcpListener,
    sync::mpsc,
    thread,
    time::Duration,
};

fn request() -> CognitiveRequest {
    CognitiveRequest {
        purpose: CognitivePurpose::Route,
        context: "{\"summary\":\"curated\"}".into(),
        choices: BTreeMap::from([
            (Id::new("a").unwrap(), "Use active context".into()),
            (Id::new("b").unwrap(), "Retrieve latent memory".into()),
        ]),
    }
}
fn serve(
    status: &str,
    body: &str,
) -> (
    HttpEngineConfig,
    mpsc::Receiver<String>,
    thread::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/v1/decide", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    let status = status.to_owned();
    let body = body.to_owned();
    let handle = thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(e) => panic!("mock accept failed: {e}"),
            }
        };
        // Windows accepted sockets can retain the listener's nonblocking mode.
        // Set this explicitly and retry platform-specific timeout errors under
        // a total deadline rather than assuming every read is immediately ready.
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(250)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        let read_deadline = std::time::Instant::now() + Duration::from_secs(15);
        let mut bytes = Vec::new();
        let mut chunk = [0; 1024];
        loop {
            let n = match stream.read(&mut chunk) {
                Ok(n) => n,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::Interrupted
                    ) && std::time::Instant::now() < read_deadline =>
                {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(error) => panic!("mock request read failed: {error}"),
            };
            assert!(n > 0);
            bytes.extend_from_slice(&chunk[..n]);
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let header = String::from_utf8_lossy(&bytes[..end]);
                let length = header
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap();
                if bytes.len() >= end + 4 + length {
                    break;
                }
            }
        }
        tx.send(String::from_utf8(bytes).unwrap()).unwrap();
        write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });
    (
        HttpEngineConfig {
            endpoint,
            model: "test-model".into(),
            api_key_env: None,
            timeout_ms: 15_000,
            max_tokens: 128,
            max_input_tokens: 4096,
            seed: 7,
        },
        rx,
        handle,
    )
}
const KEV: &str = r#"{"answers":{"decision":{"type":"choice","choice":"b","probabilities":{"a":0.2,"b":0.8},"confidence":0.8}}}"#;
const JEV: &str = r#"{"answers":{"decision":{"choice":"b","probabilities":{"a":0.2,"b":0.8}}}}"#;
const LLM: &str = r#"{"choices":[{"message":{"content":"{\"choice\":\"b\",\"confidence\":0.8}","refusal":null},"finish_reason":"stop"}]}"#;

#[tokio::test]
async fn all_engines_alone_use_the_same_typed_contract() {
    for (kind, body) in [(0, KEV), (1, JEV), (2, LLM)] {
        let (mut cfg, rx, handle) = serve("200 OK", body);
        cfg.endpoint = cfg.endpoint.replace(
            "/v1/decide",
            match kind {
                1 => "/v1/evaluate",
                2 => "/v1/chat/completions",
                _ => "/v1/decide",
            },
        );
        let engine: Box<dyn CognitiveEngine> = match kind {
            0 => Box::new(KevEngine::new(cfg).unwrap()),
            1 => Box::new(JevEngine::new(cfg).unwrap()),
            _ => Box::new(LlmEngine::new(cfg).unwrap()),
        };
        let result = engine.decide(&request()).await.unwrap();
        assert_eq!(result.choice.as_str(), "b");
        assert_eq!(result.confidence, 0.8);
        let raw = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let wire: serde_json::Value =
            serde_json::from_str(raw.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        if kind == 2 {
            assert_eq!(
                wire["response_format"]["json_schema"]["schema"]["properties"]["choice"]["enum"],
                serde_json::json!(["a", "b"])
            );
            assert_eq!(wire["temperature"], 0);
            assert_eq!(wire["seed"], 7);
        } else {
            assert_eq!(wire["questions"]["decision"]["type"], "choice");
            assert_eq!(
                wire["questions"]["decision"]["criteria"]["b"],
                "Retrieve latent memory"
            );
            assert_eq!(wire["state"]["context"], request().context);
        }
        handle.join().unwrap();
    }
}
#[tokio::test]
async fn every_configured_combination_falls_back_only_on_unavailability() {
    // Every nonempty subset of Kev, Jev, LLM; final configured engine succeeds.
    for mask in 1..8 {
        let kinds: Vec<_> = (0..3).filter(|k| mask & (1 << k) != 0).collect();
        let mut configs = Vec::new();
        let mut mocks = Vec::new();
        for (position, kind) in kinds.iter().enumerate() {
            let success = position == kinds.len() - 1;
            let (cfg, rx, handle) = serve(
                if success {
                    "200 OK"
                } else {
                    "503 Service Unavailable"
                },
                if success {
                    match kind {
                        0 => KEV,
                        1 => JEV,
                        _ => LLM,
                    }
                } else {
                    "{}"
                },
            );
            configs.push(match kind {
                0 => EngineConfig::Kev(cfg),
                1 => EngineConfig::Jev(cfg),
                _ => EngineConfig::Llm(cfg),
            });
            mocks.push((rx, handle));
        }
        let router = EngineRouter::from_configs(&configs).unwrap();
        assert_eq!(
            router.decide(&request()).await.unwrap().choice.as_str(),
            "b"
        );
        for (rx, handle) in mocks {
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
            handle.join().unwrap();
        }
    }
}
#[tokio::test]
async fn malformed_answer_never_triggers_cloud_failover() {
    for body in [
        "not json",
        r#"{"answers":{}}"#,
        r#"{"answers":{"decision":{"type":"choice","choice":"unknown","probabilities":{"a":0.2,"b":0.8},"confidence":0.8}}}"#,
        r#"{"answers":{"decision":{"type":"choice","choice":"b","probabilities":{"a":0.2,"b":0.8},"confidence":1.2}}}"#,
    ] {
        let (cfg, rx, handle) = serve("200 OK", body);
        struct MustNotRun;
        impl CognitiveEngine for MustNotRun {
            fn decide<'a>(
                &'a self,
                _: &'a CognitiveRequest,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = cognitive_core::Result<acs::engine::CognitiveResponse>,
                        > + Send
                        + 'a,
                >,
            > {
                panic!("protocol failure must not fall back")
            }
        }
        let router = EngineRouter::new(vec![
            Box::new(KevEngine::new(cfg).unwrap()),
            Box::new(MustNotRun),
        ])
        .unwrap();
        assert!(matches!(
            router.decide(&request()).await,
            Err(Error::EngineProtocol(_))
        ));
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        handle.join().unwrap();
    }
}
#[tokio::test]
async fn all_unavailable_and_auth_errors_are_distinguished() {
    for (status, unavailable) in [
        ("503 Service Unavailable", true),
        ("401 Unauthorized", false),
    ] {
        let (cfg, rx, handle) = serve(status, "{}");
        let err = KevEngine::new(cfg)
            .unwrap()
            .decide(&request())
            .await
            .unwrap_err();
        assert_eq!(matches!(err, Error::EngineUnavailable(_)), unavailable);
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        handle.join().unwrap();
    }
}

#[tokio::test]
async fn oversized_context_and_candidates_reject_before_network_on_all_adapters() {
    for kind in 0..3 {
        let cfg = HttpEngineConfig {
            endpoint: "http://127.0.0.1:1/v1/decide".into(),
            model: "test-model".into(),
            api_key_env: None,
            timeout_ms: 100,
            max_tokens: 128,
            max_input_tokens: 4096,
            seed: 7,
        };
        let engine: Box<dyn CognitiveEngine> = match kind {
            0 => Box::new(KevEngine::new(cfg).unwrap()),
            1 => Box::new(JevEngine::new(cfg).unwrap()),
            _ => Box::new(LlmEngine::new(cfg).unwrap()),
        };
        let mut oversized = request();
        oversized.context = "context".repeat(1000);
        assert!(matches!(
            engine.decide(&oversized).await,
            Err(Error::Invalid(_))
        ));
        oversized = request();
        oversized
            .choices
            .insert(Id::new("c").unwrap(), "candidate".repeat(1000));
        assert!(matches!(
            engine.decide(&oversized).await,
            Err(Error::Invalid(_))
        ));
    }
}

#[tokio::test]
async fn backend_usage_detects_silent_input_truncation() {
    for (kind, base, usage) in [
        (0, KEV, serde_json::json!({"input_tokens":4088})),
        (1, JEV, serde_json::json!({"inputTokens":4088})),
        (2, LLM, serde_json::json!({"prompt_tokens":4088})),
    ] {
        let mut body: serde_json::Value = serde_json::from_str(base).unwrap();
        body["usage"] = usage;
        let (cfg, rx, handle) = serve("200 OK", &body.to_string());
        let engine: Box<dyn CognitiveEngine> = match kind {
            0 => Box::new(KevEngine::new(cfg).unwrap()),
            1 => Box::new(JevEngine::new(cfg).unwrap()),
            _ => Box::new(LlmEngine::new(cfg).unwrap()),
        };
        assert!(matches!(
            engine.decide(&request()).await,
            Err(Error::EngineProtocol(_))
        ));
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        handle.join().unwrap();
    }
}

#[tokio::test]
async fn every_engine_combination_preserves_three_layer_batch_and_transition_workflow() {
    use acs::{
        graph::{Artifact, Node},
        layers::{ArchiveAccess, BatchJob, BatchKind, InMemoryArchive},
        provenance::{Origin, Provenance},
        substrate::Substrate,
    };
    use sha2::{Digest, Sha256};
    let summary = "memory summary";
    let choice = format!("{:x}", Sha256::digest(summary.as_bytes()));
    let mut baseline = None;
    for mask in 1..8 {
        let mut substrate = Substrate::new(16_384).unwrap();
        let node = Node {
            id: Id::new("memory").unwrap(),
            compartment: Id::new("project").unwrap(),
            canonical_key: "memory summary".into(),
            summary: summary.into(),
            artifact: Artifact::TaskSummary(summary.into()),
            tags: BTreeSet::new(),
            provenance: BTreeSet::from([Provenance {
                origin: Origin::User {
                    id: Id::new("user").unwrap(),
                },
                sequence: 1,
                parents: BTreeSet::new(),
            }]),
            embedding: None,
            sequence: 1,
        };
        let id = node.id.clone();
        substrate.update_active(node, 100).unwrap();
        let canonical = substrate.promote(&id).unwrap().canonical;
        assert!(substrate.active().get(&id).is_none());
        assert!(substrate.latent().nodes().contains_key(&canonical));
        substrate.activate(&canonical, 100).unwrap();
        let mut archive = InMemoryArchive::default();
        let key = substrate.cool(&canonical, &mut archive).unwrap();
        assert!(substrate.latent().nodes().is_empty());
        assert!(substrate.active().entries().is_empty());
        let kinds: Vec<_> = (0..3).filter(|kind| mask & (1 << kind) != 0).collect();
        let mut configs = Vec::new();
        let mut mocks = Vec::new();
        for (position, kind) in kinds.iter().enumerate() {
            let success = position == kinds.len() - 1;
            let body = if !success {
                serde_json::json!({})
            } else if *kind == 2 {
                serde_json::json!({"choices":[{"message":{"content": serde_json::json!({"choice":choice,"confidence":1.0}).to_string(),"refusal":null},"finish_reason":"stop"}]})
            } else {
                let probabilities = BTreeMap::from([(choice.clone(), 1.0)]);
                serde_json::json!({"answers":{"decision":{"type":"choice","choice":choice,"probabilities":probabilities,"confidence":1.0}}})
            };
            let (cfg, rx, handle) = serve(
                if success {
                    "200 OK"
                } else {
                    "503 Service Unavailable"
                },
                &body.to_string(),
            );
            configs.push(match kind {
                0 => EngineConfig::Kev(cfg),
                1 => EngineConfig::Jev(cfg),
                _ => EngineConfig::Llm(cfg),
            });
            mocks.push((rx, handle));
        }
        let router = EngineRouter::from_configs(&configs).unwrap();
        let job = BatchJob {
            kind: BatchKind::Summarize,
            keys: BTreeSet::from([key]),
            max_excerpt_chars: 128,
            max_request_bytes: 4096,
            sequence: 2,
            engine_id: Id::new("configured-engine").unwrap(),
        };
        let output = job.run(&archive, &router).await.unwrap();
        assert_eq!(output.decisions.len(), 1);
        assert_eq!(output.decisions[0].response.choice.as_str(), choice);
        assert_eq!(output.nodes[0].summary, summary);
        assert!(substrate.latent().nodes().is_empty());
        substrate.apply_batch(&output).unwrap();
        substrate.activate(&canonical, 100).unwrap();
        let cooled = substrate.cool(&canonical, &mut archive).unwrap();
        substrate
            .reactivate(&cooled, &archive, ArchiveAccess::Milestone, Some(100))
            .unwrap();
        assert_eq!(
            substrate.active().get(&canonical).unwrap().node.summary,
            summary
        );
        assert_eq!(substrate.latent().nodes()[&canonical].sequence, 2);
        assert_eq!(substrate.audit().len(), 8);
        substrate.validate().unwrap();
        let state = serde_json::to_vec(&substrate).unwrap();
        if let Some(expected) = &baseline {
            assert_eq!(&state, expected);
        } else {
            baseline = Some(state);
        }
        for (rx, handle) in mocks {
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
            handle.join().unwrap();
        }
    }
}

#[tokio::test]
async fn missing_explicit_cloud_credential_falls_back_to_configured_local_engine() {
    let missing_name = "ACS_TEST_MISSING_GATEWAY_KEY_7C9339D0";
    assert!(
        std::env::var_os(missing_name).is_none(),
        "test requires its unique credential variable to be absent"
    );
    let (cfg, rx, handle) = serve("200 OK", KEV);
    let mut cloud = cfg.clone();
    cloud.endpoint = "http://127.0.0.1:1/v1/evaluate".into();
    cloud.api_key_env = Some(missing_name.into());
    let router =
        EngineRouter::from_configs(&[EngineConfig::Jev(cloud), EngineConfig::Kev(cfg)]).unwrap();
    assert_eq!(
        router.decide(&request()).await.unwrap().choice.as_str(),
        "b"
    );
    rx.recv_timeout(Duration::from_secs(2)).unwrap();
    handle.join().unwrap();
}
