//! The built component behind a real broker, set up from `examples/`, with a stub runner on
//! loopback that answers as vm-runner's `openapi.yaml` and README say.

use async_trait::async_trait;
use dekopon_broker::{
    AgentCredentials, AuthenticatedContext, Broker, BrokerLimits, ConstraintCatalog, ConstraintSet,
    IdentityDirectory, InvocationRequest, IssuedToken, PolicyEngine, PolicyWorld, SecretCatalog,
    SecretMaterial, SecretResolutionError, SecretResolver, SecretUseBinding, VmLoginError,
};
use dekopon_broker_host::{
    BrokerHostLimits, BrokerHostOptions, BrokerProviderRegistry, CommandRunOutcome,
    CompiledCacheMode, asset::AssetInputs,
};
use dekopon_broker_protocol::{
    AssetEncoding, AssetRow, ChatScopeClaim, ChatTransportKind, Conversation, ConversationKind,
    Streams, TraceParent, Trigger,
};
use dekopon_capability::{HttpPathRule, InvocationOutcome};
use dekopon_core::{Actor, SecretBytes, SecretDrn, SecretSinkKind};
use dekopon_http_host::asset::AssetDirectory;
use dekopon_storage_host::{StorageHost, StorageLimits};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::PathBuf,
    sync::{Arc, Mutex, atomic::AtomicU64, atomic::Ordering},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const SECRET: &str = "drn:secret:vm/token";
const TOKEN: &str = "broker-only-test-token";
pub const BUYER: &str = "drn:secret:site/buyer";
pub const SELLER: &str = "drn:secret:site/seller";
/// A login that expires a second after it is signed.
pub const BRIEF: &str = "drn:secret:site/brief";
/// A login the agent lists and the secret map binds, but no policy permits.
pub const UNGRANTED: &str = "drn:secret:site/admin";

fn logins() -> impl Iterator<Item = SecretDrn> {
    [BUYER, SELLER, BRIEF, UNGRANTED]
        .map(|login| login.parse().unwrap())
        .into_iter()
}

/// The token the test broker signs for a login, and for the one site it is good at.
pub fn login_token(login: &str, site: Option<&str>) -> String {
    format!("signed-for-{login}-at-{}", site.unwrap_or("its-own-site"))
}
/// A profile the runner lists and the broker's policy lets nobody start.
pub const FENCED: &str = "fenced";
const EXAMPLE: &str = include_str!("../../examples/broker.yaml");
const POLICIES: &str = include_str!("../../examples/policies.cedar");

#[derive(Debug)]
struct Resolver;

#[async_trait]
impl SecretResolver for Resolver {
    async fn resolve(&self, _: &SecretDrn) -> Result<SecretMaterial, SecretResolutionError> {
        Ok(SecretMaterial::new(TOKEN.as_bytes().to_vec()))
    }
    /// Every login here is good for the sites of one family.
    fn check_vm_site(&self, secret: &SecretDrn, site: Option<&str>) -> Result<(), VmLoginError> {
        match site {
            Some(site) if !site.ends_with(".site.example") => Err(VmLoginError::OutsideFamily {
                secret: secret.clone(),
                domain: "site.example".into(),
            }),
            Some(_) | None => Ok(()),
        }
    }
    async fn vm_login(
        &self,
        secret: &SecretDrn,
        site: Option<&str>,
    ) -> Result<IssuedToken, VmLoginError> {
        let lifetime = if secret.as_str() == BRIEF { 1 } else { 300 };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        Ok(IssuedToken {
            token: SecretBytes::new(login_token(secret.as_str(), site).into_bytes()),
            jti: format!("id-of-{secret}"),
            exp: now.as_secs() + lifetime,
        })
    }
}

pub fn component() -> PathBuf {
    std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .expect("build the component with provider-workflows/build.sh first")
        .into()
}

fn context() -> AuthenticatedContext {
    AuthenticatedContext::attested_chat(
        "example-caller".parse().unwrap(),
        Actor::Agent {
            agent: "example-agent".parse().unwrap(),
        },
        "gateway".parse().unwrap(),
        "drn:slack:user:example:user".parse().unwrap(),
        ChatScopeClaim {
            level: None,
            participant: None,
            github: None,
            transport: "chat".parse().unwrap(),
            kind: ChatTransportKind::Slack,
            conversation: Conversation {
                kind: ConversationKind::Thread,
                container: Some("t0123abc".into()),
                id: "c0123abc".into(),
                thread: Some("1712345678.000100".into()),
            },
            trigger: Trigger::Message,
            delivery: None,
        },
    )
    .unwrap()
}

/// One request the runner got.
#[derive(Clone, Debug)]
pub struct Seen {
    pub method: String,
    /// Path and query as they were on the wire.
    pub target: String,
    pub head: String,
    pub body: Vec<u8>,
}

impl Seen {
    pub fn line(&self) -> String {
        format!("{} {}", self.method, self.target)
    }
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

pub struct Answer {
    status: u16,
    headers: Vec<(&'static str, String)>,
    length: Option<usize>,
    body: Vec<u8>,
    /// The connection closes with no answer, as when the runner is restarted.
    lost: bool,
}

impl Answer {
    pub fn lost() -> Self {
        Self {
            lost: true,
            ..Self::empty()
        }
    }
    pub fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            headers: vec![("content-type", "application/json; charset=utf-8".into())],
            length: None,
            body: body.to_string().into_bytes(),
            lost: false,
        }
    }
    pub fn empty() -> Self {
        Self {
            status: 204,
            headers: Vec::new(),
            length: None,
            body: Vec::new(),
            lost: false,
        }
    }
    pub fn file(bytes: &[u8]) -> Self {
        use sha2::Digest as _;
        Self {
            status: 200,
            headers: vec![
                ("content-type", "application/octet-stream".into()),
                ("sha256", hex::encode(sha2::Sha256::digest(bytes))),
            ],
            length: None,
            body: bytes.to_vec(),
            lost: false,
        }
    }
    /// Says it has `length` bytes and sends what it has.
    pub fn claiming(mut self, length: usize) -> Self {
        self.length = Some(length);
        self
    }
    pub fn with_body(mut self, body: &[u8]) -> Self {
        self.body = body.to_vec();
        self
    }
    fn write(&self, stream: &mut TcpStream) {
        if self.lost {
            return;
        }
        let mut head = format!("HTTP/1.1 {} X\r\nConnection: close\r\n", self.status);
        for (name, value) in &self.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        if self.status != 204 {
            let length = self.length.unwrap_or(self.body.len());
            head.push_str(&format!("Content-Length: {length}\r\n"));
        }
        head.push_str("\r\n");
        // The broker hangs up on an answer it refuses, so a failed write is its business.
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&self.body);
    }
}

/// `{"outcome":"executed",…}` as the runner writes it.
pub fn executed(exit_code: i32, stdout: &str, stderr: &str) -> Value {
    json!({"outcome":"executed","exitCode":exit_code,"stdout":stdout,"stderr":stderr,"truncated":false,"timedOut":false})
}

pub fn refused(reason: &str, message: &str) -> Value {
    json!({"outcome":"not_executed","reason":reason,"message":message,"truncated":false})
}

fn read_request(stream: &mut TcpStream) -> Seen {
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut chunk = [0; 65_536];
    let end = loop {
        if let Some(at) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break at + 4;
        }
        let read = stream.read(&mut chunk).unwrap();
        assert_ne!(read, 0, "the head was cut off");
        bytes.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8(bytes[..end].to_vec()).unwrap();
    let length = head
        .to_ascii_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length: ")?.parse().ok())
        .unwrap_or(0);
    let mut body = bytes[end..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut chunk).unwrap();
        assert_ne!(read, 0, "the body was cut off");
        body.extend_from_slice(&chunk[..read]);
    }
    let mut line = head.lines().next().unwrap().split(' ');
    Seen {
        method: line.next().unwrap().into(),
        target: line.next().unwrap().into(),
        head,
        body,
    }
}

/// What a call left behind.
pub struct Ran {
    pub status: u8,
    pub stdout: String,
    pub stderr: String,
    /// Content type and bytes.
    pub attached: Vec<(String, Vec<u8>)>,
}

pub struct Lab {
    pub broker: Broker,
    pub seen: Arc<Mutex<Vec<Seen>>>,
    pub assets: AssetDirectory,
    calls: AtomicU64,
    chat: Vec<(String, Vec<u8>)>,
    _root: tempfile::TempDir,
}

impl Lab {
    pub async fn new(answer: impl Fn(&Seen) -> Answer + Send + 'static) -> Self {
        Self::with_settings(json!({}), answer).await
    }

    pub async fn with_settings(
        settings: Value,
        answer: impl Fn(&Seen) -> Answer + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let authority = listener.local_addr().unwrap().to_string();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let request = read_request(&mut stream);
                record.lock().unwrap().push(request.clone());
                let bearer = format!("authorization: bearer {TOKEN}\r\n");
                let head = request.head.to_ascii_lowercase();
                if head.matches("authorization:").count() != 1 || !head.contains(&bearer) {
                    Answer::json(401, json!({"error":"unauthorized","reason":"malformed"}))
                } else {
                    answer(&request)
                }
                .write(&mut stream);
            }
        });
        Self::against(&authority, settings, seen).await
    }

    /// A broker with the example's grants, limits, bindings and policy for the runner at
    /// `authority`.
    pub async fn against(authority: &str, settings: Value, seen: Arc<Mutex<Vec<Seen>>>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        let example: Value = serde_yaml_ng::from_str(EXAMPLE).unwrap();
        let mut provider_settings = json!({"baseUrl": format!("http://{authority}/runner/")});
        merge(&mut provider_settings, &settings);
        // As the example says for a deployment without a workspace.
        let workspace = settings["workspace"] != json!(false);
        let limits = &example["hostLimits"];
        // Two that store the same component at once fail.
        static LOADING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let loading = LOADING.lock().await;
        let mut registry = BrokerProviderRegistry::load_with_options(
            [component()],
            BrokerHostLimits {
                max_timeout: Duration::from_millis(limits["maxTimeoutMs"].as_u64().unwrap()),
                max_http_request_bytes: limits["maxHttpRequestBytes"].as_u64().unwrap(),
                max_http_response_bytes: limits["maxHttpResponseBytes"].as_u64().unwrap(),
                ..BrokerHostLimits::default()
            },
            workspace.then(|| {
                StorageHost::open(path.join("storage"), storage_limits(&example)).unwrap()
            }),
            &BrokerHostOptions {
                // Compiling the component takes most of a test's time; it is stored by its hash.
                cwasm_dir: Some(concat!(env!("CARGO_TARGET_TMPDIR"), "/cwasm").into()),
                compiled_cache_mode: CompiledCacheMode::Publisher,
                provider_settings: Arc::new(BTreeMap::from([(
                    "vm".parse().unwrap(),
                    provider_settings.to_string(),
                )])),
                ..BrokerHostOptions::default()
            },
        )
        .await
        .unwrap();
        drop(loading);
        let assets = AssetDirectory::new(
            path.join("assets"),
            example["assets"]["maxInFlightBytes"].as_u64().unwrap(),
        );
        std::fs::create_dir(path.join("assets")).unwrap();
        registry.set_assets(assets.clone());
        let capabilities = registry.manifests().next().unwrap().capabilities.clone();
        let world = PolicyWorld::new(
            ["example-caller".parse().unwrap()],
            capabilities
                .iter()
                .map(|capability| (capability.id.clone(), "vm".parse().unwrap())),
        )
        .unwrap()
        .with_secrets(logins().chain([SECRET.parse().unwrap()]));
        let vm = &example["capabilities"]["vm"];
        let catalog = ConstraintCatalog::new(capabilities.into_iter().map(|capability| {
            let mut constraints = vm["constraints"].clone();
            let own = &vm["capabilities"][capability.id.as_str()];
            assert!(own.is_object(), "the example has no {}", capability.id);
            merge(&mut constraints, &own["constraints"]);
            if !workspace {
                constraints.as_object_mut().unwrap().remove("storage");
            }
            constraints["http"]["allowedHosts"] = json!([authority]);
            constraints["http"]["allowPlaintextLoopback"] = json!(true);
            (
                capability.id,
                ConstraintSet {
                    egress_profile: None,
                    provider: "vm".parse().unwrap(),
                    effect: capability.effect,
                    risk: capability.risk,
                    constraints: serde_json::from_value(constraints).unwrap(),
                },
            )
        }))
        .unwrap();
        let mut credentials: AgentCredentials =
            serde_json::from_value(example["agents"]["example-agent"]["credentials"].clone())
                .unwrap();
        for listed in credentials.by_provider.values_mut() {
            listed.pick.extend(logins());
        }
        let catalog = catalog.with_agent_credentials(BTreeMap::from([(
            "example-agent".parse().unwrap(),
            credentials,
        )]));
        let policies = format!(
            r#"{POLICIES}
            @id("login") permit(principal == Dekopon::Principal::"example-caller", action == Dekopon::Action::"secret.use", resource) when {{ context.capability == "vm.exec" && context.sink == "vmPrecondition" && [Dekopon::Secret::"{BUYER}", Dekopon::Secret::"{SELLER}", Dekopon::Secret::"{BRIEF}"].contains(resource) }};
            @id("fenced") forbid(principal, action, resource) when {{ context has request }} when {{ context.request.url.path like "/runner/v1/sessions/{FENCED}.*" }};
            "#
        );
        let broker = Broker::new(
            registry,
            "broker".parse().unwrap(),
            PolicyEngine::new(&policies, &world).unwrap(),
            catalog,
            IdentityDirectory::empty(),
            BrokerLimits::default(),
        )
        .unwrap()
        .with_secret_catalog(
            SecretCatalog::new(
                bindings(authority)
                    .into_iter()
                    .chain(login_bindings(authority))
                    .collect(),
                Arc::new(Resolver),
            )
            .unwrap(),
        )
        .unwrap();
        Self {
            broker,
            seen,
            assets,
            calls: AtomicU64::new(0),
            chat: Vec::new(),
            _root: root,
        }
    }

    /// Puts a file in the conversation; the first is `chat-asset:1`.
    pub fn chat(mut self, content_type: &str, bytes: &[u8]) -> Self {
        self.chat.push((content_type.into(), bytes.to_vec()));
        self
    }

    pub fn lines(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().map(Seen::line).collect()
    }

    pub async fn run(&self, line: &str) -> Ran {
        self.run_with(line, None, None).await
    }

    /// Runs a command line whose stdin stays open for `delay`.
    pub async fn run_slowly(&self, line: &str, delay: Duration) -> Ran {
        let (end, feeder) = UnixStream::pair().unwrap();
        thread::spawn(move || {
            thread::sleep(delay);
            drop(feeder);
        });
        self.run_reading(line, Some(end.into()), None).await
    }

    pub async fn run_with(
        &self,
        line: &str,
        stdin: Option<&[u8]>,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Ran {
        let stdin = stdin.map(|bytes| {
            let (end, mut feeder) = UnixStream::pair().unwrap();
            let bytes = bytes.to_vec();
            thread::spawn(move || {
                // A provider that has read enough hangs up.
                let _ = feeder.write_all(&bytes);
            });
            OwnedFd::from(end)
        });
        self.run_reading(line, stdin, cancel).await
    }

    /// Runs one command line with quotes, as a shell would split it.
    async fn run_reading(
        &self,
        line: &str,
        stdin: Option<OwnedFd>,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Ran {
        let words = shlex::split(line).unwrap();
        let (stdout, mut reader) = UnixStream::pair().unwrap();
        let read = thread::spawn(move || {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).unwrap();
            String::from_utf8(bytes).unwrap()
        });
        let mut ran = self
            .call(&words[0], &words[1..], stdin, stdout.into(), cancel)
            .await;
        ran.stdout.push_str(&read.join().unwrap());
        ran
    }

    /// One command word as the gateway carries it: a proposal, then its invocation.
    pub async fn call(
        &self,
        word: &str,
        argv: &[String],
        stdin: Option<OwnedFd>,
        stdout: OwnedFd,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Ran {
        let ended = |status, stdout: String, stderr| Ran {
            status,
            stdout,
            stderr,
            attached: Vec::new(),
        };
        let (capability, input, secret_use) = match self
            .broker
            .run_command(&context(), None, None, word, argv, stdin.is_some())
            .await
            .unwrap()
        {
            CommandRunOutcome::Proposed {
                capability,
                input,
                secret_use,
            } => (capability, input, secret_use),
            CommandRunOutcome::Rendered {
                stdout,
                stderr,
                status,
            } => return ended(status, stdout, stderr),
            CommandRunOutcome::Failed { error } => {
                return ended(2, String::new(), error.message);
            }
        };
        let mut rows = Vec::new();
        let mut descriptors = Vec::new();
        for (index, (content_type, bytes)) in self.chat.iter().enumerate() {
            let mut spool = self.assets.allocate().await.unwrap();
            for chunk in bytes.chunks(65_536) {
                spool = spool.write(chunk.to_vec()).await.unwrap();
            }
            let file = spool.finish().await.unwrap();
            descriptors.push(file.file().try_clone().unwrap().into());
            rows.push(AssetRow {
                id: index as u64 + 1,
                content_type: content_type.clone(),
                encoding: AssetEncoding::Identity,
                bytes: Some(bytes.len() as u64),
                origin: "chat".into(),
                sent: false,
                derived: None,
            });
        }
        let id = self.calls.fetch_add(1, Ordering::Relaxed);
        let result = self
            .broker
            .invoke(
                &context(),
                None,
                None,
                InvocationRequest {
                    id: format!("call-{id}").parse().unwrap(),
                    capability,
                    input,
                    secret_use,
                    trace_parent: TraceParent::new([7; 16], [3; 8], 1).unwrap(),
                },
                AssetInputs {
                    rows,
                    descriptors,
                    streams: Some(Streams { stdin, stdout }),
                    cancel,
                    ..AssetInputs::default()
                },
            )
            .await
            .unwrap();
        let detail = result.result.detail.map(|detail| detail.message);
        let status = match (result.result.outcome, result.result.exit_status) {
            (InvocationOutcome::Succeeded, _) => 0,
            (_, Some(status)) => status.get(),
            (outcome, None) => {
                // The broker's own refusal, not the provider's.
                return ended(
                    1,
                    String::new(),
                    format!(
                        "{outcome:?}: {}: {}",
                        result.result.error.unwrap_or_default(),
                        detail.unwrap_or_default()
                    ),
                );
            }
        };
        let attached = result
            .assets
            .attached
            .iter()
            .zip(&result.assets.files)
            .map(|(asset, file)| {
                use std::os::unix::fs::FileExt as _;
                let mut bytes = vec![0; usize::try_from(asset.bytes).unwrap()];
                file.file().read_exact_at(&mut bytes, 0).unwrap();
                (asset.content_type.clone(), bytes)
            })
            .collect();
        Ran {
            status,
            stdout: String::new(),
            stderr: detail.unwrap_or_default(),
            attached,
        }
    }
}

fn storage_limits(example: &Value) -> StorageLimits {
    let mut limits = example["storage"].clone();
    limits.as_object_mut().unwrap().remove("rootPath");
    serde_json::from_value(limits).unwrap()
}

/// Lays `top` over `base`, field by field, as the broker lays a capability over its provider.
fn merge(base: &mut Value, top: &Value) {
    match (base, top) {
        (Value::Object(base), Value::Object(top)) => {
            for (key, value) in top {
                merge(base.entry(key.clone()).or_insert(Value::Null), value);
            }
        }
        (_, Value::Null) => {}
        (base, top) => *base = top.clone(),
    }
}

/// What the README tells an operator to bind for a login.
fn login_bindings(authority: &str) -> impl Iterator<Item = SecretUseBinding> {
    logins().map(move |login| SecretUseBinding {
        binding_id: format!("login-{}", login.as_str().rsplit('/').next().unwrap()),
        secret: login,
        capabilities: ["vm.exec".parse().unwrap()].into(),
        sink: SecretSinkKind::VmPrecondition,
        basic_username: None,
        header: None,
        allowed_hosts: vec![authority.into()],
        allowed_methods: vec!["POST".into()],
        allowed_paths: vec![HttpPathRule::SegmentPrefix {
            path: "/runner/v1/sessions".into(),
        }],
        allow_query: false,
        max_injections: 1,
    })
}

/// The bindings in the example's commented secret-map fragment, for the runner at `authority`.
fn bindings(authority: &str) -> Vec<SecretUseBinding> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Binding {
        id: String,
        capabilities: std::collections::BTreeSet<dekopon_core::CapabilityId>,
        sink: dekopon_core::SecretSinkKind,
        #[serde(rename = "allowedHosts")]
        _allowed_hosts: Vec<String>,
        allowed_methods: Vec<String>,
        allowed_paths: Vec<Value>,
        allow_query: bool,
        max_injections: u32,
    }
    let fragment: String = EXAMPLE
        .lines()
        .skip_while(|line| !line.starts_with("# apiVersion: dekopon.dev/secret-map/"))
        .map(|line| format!("{}\n", line.strip_prefix("# ").unwrap()))
        .collect();
    let map: Value = serde_yaml_ng::from_str(&fragment).unwrap();
    let bindings: Vec<Binding> =
        serde_json::from_value(map["secrets"][0]["bindings"].clone()).unwrap();
    bindings
        .into_iter()
        .map(|binding| SecretUseBinding {
            binding_id: binding.id,
            secret: SECRET.parse().unwrap(),
            capabilities: binding.capabilities,
            sink: binding.sink,
            basic_username: None,
            header: None,
            allowed_hosts: vec![authority.into()],
            allowed_methods: binding.allowed_methods,
            allowed_paths: binding
                .allowed_paths
                .into_iter()
                .map(|mut rule| {
                    // The stub serves under a prefix, as a runner behind an ingress does.
                    rule["path"] = json!(format!("/runner{}", rule["path"].as_str().unwrap()));
                    serde_json::from_value(rule).unwrap()
                })
                .collect(),
            allow_query: binding.allow_query,
            max_injections: binding.max_injections,
        })
        .collect()
}
