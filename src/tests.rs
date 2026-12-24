use super::*;
use dekopon_provider_sdk::{CommandRunOutcome, SecretUseProposal, VmPrecondition};

const SECRET: &str = "drn:secret:vm/token";
fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| (*s).into()).collect()
}
fn command(args: &[&str], piped: bool) -> CommandRunOutcome {
    provider::command::<Vm>(&words(args), piped)
}
fn proposal(args: &[&str], piped: bool) -> (String, Value) {
    let CommandRunOutcome::Proposed {
        capability,
        input,
        secret_use,
    } = command(args, piped)
    else {
        panic!("expected proposal")
    };
    assert_eq!(
        secret_use,
        Some(SecretUseProposal::HttpBearer {
            secret: SECRET.parse().unwrap()
        })
    );
    assert!(!input.to_string().contains(SECRET));
    (capability.to_string(), input)
}
#[test]
fn manifest_preserves_identity_effects_and_closed_schemas() {
    let m = provider::manifest::<Vm>().unwrap();
    assert_eq!(m.id.as_str(), "vm");
    assert_eq!(m.command_words, ["ssh"]);
    assert_eq!(
        m.capabilities
            .iter()
            .map(|c| (c.id.as_str(), c.effect, c.risk))
            .collect::<Vec<_>>(),
        [
            ("vm.exec", EffectKind::ExternalWrite, RiskLevel::High),
            ("vm.job.get", EffectKind::ReadOnly, RiskLevel::Low),
            ("vm.job.cancel", EffectKind::ExternalWrite, RiskLevel::Low),
            (
                "vm.artifact.read",
                EffectKind::ExternalWrite,
                RiskLevel::Low
            ),
            ("vm.session.list", EffectKind::ReadOnly, RiskLevel::Low),
            (
                "vm.session.close",
                EffectKind::ExternalWrite,
                RiskLevel::Low
            ),
        ]
    );
    assert!(
        m.capabilities
            .iter()
            .all(|c| c.input_schema["additionalProperties"] == false)
    );
}
#[test]
fn proposals_defer_pipe_and_keep_job_and_artifact_identity() {
    let args = ["--secret", SECRET, "travel", "--", "echo", "hi"];
    let (id, input) = proposal(&args, true);
    assert_eq!(id, "vm.exec");
    assert_eq!(
        input,
        json!({"profile":"travel","name":"default","argv":["echo","hi"],"stdinPiped":true,"stdinBudget":command::MAX_BYTES - args.iter().map(|a| a.len()).sum::<usize>(),"deadlineMs":25000})
    );
    assert!(!input.to_string().contains("piped-payload"));
    assert_eq!(
        proposal(&["--job", "job-1", "--secret", SECRET], false),
        ("vm.job.get".into(), json!({"jobId":"job-1"}))
    );
    assert_eq!(
        proposal(
            &["--artifacts", "--secret", SECRET, "travel", "Shot_1.txt"],
            false
        )
        .0,
        "vm.artifact.read"
    );
    for path in ["dir/a.txt", "a b.txt", "../x"] {
        assert!(!matches!(
            command(&["--artifacts", "--secret", SECRET, "travel", path], false),
            CommandRunOutcome::Proposed { .. }
        ));
    }
    for args in [
        vec!["--secret", SECRET, "--timeout", "26", "travel", "--", "pwd"],
        vec!["--secret", SECRET, "--job", "../x"],
    ] {
        assert!(!matches!(
            command(&args, false),
            CommandRunOutcome::Proposed { .. }
        ));
    }
}
fn response(status: u16, body: Value) -> Response {
    Response {
        status,
        headers: vec![],
        body: serde_json::to_vec(&body).unwrap(),
    }
}
#[test]
fn exec_keeps_job_status_and_never_sets_authorization() {
    for (status, body) in [
        (
            200,
            json!({"outcome":"executed","stdout":"raw\n","stderr":"err","exitCode":7,"truncated":false}),
        ),
        (202, json!({"outcome":"unknown","jobId":"job-1"})),
        (
            400,
            json!({"outcome":"not_executed","reason":"bad_argv","truncated":false}),
        ),
        (
            502,
            json!({"outcome":"not_executed","reason":"boot_failed","truncated":false}),
        ),
    ] {
        let mut calls = Vec::new();
        let result = invoke_with(
            "vm.exec",
            json!({"profile":"travel","name":"default","argv":["pwd"],"deadlineMs":25000}),
            &Base::from_static(DEFAULT_BASE),
            |r| {
                calls.push(r);
                Ok(if calls.len() == 1 {
                    response(201, json!({"sessionId":"session-1"}))
                } else {
                    response(status, body.clone())
                })
            },
        )
        .unwrap();
        assert_eq!(result, body);
        assert_eq!(calls.len(), 2);
        assert!(
            calls
                .iter()
                .all(|r| r.headers.iter().all(|h| h.name != "authorization"))
        );
    }
}
#[test]
fn validation_and_settings_reject_before_effect() {
    for value in [
        json!({"jobId":"../x"}),
        json!({"jobId":"x","secret":SECRET}),
    ] {
        assert_eq!(
            invoke_with(
                "vm.job.get",
                value,
                &Base::from_static(DEFAULT_BASE),
                |_| panic!("HTTP before validation")
            )
            .unwrap_err()
            .code()
            .as_str(),
            "invalid-input"
        );
    }
    for value in [
        json!({"profile":"travel","name":"default","argv":["cat"],"deadlineMs":25000,"stdinPiped":true}),
        json!({"profile":"travel","name":"default","argv":["cat"],"deadlineMs":25000,"stdinPiped":true,"stdinBudget":command::MAX_BYTES}),
        json!({"profile":"travel","name":"default","argv":["cat"],"deadlineMs":25000,"stdinBudget":1}),
    ] {
        assert_eq!(
            invoke_with(
                "vm.exec",
                value,
                &Base::from_static(DEFAULT_BASE),
                |_| panic!("HTTP before budget validation")
            )
            .unwrap_err()
            .code()
            .as_str(),
            "invalid-input"
        );
    }
    assert!(serde_json::from_str::<Settings>("{bad").is_err());
    assert!(serde_json::from_str::<Settings>("{}").is_err());
    assert_eq!(
        serde_json::from_str::<Settings>(r#"{"baseUrl":"https://vm.example"}"#)
            .unwrap()
            .base_url
            .as_str(),
        "https://vm.example"
    );
}
#[test]
fn transport_and_artifact_bounds_keep_fixed_failures() {
    assert_eq!(
        map_http_error(HttpError {
            code: HttpErrorCode::Denied,
            message: "private-sentinel".into()
        })
        .code()
        .as_str(),
        "http-denied"
    );
    assert_eq!(
        artifact(
            Response {
                status: 416,
                headers: vec![Header::text("content-range", "bytes */0").unwrap()],
                body: vec![]
            },
            "empty"
        )
        .unwrap(),
        json!("")
    );
    assert_eq!(
        artifact(
            Response {
                status: 200,
                headers: vec![],
                body: b"hello".to_vec()
            },
            "file"
        )
        .unwrap(),
        json!("hello")
    );
}

#[test]
fn native_invoke_reads_pipe_only_after_proposal_and_requires_valid_settings() {
    use dekopon_provider_sdk::provider::{NativeStdio, Port, invoke_native, with_port};
    use std::{
        io,
        sync::{Arc, Mutex},
    };
    struct Sink(Arc<Mutex<Vec<u8>>>);
    impl io::Write for Sink {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    struct Host {
        settings: Option<String>,
        calls: Arc<Mutex<Vec<Request>>>,
        declared: Arc<Mutex<Vec<(WorkPhase, String, Value)>>>,
    }
    impl Port for Host {
        fn declare_work(&mut self, phase: WorkPhase, capability: &str, input: &str) {
            self.declared.lock().unwrap().push((
                phase,
                capability.into(),
                serde_json::from_str(input).unwrap(),
            ));
        }
        fn now_unix_millis(&mut self) -> u64 {
            0
        }
        fn now_nanos(&mut self) -> u64 {
            0
        }
        fn fill_random(&mut self, bytes: &mut [u8]) {
            bytes.fill(0);
        }
        fn settings(&mut self) -> Option<String> {
            self.settings.clone()
        }
        fn send(&mut self, r: Request) -> Result<Response, HttpError> {
            let mut calls = self.calls.lock().unwrap();
            calls.push(r);
            Ok(if calls.len() == 1 {
                response(201, json!({"sessionId":"session-1"}))
            } else {
                response(202, json!({"outcome":"unknown","jobId":"job-1"}))
            })
        }
        fn stream(
            &mut self,
            _: dekopon_provider_sdk::provider::StreamedRequest<'_>,
        ) -> Result<dekopon_provider_sdk::provider::StreamedResponse, HttpError> {
            panic!("no asset HTTP")
        }
    }
    let (_, proposal) = proposal(&["--secret", SECRET, "travel", "--", "cat"], true);
    let wire = proposal.to_string();
    for (settings, stdin, expected) in [
        (None, b"piped".to_vec(), 1),
        (Some("{bad".into()), b"piped".to_vec(), 1),
        (
            Some(format!(r#"{{"baseUrl":"{DEFAULT_BASE}"}}"#)),
            vec![b'x'; command::MAX_BYTES],
            1,
        ),
        (
            Some(format!(r#"{{"baseUrl":"{DEFAULT_BASE}"}}"#)),
            b"piped".to_vec(),
            0,
        ),
    ] {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let output = Arc::new(Mutex::new(Vec::new()));
        let declared = Arc::new(Mutex::new(Vec::new()));
        let exit = with_port(
            Host {
                settings,
                calls: calls.clone(),
                declared: declared.clone(),
            },
            || {
                invoke_native::<Vm>(
                    "vm.exec",
                    &wire,
                    NativeStdio {
                        stdin: Some(Box::new(io::Cursor::new(stdin))),
                        stdout: Box::new(Sink(output.clone())),
                    },
                )
            },
        );
        assert_eq!(exit.status, expected, "{}", exit.stderr);
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), if expected == 0 { 2 } else { 0 });
        if expected == 0 {
            assert_eq!(
                serde_json::from_slice::<Value>(&calls[1].body).unwrap()["stdin"],
                "piped"
            );
            assert_eq!(
                serde_json::from_slice::<Value>(&output.lock().unwrap()).unwrap()["jobId"],
                "job-1"
            );
            assert_eq!(
                *declared.lock().unwrap(),
                [(
                    WorkPhase::Started,
                    "vm.job.cancel".into(),
                    json!({"jobId":"job-1"})
                )]
            );
        } else {
            assert!(output.lock().unwrap().is_empty());
            assert!(declared.lock().unwrap().is_empty());
        }
    }
    let argv = ["--secret", SECRET, "travel", "--", "cat"];
    let full_argv_bytes = argv.iter().map(|s| s.len()).sum::<usize>();
    let (_, proposal) = self::proposal(&argv, true);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let output = Arc::new(Mutex::new(Vec::new()));
    let exit = with_port(
        Host {
            settings: Some(format!(r#"{{"baseUrl":"{DEFAULT_BASE}"}}"#)),
            calls: calls.clone(),
            declared: Arc::default(),
        },
        || {
            invoke_native::<Vm>(
                "vm.exec",
                &proposal.to_string(),
                NativeStdio {
                    stdin: Some(Box::new(io::Cursor::new(vec![
                        b'x';
                        command::MAX_BYTES
                            - full_argv_bytes
                            + 1
                    ]))),
                    stdout: Box::new(Sink(output.clone())),
                },
            )
        },
    );
    assert_ne!(
        exit.status, 0,
        "argv + piped stdin must stay within the original combined limit"
    );
    assert!(
        calls.lock().unwrap().is_empty(),
        "no session before rejecting the oversized pipe"
    );
    assert!(output.lock().unwrap().is_empty());
    let calls = Arc::new(Mutex::new(Vec::new()));
    let exit = with_port(
        Host {
            settings: Some(format!(r#"{{"baseUrl":"{DEFAULT_BASE}"}}"#)),
            calls: calls.clone(),
            declared: Arc::default(),
        },
        || {
            invoke_native::<Vm>(
                "vm.artifact.read",
                &json!({"profile":"travel","name":"default","path":"shot.png"}).to_string(),
                NativeStdio {
                    stdin: None,
                    stdout: Box::new(Sink(output.clone())),
                },
            )
        },
    );
    assert_ne!(
        exit.status, 0,
        "artifact reads need the component asset grant"
    );
    assert!(calls.lock().unwrap().is_empty());
}

#[derive(Default)]
struct Log {
    requests: Vec<Request>,
    streamed: Vec<Request>,
    allocated: Vec<String>,
    reads: Vec<usize>,
    writes: Vec<usize>,
    attached: Vec<(String, Vec<u8>)>,
    released_writers: usize,
    released_bodies: usize,
}
type Shared = std::rc::Rc<std::cell::RefCell<Log>>;
struct Body {
    bytes: Vec<u8>,
    cursor: std::cell::Cell<usize>,
    log: Shared,
}
impl Drop for Body {
    fn drop(&mut self) {
        self.log.borrow_mut().released_bodies += 1;
    }
}
struct Writer {
    content_type: String,
    bytes: std::cell::RefCell<Vec<u8>>,
    attached: std::cell::Cell<bool>,
    log: Shared,
}
impl Drop for Writer {
    fn drop(&mut self) {
        if !self.attached.get() {
            self.log.borrow_mut().released_writers += 1;
        }
    }
}
struct Fake {
    log: Shared,
    artifact: Option<(u16, Vec<Header>, Vec<u8>)>,
    text: Response,
}
impl Transport for Fake {
    type Handle = Body;
    type Writer = Writer;
    fn send(&mut self, request: Request) -> Result<Response, HttpError> {
        let mut log = self.log.borrow_mut();
        log.requests.push(request);
        Ok(if log.requests.len() == 1 {
            response(201, json!({"sessionId":"session-1"}))
        } else {
            Response {
                status: self.text.status,
                headers: self.text.headers.clone(),
                body: self.text.body.clone(),
            }
        })
    }
    fn stream(&mut self, request: Request) -> Result<(u16, Vec<Header>, Body), HttpError> {
        self.log.borrow_mut().streamed.push(request);
        let (status, headers, bytes) = self.artifact.take().expect("no streamed read expected");
        Ok((
            status,
            headers,
            Body {
                bytes,
                cursor: 0.into(),
                log: self.log.clone(),
            },
        ))
    }
    fn read(&mut self, body: &Body, buffer: &mut [u8]) -> Result<usize, AssetError> {
        assert!(buffer.len() <= 65_536);
        let start = body.cursor.get();
        let n = buffer.len().min(body.bytes.len() - start);
        buffer[..n].copy_from_slice(&body.bytes[start..start + n]);
        body.cursor.set(start + n);
        self.log.borrow_mut().reads.push(n);
        Ok(n)
    }
    fn allocate(&mut self, content_type: &str) -> Result<Writer, AssetError> {
        self.log.borrow_mut().allocated.push(content_type.into());
        Ok(Writer {
            content_type: content_type.into(),
            bytes: Vec::new().into(),
            attached: false.into(),
            log: self.log.clone(),
        })
    }
    fn write_all(&mut self, writer: &Writer, bytes: &[u8]) -> Result<(), AssetError> {
        assert!(bytes.len() <= 65_536);
        self.log.borrow_mut().writes.push(bytes.len());
        writer.bytes.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
    fn attach(&mut self, writer: Writer) -> Result<(), AssetError> {
        writer.attached.set(true);
        self.log
            .borrow_mut()
            .attached
            .push((writer.content_type.clone(), writer.bytes.take()));
        Ok(())
    }
}
const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
fn image(status: u16, length: Option<u64>, bytes: Vec<u8>) -> Option<(u16, Vec<Header>, Vec<u8>)> {
    let digest = hex::encode(Sha256::digest(&bytes));
    let mut headers = vec![Header::text("sha256", digest).unwrap()];
    if let Some(length) = length {
        headers.push(Header::text("Content-Length", length.to_string()).unwrap());
    }
    Some((status, headers, bytes))
}
fn read_artifact(
    path: &str,
    artifact: Option<(u16, Vec<Header>, Vec<u8>)>,
    text: Response,
) -> (Result<Value, VmError>, Shared) {
    let log = Shared::default();
    let result = invoke_with(
        "vm.artifact.read",
        json!({"profile":"travel","name":"default","path":path}),
        &Base::from_static(DEFAULT_BASE),
        Fake {
            log: log.clone(),
            artifact,
            text,
        },
    );
    (result, log)
}

#[test]
fn image_and_mp4_artifacts_attach_full_bytes_in_64k_reads() {
    for (path, content_type, size) in [
        ("shot.png", "image/png", 150_000_usize),
        ("Photo.JPG", "image/jpeg", 65_536),
        ("page.jpeg", "image/jpeg", 7),
        ("clip.MP4", "video/mp4", 150_000),
    ] {
        let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let (result, log) = read_artifact(
            path,
            image(200, Some(size as u64), bytes.clone()),
            response(500, json!(null)),
        );
        assert_eq!(
            result.unwrap(),
            json!({"path":path,"bytes":size,"sha256":hex::encode(Sha256::digest(&bytes)),"binary":true,"attached":true})
        );
        let log = log.borrow();
        assert_eq!(log.requests.len(), 1, "only session creation is buffered");
        assert_eq!(log.streamed.len(), 1);
        let get = &log.streamed[0];
        assert_eq!(get.method, "GET");
        assert_eq!(
            get.uri,
            format!("{DEFAULT_BASE}/v1/sessions/session-1/artifacts/{path}")
        );
        assert!(get.headers.iter().all(|h| h.name != "range"));
        assert_eq!(log.allocated, [content_type]);
        assert_eq!(log.attached, [(content_type.to_owned(), bytes)]);
        assert_eq!(
            log.reads,
            (0..size)
                .step_by(65_536)
                .map(|i| (size - i).min(65_536))
                .chain([0])
                .collect::<Vec<_>>()
        );
        assert_eq!(log.writes, log.reads[..log.reads.len() - 1]);
        assert_eq!((log.released_writers, log.released_bodies), (0, 1));
    }
}

// 1x1, two frames of 100 ms, looping forever.
const ANIMATED_GIF: &[u8] = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff\
    \x21\xff\x0bNETSCAPE2.0\x03\x01\0\0\0\
    \x21\xf9\x04\0\x0a\0\0\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0\
    \x21\xf9\x04\0\x0a\0\0\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x4c\x01\0\
    \x3b";

#[test]
fn an_animated_gif_attaches_as_image_gif_with_its_bytes_unchanged() {
    for path in ["loop.gif", "Loop.GIF"] {
        let (result, log) = read_artifact(
            path,
            image(200, Some(ANIMATED_GIF.len() as u64), ANIMATED_GIF.to_vec()),
            response(500, json!(null)),
        );
        assert_eq!(result.unwrap()["attached"], true);
        assert_eq!(
            log.borrow().attached,
            [("image/gif".to_owned(), ANIMATED_GIF.to_vec())]
        );
    }
}

#[test]
fn truncated_or_corrupt_gifs_attach_nothing() {
    let size = ANIMATED_GIF.len();
    let truncated = image(200, Some(size as u64), ANIMATED_GIF[..size - 1].to_vec());
    let mut corrupt = image(200, Some(size as u64), ANIMATED_GIF.to_vec());
    corrupt.as_mut().unwrap().2[size - 1] ^= 1;
    for (artifact, code) in [
        (truncated, "artifact-length-mismatch"),
        (corrupt, "artifact-hash-mismatch"),
        (
            image(200, Some(ASSET_LIMIT + 1), ANIMATED_GIF.to_vec()),
            "asset-too-large",
        ),
    ] {
        let (result, log) = read_artifact("loop.gif", artifact, response(500, json!(null)));
        assert_eq!(result.unwrap_err().code().as_str(), code);
        assert!(log.borrow().attached.is_empty(), "{code}");
    }
}

#[test]
fn help_readme_and_skill_name_every_ending_that_attaches() {
    for (name, text) in [
        ("help", command::HELP),
        ("README", include_str!("../README.md")),
        ("skill", include_str!("../skills/vm/SKILL.md")),
    ] {
        for (extension, _) in ATTACH_TYPES {
            assert!(text.contains(extension), "{name} omits {extension}");
        }
    }
}

#[test]
fn failed_mp4_reads_attach_nothing_and_release_the_writer_and_body() {
    let limit = 8 * 1024 * 1024;
    for (artifact, code, allocated) in [
        (
            Some((
                200,
                vec![
                    Header::text("sha256", DIGEST).unwrap(),
                    Header::text("content-length", "4").unwrap(),
                ],
                vec![1; 4],
            )),
            "artifact-hash-mismatch",
            1,
        ),
        (
            image(200, Some(100), vec![1; 50]),
            "artifact-length-mismatch",
            1,
        ),
        (
            image(200, Some(50), vec![1; 100]),
            "artifact-length-mismatch",
            1,
        ),
        (
            image(404, Some(9), b"not found".to_vec()),
            "vm-bad-request",
            0,
        ),
        (image(503, None, vec![]), "vm-unavailable", 0),
        (image(200, None, vec![1; 10]), "invalid-response", 0),
        (
            image(200, Some(limit + 1), vec![1; limit as usize + 1]),
            "asset-too-large",
            0,
        ),
    ] {
        let (result, log) = read_artifact("clip.mp4", artifact, response(500, json!(null)));
        assert_eq!(result.unwrap_err().code().as_str(), code);
        let log = log.borrow();
        assert!(log.attached.is_empty(), "{code}");
        assert_eq!(log.allocated.len(), allocated, "{code}");
        assert_eq!(
            (log.released_writers, log.released_bodies),
            (allocated, 1),
            "{code}"
        );
    }
}

#[test]
fn an_artifacts_command_with_no_path_lists() {
    let (capability, input) = proposal(&["--artifacts", "--secret", SECRET, "travel"], false);
    assert_eq!(input, json!({"profile":"travel","name":"default"}));
    let log = Shared::default();
    let result = invoke_with(
        &capability,
        input,
        &Base::from_static(DEFAULT_BASE),
        Fake {
            log: log.clone(),
            artifact: None,
            text: response(200, json!(["clip.mp4"])),
        },
    )
    .unwrap();
    assert_eq!(result, json!(["clip.mp4"]));
    assert_eq!(log.borrow().requests.len(), 2);
}

#[test]
fn invalid_mp4_inputs_refuse_before_session_creation() {
    for value in [
        json!({"profile":null,"name":"default","path":"clip.mp4"}),
        json!({"profile":"travel","name":null,"path":"clip.mp4"}),
        json!({"profile":"travel","name":"default","path":"dir/clip.mp4"}),
        json!({"profile":"travel","name":"default","path":null}),
    ] {
        assert_eq!(
            invoke_with(
                "vm.artifact.read",
                value,
                &Base::from_static(DEFAULT_BASE),
                |_| panic!("HTTP before validation")
            )
            .unwrap_err()
            .code()
            .as_str(),
            "invalid-input"
        );
    }
}

#[test]
fn other_artifact_paths_keep_the_ranged_text_or_metadata_read() {
    let text = Response {
        status: 200,
        headers: vec![],
        body: b"hello".to_vec(),
    };
    let (result, log) = read_artifact("notes.txt", None, text);
    assert_eq!(result.unwrap(), json!("hello"));
    let binary = Response {
        status: 206,
        headers: vec![
            Header::text("content-range", "bytes 0-65536/200000").unwrap(),
            Header::text("sha256", DIGEST).unwrap(),
        ],
        body: vec![0xff; 65_537],
    };
    for path in ["shot.webp", "shot.png.txt", "clip.mp4.txt", "png", "blob"] {
        let (result, log) = read_artifact(
            path,
            None,
            Response {
                status: binary.status,
                headers: binary.headers.clone(),
                body: binary.body.clone(),
            },
        );
        assert_eq!(
            result.unwrap(),
            json!({"path":path,"bytes":200000,"sha256":DIGEST,"binary":true})
        );
        let log = log.borrow();
        assert!(log.streamed.is_empty() && log.allocated.is_empty());
        assert!(
            log.requests[1]
                .headers
                .iter()
                .any(|h| h.name == "range" && h.value == b"bytes=0-65536")
        );
    }
    let log = log.borrow();
    assert!(log.streamed.is_empty() && log.allocated.is_empty());
}

#[test]
fn model_origin_controls_are_absent_and_rejected() {
    for capability in provider::manifest::<Vm>().unwrap().capabilities {
        let properties = capability.input_schema["properties"].as_object();
        for key in ["baseUrl", "base_url", "endpoint", "url", "apiUrl"] {
            assert!(properties.is_none_or(|properties| !properties.contains_key(key)));
            let mut value = match capability.id.as_str() {
                "vm.exec" => {
                    json!({"profile":"test","name":"default","argv":["pwd"],"deadlineMs":25000})
                }
                "vm.job.get" | "vm.job.cancel" => json!({"jobId":"job-1"}),
                "vm.artifact.read" => json!({"profile":"test","name":"default","path":"shot.png"}),
                "vm.session.list" => json!({}),
                "vm.session.close" => json!({"name":"default"}),
                _ => unreachable!(),
            };
            value[key] = json!("https://other.example.test");
            let native = dekopon_provider_sdk_testkit::Native::<Vm>::new()
                .settings(json!({"baseUrl": DEFAULT_BASE}));
            let output = native.call(capability.id.as_str(), &value.to_string());
            assert_ne!(output.status, 0);
            assert!(native.requests().is_empty());
        }
    }
    assert!(
        serde_json::from_value::<ArtifactInput>(
            json!({"profile":"test","name":"default","path":"shot.png"})
        )
        .is_ok()
    );
    for flag in ["--base-url", "--baseUrl", "--endpoint", "--url"] {
        assert!(!matches!(
            command(
                &[
                    flag,
                    "https://other.example.test",
                    "--secret",
                    SECRET,
                    "test",
                    "--",
                    "pwd"
                ],
                false
            ),
            CommandRunOutcome::Proposed { .. }
        ));
    }
}

#[test]
fn a_wait_proposal_carries_the_bound_in_seconds() {
    for (seconds, n) in [("1", 1), ("20", 20), ("25", 25)] {
        assert_eq!(
            proposal(
                &["--job", "job-1", "--wait", seconds, "--secret", SECRET],
                false
            ),
            (
                "vm.job.get".into(),
                json!({"jobId":"job-1","waitSeconds":n})
            )
        );
    }
}

#[test]
fn a_wait_outside_one_to_twenty_five_whole_seconds_is_refused_before_http() {
    for wait in ["0", "26", "ten", "", "-1", "1.5", "+5", "4294967297"] {
        assert!(
            matches!(
                command(&["--job", "job-1", "--wait", wait, "--secret", SECRET], false),
                CommandRunOutcome::Failed { error } if error.code == "usage"
            ),
            "{wait:?}"
        );
    }
    for args in [
        vec![
            "--job", "job-1", "--wait", "5", "--wait", "5", "--secret", SECRET,
        ],
        vec!["--job", "job-1", "--secret", SECRET, "--wait"],
        vec!["--wait", "5", "--secret", SECRET, "travel", "--", "pwd"],
        vec!["--artifacts", "--wait", "5", "--secret", SECRET, "travel"],
    ] {
        assert!(
            matches!(
                command(&args, false),
                CommandRunOutcome::Failed { error } if error.code == "usage"
            ),
            "{args:?}"
        );
    }
    for wait in [json!(0), json!(26), json!(20_000), json!(null), json!("5")] {
        assert_eq!(
            invoke_with(
                "vm.job.get",
                json!({"jobId":"job-1","waitSeconds":wait}),
                &Base::from_static(DEFAULT_BASE),
                |_| panic!("HTTP before validation")
            )
            .unwrap_err()
            .code()
            .as_str(),
            "invalid-input",
            "{wait}"
        );
    }
}

#[test]
fn the_help_names_wait_and_the_jails_own_browse_help() {
    for flag in ["--help", "-h"] {
        let CommandRunOutcome::Rendered {
            stdout,
            stderr,
            status: 0,
        } = command(&[flag], false)
        else {
            panic!("expected rendered help for {flag}")
        };
        assert_eq!((stdout.as_str(), stderr.as_str()), (command::HELP, ""));
    }
    assert!(command::HELP.contains("\nssh --job JOBID [--wait SECONDS] [--secret DRN]\n"));
    assert!(command::HELP.contains("\njail tools: `browse --help`"));
    assert!(command::HELP.contains("; `ffmpeg` and `node` are there too.\n"));
    assert!(command::USAGE.contains(" ssh --job JOBID [--wait SECONDS] [--secret DRN]\n"));
}

#[test]
fn a_bare_drn_secret_path_is_proposed_as_the_bearer_secret() {
    let (capability, _) = proposal(
        &["--job", "job-1", "--secret", "drn:secret:vm/token"],
        false,
    );
    assert_eq!(capability, "vm.job.get");
}

#[test]
fn omitted_secret_leaves_each_command_proposal_unbound() {
    for (args, expected_capability, expected_input) in [
        (
            &["travel", "--", "pwd"][..],
            "vm.exec",
            json!({"name":"default","profile":"travel","argv":["pwd"],"deadlineMs":25000}),
        ),
        (&["--job", "job-1"], "vm.job.get", json!({"jobId":"job-1"})),
        (
            &["--artifacts", "travel"],
            "vm.artifact.read",
            json!({"name":"default","profile":"travel"}),
        ),
        (&["--list"], "vm.session.list", json!({})),
        (&["--close"], "vm.session.close", json!({"name":"default"})),
        (
            &["--close", "--session", "work"],
            "vm.session.close",
            json!({"name":"work"}),
        ),
    ] {
        let CommandRunOutcome::Proposed {
            capability,
            input,
            secret_use,
        } = command(args, false)
        else {
            panic!("expected proposal for {args:?}");
        };
        assert_eq!(capability.as_str(), expected_capability);
        assert_eq!(input, expected_input);
        assert_eq!(secret_use, None);
    }
    for (flag, capability, input) in [
        ("--list", "vm.session.list", json!({})),
        ("--close", "vm.session.close", json!({"name":"default"})),
    ] {
        assert_eq!(
            proposal(&[flag, "--secret", SECRET], false),
            (capability.into(), input)
        );
    }
}

#[test]
fn malformed_session_commands_return_the_exit_two_usage_failure() {
    for argv in [
        &["--list", "--session", "default"][..],
        &["--list", "--list"],
        &["--close", "--close"],
        &["--close", "--list"],
        &["--job", "job-1", "--close"],
        &["--artifacts", "travel", "--list"],
        &["--list", "travel"],
        &["--close", "--", "pwd"],
        &["--close", "--timeout", "5"],
        &["--close", "--wait", "5"],
        &["--close", "--session"],
        &["--close", "--session", "../other"],
    ] {
        let CommandRunOutcome::Failed { error } = command(argv, false) else {
            panic!("expected usage for {argv:?}");
        };
        assert_eq!(error.code, Code::USAGE.as_str());
        assert_eq!(error.message, command::USAGE);
    }
    assert_eq!(Code::USAGE.status().get(), 2);
}

#[test]
fn native_list_renders_ready_pending_and_down_without_session_ids() {
    let base = Base::parse(DEFAULT_BASE).unwrap();
    let result = invoke_with("vm.session.list", json!({}), &base, |request: Request| {
        assert_eq!(request.method, "GET");
        assert_eq!(request.uri, format!("{DEFAULT_BASE}/v1/sessions"));
        assert!(request.headers.is_empty());
        Ok(response(
            200,
            json!([
                {"sessionId":"session-1","name":"default","profile":"travel","state":"ready"},
                {"sessionId":"session-2","name":"work","profile":"travel","state":"pending"},
                {"sessionId":"session-3","name":"old","profile":"travel","state":"down","reason":"idle"}
            ]),
        ))
    })
    .unwrap();
    assert_eq!(
        result,
        json!([
            {"name":"default","profile":"travel","state":"ready"},
            {"name":"work","profile":"travel","state":"pending"},
            {"name":"old","profile":"travel","state":"down","reason":"idle"}
        ])
    );
}

#[test]
fn native_close_resolves_the_name_and_only_accepts_204() {
    let origin = format!("{DEFAULT_BASE}/runner/api");
    let base = Base::parse(&format!("{origin}/")).unwrap();
    for (status, body, expected_error) in [
        (204, Value::Null, None),
        (200, Value::Null, Some("vm-failed")),
        (
            404,
            json!({"error":"unknown_session", "detail":"private-sentinel"}),
            Some("vm-unknown-session"),
        ),
        (
            502,
            json!({"error":"session_delete_failed"}),
            Some("vm-session-delete-failed"),
        ),
        (
            504,
            json!({"error":"session_delete_timeout"}),
            Some("vm-session-delete-timeout"),
        ),
        (401, json!("private-sentinel"), Some("vm-unauthorized")),
        (503, json!("private-sentinel"), Some("vm-unavailable")),
    ] {
        let mut requests = Vec::new();
        let result = invoke_with(
            "vm.session.close",
            json!({"name":"work"}),
            &base,
            |request: Request| {
                requests.push(request);
                Ok(if requests.len() == 1 {
                    response(
                        200,
                        json!([
                            {"sessionId":"session-1","name":"default","profile":"travel","state":"ready"},
                            {"sessionId":"session-2","name":"work","profile":"travel","state":"pending"}
                        ]),
                    )
                } else {
                    response(status, body.clone())
                })
            },
        );
        match expected_error {
            Some(expected) => {
                let error = result.unwrap_err();
                assert_eq!(error.code().as_str(), expected);
                assert_eq!(error.to_string(), expected);
            }
            None => assert_eq!(result.unwrap(), json!({"name":"work","state":"closed"})),
        }
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].uri, format!("{origin}/v1/sessions"));
        assert_eq!(requests[1].method, "DELETE");
        assert_eq!(requests[1].uri, format!("{origin}/v1/sessions/session-2"));
        assert!(requests.iter().all(|r| r.headers.is_empty()));
    }
}

#[test]
fn native_close_targets_the_live_row_over_a_terminating_namesake() {
    let origin = format!("{DEFAULT_BASE}/runner/api");
    let base = Base::parse(&origin).unwrap();
    for live_state in ["ready", "pending"] {
        let mut requests = Vec::new();
        let closed = invoke_with(
            "vm.session.close",
            json!({"name":"default"}),
            &base,
            |request: Request| {
                requests.push(request);
                Ok(if requests.len() == 1 {
                    response(
                        200,
                        json!([
                            {"sessionId":"session-1","name":"default","profile":"travel","state":"down","reason":"idle"},
                            {"sessionId":"session-2","name":"default","profile":"travel","state":live_state}
                        ]),
                    )
                } else {
                    response(204, Value::Null)
                })
            },
        )
        .unwrap();
        assert_eq!(closed, json!({"name":"default","state":"closed"}));
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].uri, format!("{origin}/v1/sessions"));
        assert_eq!(requests[1].method, "DELETE");
        assert_eq!(requests[1].uri, format!("{origin}/v1/sessions/session-2"));
    }
}

#[test]
fn close_selection_requires_one_row_in_the_preferred_state() {
    let reservations = |states: &[&str]| {
        states
            .iter()
            .enumerate()
            .map(|(index, state)| {
                json!({"sessionId":format!("session-{index}"),"name":"default","profile":"travel","state":state})
            })
            .collect::<Vec<_>>()
    };
    for (states, expected) in [
        (&["down"][..], Ok("session-0")),
        (&["down", "down"], Err("invalid-response")),
        (&["down", "ready", "pending"], Err("invalid-response")),
        (&["draining"], Err("invalid-response")),
    ] {
        let sessions = list_sessions(response(200, json!(reservations(states)))).unwrap();
        assert_eq!(
            close_session_id(&sessions, "default").map_err(|error| error.code().as_str()),
            expected
        );
    }
}

#[test]
fn native_session_verbs_tolerate_unknown_state_and_reason_strings() {
    let base = Base::parse(DEFAULT_BASE).unwrap();
    let sessions = json!([
        {"sessionId":"session-1","name":"default","profile":"travel","state":"ready"},
        {"sessionId":"session-2","name":"future","profile":"travel","state":"draining"},
        {"sessionId":"session-3","name":"old","profile":"travel","state":"down","reason":"future_reason"}
    ]);
    let listed = invoke_with("vm.session.list", json!({}), &base, |request: Request| {
        assert_eq!(request.method, "GET");
        Ok(response(200, sessions.clone()))
    })
    .unwrap();
    assert_eq!(
        listed,
        json!([
            {"name":"default","profile":"travel","state":"ready"},
            {"name":"future","profile":"travel","state":"unknown"},
            {"name":"old","profile":"travel","state":"down","reason":"unknown"}
        ])
    );

    let closed = invoke_with(
        "vm.session.close",
        json!({"name":"default"}),
        &base,
        |request: Request| {
            if request.method == "GET" {
                Ok(response(200, sessions.clone()))
            } else {
                assert_eq!(request.method, "DELETE");
                assert_eq!(request.uri, format!("{DEFAULT_BASE}/v1/sessions/session-1"));
                Ok(response(204, Value::Null))
            }
        },
    )
    .unwrap();
    assert_eq!(closed, json!({"name":"default","state":"closed"}));
}

#[test]
fn native_close_never_deletes_for_a_missing_name_or_unsafe_id() {
    let base = Base::parse(DEFAULT_BASE).unwrap();
    for (name, id, expected) in [
        ("missing", "session-1", "vm-unknown-session"),
        ("default", "../session-1", "invalid-response"),
    ] {
        let error = invoke_with(
            "vm.session.close",
            json!({"name":name}),
            &base,
            |request: Request| {
                assert_eq!(request.method, "GET");
                Ok(response(
                    200,
                    json!([{"sessionId":id,"name":"default","profile":"travel","state":"ready"}]),
                ))
            },
        )
        .unwrap_err();
        assert_eq!(error.to_string(), expected);
    }
}

#[test]
fn counted_session_quota_preserves_the_error_code_and_formats_only_counts() {
    for (body, message) in [
        (
            json!({"outcome":"not_executed","reason":"quota","sessionsInUse":1,"maxSessions":1,"detail":"private-sentinel"}),
            "could not reach host: you're at 1 of 1 running instance allowed. close another session to use another host",
        ),
        (
            json!({"outcome":"not_executed","reason":"quota","sessionsInUse":2,"maxSessions":2}),
            "could not reach host: you're at 2 of 2 running instances allowed. close another session to use another host",
        ),
        (
            json!({"outcome":"not_executed","reason":"quota","maxSessions":1}),
            "vm-quota",
        ),
    ] {
        let error = status_error(&response(400, body));
        assert_eq!(error.code().as_str(), "vm-quota");
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn a_cancel_proposes_only_the_job_and_refuses_every_other_option() {
    assert_eq!(
        proposal(&["--cancel", "job-1", "--secret", SECRET], false),
        ("vm.job.cancel".into(), json!({"jobId":"job-1"}))
    );
    for argv in [
        &["--cancel"][..],
        &["--cancel", "../job"],
        &["--cancel", "job-1", "--wait", "5"],
        &["--cancel", "job-1", "--session", "default"],
        &["--cancel", "job-1", "--timeout", "5"],
        &["--cancel", "job-1", "travel"],
        &["--cancel", "job-1", "--", "pwd"],
        &["--cancel", "job-1", "--job", "job-2"],
        &["--cancel", "job-1", "--close"],
        &["--cancel", "job-1", "--cancel", "job-2"],
    ] {
        let CommandRunOutcome::Failed { error } = command(argv, false) else {
            panic!("expected usage for {argv:?}");
        };
        assert_eq!(error.code, Code::USAGE.as_str());
    }
}

#[test]
fn a_cancel_sends_one_delete_and_reads_each_answer_plainly() {
    let base = Base::from_static(DEFAULT_BASE);
    for (status, body, expected) in [
        (
            200,
            json!({"state":"cancelled"}),
            Ok(json!({"state":"cancelled"})),
        ),
        (
            200,
            json!({"state":"finished"}),
            Ok(json!({"state":"finished"})),
        ),
        (404, json!({"error":"unknown_job"}), Err("vm-unknown-job")),
        (502, json!({}), Err("vm-cancel-unsupported")),
        (401, json!({}), Err("vm-unauthorized")),
        (409, json!({}), Err("vm-conflict")),
    ] {
        let mut calls = Vec::new();
        let result = invoke_with("vm.job.cancel", json!({"jobId":"job-7"}), &base, |r| {
            calls.push(r);
            Ok(response(status, body.clone()))
        });
        assert_eq!(
            result.as_ref().map_err(|e| e.code().as_str()),
            expected.as_ref().map_err(|e| *e)
        );
        assert_eq!(calls.len(), 1, "{status}");
        assert_eq!(calls[0].method, "DELETE");
        assert_eq!(calls[0].uri, format!("{DEFAULT_BASE}/v1/jobs/job-7"));
        assert!(calls[0].body.is_empty());
    }
    let error = |status| {
        invoke_with("vm.job.cancel", json!({"jobId":"job-7"}), &base, |_| {
            Ok(response(status, json!({})))
        })
        .unwrap_err()
        .to_string()
    };
    assert!(error(404).contains("no job has that ID"));
    assert!(error(502).contains("the command runs on"));
    for input in [
        json!({}),
        json!({"jobId":""}),
        json!({"jobId":"../job"}),
        json!({"jobId":"job-7","name":"default"}),
    ] {
        let mut calls = 0;
        let refused = invoke_with("vm.job.cancel", input, &base, |_| {
            calls += 1;
            Ok(response(200, json!({"state":"cancelled"})))
        });
        assert_eq!(refused.unwrap_err().code().as_str(), "invalid-input");
        assert_eq!(calls, 0);
    }
}

#[test]
fn only_an_unknown_exec_with_a_job_id_is_left_running_and_only_a_terminal_read_is_finished() {
    assert_eq!(
        running_job(&json!({"outcome":"unknown","jobId":"job-1"})).as_deref(),
        Some("job-1")
    );
    for answer in [
        json!({"outcome":"unknown"}),
        json!({"outcome":"unknown","jobId":"../job"}),
        json!({"outcome":"unknown","jobId":7}),
        json!({"outcome":"executed","jobId":"job-1","exitCode":0}),
        json!({"outcome":"not_executed","jobId":"job-1"}),
    ] {
        assert_eq!(running_job(&answer), None, "{answer}");
    }
    assert!(finished(&json!({"outcome":"executed","exitCode":0})));
    assert!(finished(
        &json!({"outcome":"not_executed","reason":"unknown"})
    ));
    for answer in [
        json!({"state":"running"}),
        json!({"outcome":"unknown","jobId":"job-1"}),
        json!({}),
    ] {
        assert!(!finished(&answer), "{answer}");
    }
}

#[test]
fn help_readme_skill_and_policies_say_how_to_cancel_and_that_the_files_stay() {
    for (name, text) in [
        ("help", command::HELP),
        ("README", include_str!("../README.md")),
        ("skill", include_str!("../skills/vm/SKILL.md")),
    ] {
        for needle in [
            "--cancel",
            "cancelled",
            "finished",
            "vm-unknown-job",
            "vm-cancel-unsupported",
            "files",
        ] {
            assert!(text.contains(needle), "{name} omits {needle}");
        }
    }
    assert!(command::USAGE.contains("ssh --cancel JOBID"));
    assert!(include_str!("../examples/policies.cedar").contains("vm.job.cancel"));
}

const LOGIN: &str = "persona=drn:secret:site/buyer";

#[test]
fn one_and_two_preconditions_are_proposed_with_the_runners_secret() {
    for (args, expected) in [
        (
            &[
                "--secret",
                SECRET,
                "--precondition",
                LOGIN,
                "qa",
                "--",
                "pwd",
            ][..],
            &[("persona", "drn:secret:site/buyer")][..],
        ),
        (
            &[
                "--precondition",
                LOGIN,
                "qa",
                "--precondition",
                "Slot_2-b=drn:secret:site/seller",
                "--secret",
                SECRET,
                "--",
                "pwd",
            ],
            &[
                ("persona", "drn:secret:site/buyer"),
                ("Slot_2-b", "drn:secret:site/seller"),
            ],
        ),
    ] {
        let CommandRunOutcome::Proposed {
            capability,
            input,
            secret_use,
        } = command(args, false)
        else {
            panic!("expected proposal for {args:?}")
        };
        assert_eq!(capability.as_str(), "vm.exec");
        assert_eq!(
            input,
            json!({"name":"default","profile":"qa","argv":["pwd"],"deadlineMs":25000})
        );
        assert_eq!(
            secret_use,
            Some(SecretUseProposal::VmPreconditions {
                secret: SECRET.parse().unwrap(),
                preconditions: expected
                    .iter()
                    .map(|(name, secret)| VmPrecondition {
                        name: (*name).into(),
                        secret: secret.parse().unwrap(),
                    })
                    .collect(),
            })
        );
    }
}

#[test]
fn a_refused_precondition_says_everything_to_fix() {
    use command::{
        PRECONDITION_FORM as FORM, PRECONDITION_REPEATED as REPEATED,
        PRECONDITION_SECRET as NEEDS_SECRET, PRECONDITION_SLOT as SLOT,
    };
    let refusal = |args: &[&str]| {
        let CommandRunOutcome::Failed { error } = command(args, false) else {
            panic!("expected usage for {args:?}")
        };
        assert_eq!(error.code, Code::USAGE.as_str());
        error.message
    };
    let exec = |options: &[&str]| refusal(&[options, &["qa", "--", "pwd"]].concat());
    assert_eq!(exec(&["--precondition", LOGIN]), NEEDS_SECRET);
    assert_eq!(
        exec(&[
            "--secret",
            SECRET,
            "--precondition",
            LOGIN,
            "--precondition",
            "persona=drn:secret:site/seller",
        ]),
        REPEATED
    );
    let long = format!("{}=drn:secret:site/buyer", "a".repeat(256));
    for malformed in [
        "persona",
        "drn:secret:site/buyer",
        "=drn:secret:site/buyer",
        "persona=",
        "persona=buyer",
        "per.sona=drn:secret:site/buyer",
        "../persona=drn:secret:site/buyer",
        long.as_str(),
    ] {
        assert_eq!(
            exec(&["--secret", SECRET, "--precondition", malformed]),
            SLOT,
            "{malformed}"
        );
    }
    assert_eq!(refusal(&["--secret", SECRET, "--precondition"]), SLOT);
    assert_eq!(
        exec(&[
            "--precondition",
            LOGIN,
            "--precondition",
            LOGIN,
            "--precondition",
            "persona"
        ]),
        [SLOT, REPEATED, NEEDS_SECRET].concat()
    );
    for form in [
        &["--job", "job-1"][..],
        &["--job", "job-1", "--wait", "5"],
        &["--cancel", "job-1"],
        &["--artifacts", "qa"],
        &["--artifacts", "qa", "shot.png"],
        &["--list"],
        &["--close"],
        &["--close", "--session", "work"],
    ] {
        for login in [
            &["--precondition", LOGIN][..],
            &["--secret", SECRET, "--precondition", LOGIN],
        ] {
            assert_eq!(refusal(&[form, login].concat()), FORM, "{form:?}");
        }
    }
}

#[test]
fn a_precondition_after_the_dashes_belongs_to_the_command_in_the_vm() {
    let (_, input) = proposal(
        &["--secret", SECRET, "qa", "--", "run", "--precondition", "x"],
        false,
    );
    assert_eq!(input["argv"], json!(["run", "--precondition", "x"]));
}

#[test]
fn only_a_denied_exec_passes_on_the_hosts_reason() {
    let reason = "persona: login expired before exec (retryable=true)";
    let base = Base::from_static(DEFAULT_BASE);
    let exec = json!({"profile":"qa","name":"default","argv":["pwd"],"deadlineMs":25000});
    let denied = |capability: &str, input: &Value, passes: usize, code| {
        let mut calls = 0;
        let error = invoke_with(capability, input.clone(), &base, |_| {
            calls += 1;
            if calls <= passes {
                return Ok(response(201, json!({"sessionId":"session-1"})));
            }
            Err(HttpError {
                code,
                message: reason.into(),
            })
        })
        .unwrap_err();
        assert_eq!(calls, passes + 1);
        (error.code().as_str(), error.to_string())
    };
    // Either request of a command can be the one the host refuses.
    for passes in [0, 1] {
        assert_eq!(
            denied("vm.exec", &exec, passes, HttpErrorCode::Denied),
            ("http-denied", format!("http-denied: {reason}"))
        );
        assert_eq!(
            denied("vm.exec", &exec, passes, HttpErrorCode::HostCallLimit),
            ("http-denied", "http-denied".into())
        );
    }
    assert_eq!(
        denied(
            "vm.job.get",
            &json!({"jobId":"job-1"}),
            0,
            HttpErrorCode::Denied
        ),
        ("http-denied", "http-denied".into())
    );
}

#[test]
fn help_and_skill_say_what_trips_an_agent_starting_a_vm_with_a_login() {
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    for (name, text) in [
        ("help", flat(command::HELP)),
        ("skill", flat(include_str!("../skills/vm/SKILL.md"))),
    ] {
        for needle in [
            "--precondition SLOT=DRN",
            "/run/preconditions/SLOT",
            "every reason it couldn't",
            "the runner's secret",
            "even when it is the default",
            "only if the VM is started with it",
            "`browse --help` included",
            "both flags on the first command",
            "at most five minutes, so log in at once",
            "To switch persona, close the session",
        ] {
            let needle = if name == "help" {
                needle.replace('`', "").replace("it is the", "that is the")
            } else {
                needle.to_owned()
            };
            assert!(text.contains(&needle), "{name} omits {needle}");
        }
    }
    assert!(command::USAGE.contains("[--secret DRN [--precondition SLOT=DRN]...]"));
    // The help's example runs as printed.
    let example = command::HELP
        .lines()
        .find_map(|line| line.strip_prefix("  ssh "))
        .unwrap();
    let CommandRunOutcome::Proposed { secret_use, .. } =
        command(&example.split(' ').collect::<Vec<_>>(), false)
    else {
        panic!("{example:?} did not propose")
    };
    assert!(matches!(
        secret_use,
        Some(SecretUseProposal::VmPreconditions { preconditions, .. }) if preconditions.len() == 1
    ));
}
