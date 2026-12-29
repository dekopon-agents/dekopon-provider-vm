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
    os::{
        fd::OwnedFd,
        unix::{fs::PermissionsExt, net::UnixStream},
    },
    path::PathBuf,
    sync::{Arc, Mutex, atomic::AtomicU64, atomic::Ordering},
    time::{Duration, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

pub type TestError = Box<dyn std::error::Error + Send + Sync>;
pub type TestResult<T = ()> = Result<T, TestError>;

pub const BUYER: &str = "drn:secret:site/buyer";
pub const SELLER: &str = "drn:secret:site/seller";
/// A login that expires a second after it is signed.
pub const BRIEF: &str = "drn:secret:site/brief";
/// A login the agent lists and the secret map binds, but no policy permits.
pub const UNGRANTED: &str = "drn:secret:site/admin";

/// The token the test broker signs for a login, and for the one site it is good at.
pub fn login_token(login: &str, site: Option<&str>) -> String {
    format!("signed-for-{login}-at-{}", site.unwrap_or("its-own-site"))
}
/// A profile the runner lists and the broker's policy lets nobody start.
pub const FENCED: &str = "fenced";
const EXAMPLE: &str = include_str!("../../examples/broker.yaml");
const POLICIES: &str = include_str!("../../examples/policies.cedar");

#[derive(Debug)]
struct Resolver {
    accounts: BTreeMap<SecretDrn, String>,
    buyer_site: String,
}

#[async_trait]
impl SecretResolver for Resolver {
    async fn resolve(&self, secret: &SecretDrn) -> Result<SecretMaterial, SecretResolutionError> {
        let account = self
            .accounts
            .get(secret)
            .ok_or(SecretResolutionError::permanent("unknown runner"))?;
        Ok(SecretMaterial::new(
            format!("offline-identity-{account}").into_bytes(),
        ))
    }
    fn check_vm_site(&self, secret: &SecretDrn, site: Option<&str>) -> Result<(), VmLoginError> {
        match site {
            Some(site) if secret.as_str() == BUYER && site != self.buyer_site => {
                Err(VmLoginError::OtherSite {
                    secret: secret.clone(),
                    aud: self.buyer_site.clone(),
                })
            }
            Some(site) if secret.as_str() != BUYER && !site.ends_with(".site.example") => {
                Err(VmLoginError::OutsideFamily {
                    secret: secret.clone(),
                    domain: "site.example".into(),
                })
            }
            Some(_) | None => Ok(()),
        }
    }
    async fn vm_login(
        &self,
        secret: &SecretDrn,
        site: Option<&str>,
    ) -> Result<IssuedToken, VmLoginError> {
        let lifetime = if secret.as_str() == BRIEF { 1 } else { 300 };
        let now = UNIX_EPOCH
            .elapsed()
            .map_err(|_| VmLoginError::Permanent("system clock before the Unix epoch"))?;
        Ok(IssuedToken {
            token: SecretBytes::new(login_token(secret.as_str(), site).into_bytes()),
            jti: format!("id-of-{secret}"),
            exp: now.as_secs() + lifetime,
        })
    }
}

pub fn component() -> TestResult<PathBuf> {
    std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .map(PathBuf::from)
        .ok_or_else(|| {
            "set DEKOPON_PROVIDER_COMPONENT after building with provider-workflows/build.sh".into()
        })
}

fn context(caller: &str) -> TestResult<AuthenticatedContext> {
    Ok(AuthenticatedContext::attested_chat(
        format!("{caller}-caller").parse()?,
        Actor::Agent {
            agent: format!("{caller}-agent").parse()?,
        },
        "gateway".parse()?,
        format!("drn:slack:user:example:{caller}").parse()?,
        ChatScopeClaim {
            level: None,
            participant: None,
            github: None,
            transport: "chat".parse()?,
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
    )?)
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
    pub fn json(&self) -> serde_json::Result<Value> {
        serde_json::from_slice(&self.body)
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
    async fn write(&self, stream: &mut TcpStream) -> TestResult {
        if self.lost {
            return Ok(());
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
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&self.body).await?;
        Ok(())
    }
}

/// `{"outcome":"executed",…}` as the runner writes it.
pub fn executed(exit_code: i32, stdout: &str, stderr: &str) -> Value {
    json!({"outcome":"executed","exitCode":exit_code,"stdout":stdout,"stderr":stderr,"truncated":false,"timedOut":false})
}

pub fn refused(reason: &str, message: &str) -> Value {
    json!({"outcome":"not_executed","reason":reason,"message":message,"truncated":false})
}

async fn read_request(stream: &mut TcpStream) -> TestResult<Seen> {
    let mut bytes = Vec::new();
    let mut chunk = vec![0; 65_536];
    let end = loop {
        if let Some(at) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break at + 4;
        }
        let read = stream.read(&mut chunk).await?;
        assert_ne!(read, 0, "the head was cut off");
        bytes.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8(bytes[..end].to_vec())?;
    let length = head
        .to_ascii_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .map(str::parse::<usize>)
        .transpose()?
        .unwrap_or(0);
    let mut body = bytes[end..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut chunk).await?;
        assert_ne!(read, 0, "the body was cut off");
        body.extend_from_slice(&chunk[..read]);
    }
    let mut line = head
        .lines()
        .next()
        .ok_or("missing request line")?
        .split_whitespace();
    Ok(Seen {
        method: line.next().ok_or("missing request method")?.into(),
        target: line.next().ok_or("missing request target")?.into(),
        head,
        body,
    })
}

type Responder = dyn Fn(&Seen) -> TestResult<Answer> + Send + Sync;

struct Runner {
    listener: TcpListener,
    answer: Box<Responder>,
}

impl Runner {
    async fn respond(&self, seen: &Mutex<Vec<Seen>>, caller: &str) -> TestResult {
        let (mut stream, _) = self.listener.accept().await?;
        let request =
            tokio::time::timeout(Duration::from_secs(20), read_request(&mut stream)).await??;
        seen.lock()
            .map_err(|e| e.to_string())?
            .push(request.clone());
        let bearer = format!("authorization: bearer offline-identity-vm-{caller}\r\n");
        let head = request.head.to_ascii_lowercase();
        let reply = if head.matches("authorization:").count() != 1 || !head.contains(&bearer) {
            Answer::json(401, json!({"error":"unauthorized","reason":"malformed"}))
        } else {
            (self.answer)(&request)?
        };
        reply.write(&mut stream).await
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
    pub caller: &'static str,
    pub seen: Mutex<Vec<Seen>>,
    runner: Option<Runner>,
    pub assets: AssetDirectory,
    calls: AtomicU64,
    chat: Vec<(String, Vec<u8>)>,
    _root: tempfile::TempDir,
}

impl Lab {
    pub async fn new(
        answer: impl Fn(&Seen) -> TestResult<Answer> + Send + Sync + 'static,
    ) -> TestResult<Self> {
        Self::with_settings(json!({}), answer).await
    }

    pub async fn with_settings(
        settings: Value,
        answer: impl Fn(&Seen) -> TestResult<Answer> + Send + Sync + 'static,
    ) -> TestResult<Self> {
        Self::with_map(settings, ExampleMap::WithTestLogins, answer).await
    }

    pub async fn with_map(
        settings: Value,
        map: ExampleMap,
        answer: impl Fn(&Seen) -> TestResult<Answer> + Send + Sync + 'static,
    ) -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let authority = listener.local_addr()?.to_string();
        let mut lab = Self::against(&authority, settings, map).await?;
        lab.runner = Some(Runner {
            listener,
            answer: Box::new(answer),
        });
        Ok(lab)
    }

    /// A broker with the example's grants, limits, bindings and policy for the runner at
    /// `authority`.
    pub async fn against(authority: &str, settings: Value, map: ExampleMap) -> TestResult<Self> {
        // Storage refuses a group-writable parent, including one created under umask 002.
        let root = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let path = root.path().canonicalize()?;
        let example: Value = serde_yaml_ng::from_str(EXAMPLE)?;
        let mut provider_settings = json!({"baseUrl": format!("http://{authority}/runner/")});
        merge(&mut provider_settings, &settings);
        // As the example says for a deployment without a workspace.
        let workspace = settings["workspace"] != json!(false);
        let limits = &example["hostLimits"];
        let storage = if workspace {
            Some(StorageHost::open(
                path.join("storage"),
                storage_limits(&example)?,
            )?)
        } else {
            None
        };
        let provider: dekopon_core::ProviderId = "vm".parse()?;
        let (mut bindings, resolver) = map.load(authority, &example)?;
        let mut agents = BTreeMap::new();
        for (name, agent) in example["agents"].as_object().ok_or("missing agents")? {
            let credentials: AgentCredentials =
                serde_json::from_value(agent["credentials"].clone())?;
            agents.insert(name.parse::<dekopon_core::AgentId>()?, credentials);
        }
        let mut policies = POLICIES.to_owned();
        if matches!(map, ExampleMap::WithTestLogins) {
            let listed = agents
                .get_mut(&"blue-agent".parse::<dekopon_core::AgentId>()?)
                .ok_or("missing blue agent")?
                .by_provider
                .get_mut(&provider)
                .ok_or("missing vm credentials")?;
            let buyer = bindings
                .iter()
                .find(|binding| binding.secret.as_str() == BUYER)
                .ok_or("missing buyer binding")?
                .clone();
            for login in [SELLER, BRIEF, UNGRANTED] {
                listed.pick.insert(login.parse()?);
                bindings.push(SecretUseBinding {
                    binding_id: format!(
                        "login-{}",
                        login.rsplit_once('/').ok_or("missing login name")?.1
                    ),
                    secret: login.parse()?,
                    ..buyer.clone()
                });
            }
            policies.push_str(&format!(r#"
            @id("login") permit(principal == Dekopon::Principal::"blue-caller", action == Dekopon::Action::"secret.use", resource) when {{ context.capability == "vm.exec" && context.sink == "vmPrecondition" && [Dekopon::Secret::"{SELLER}", Dekopon::Secret::"{BRIEF}"].contains(resource) }};
            @id("fenced") forbid(principal, action, resource) when {{ context has request }} when {{ context.request.url.path like "/runner/v1/sessions/{FENCED}.*" }};
            "#));
        }
        // Two that store the same component at once fail.
        static LOADING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let loading = LOADING.lock().await;
        let mut registry = BrokerProviderRegistry::load_with_options(
            [component()?],
            BrokerHostLimits {
                max_timeout: Duration::from_millis(
                    limits["maxTimeoutMs"]
                        .as_u64()
                        .ok_or("missing or invalid maxTimeoutMs")?,
                ),
                max_http_request_bytes: limits["maxHttpRequestBytes"]
                    .as_u64()
                    .ok_or("missing or invalid maxHttpRequestBytes")?,
                max_http_response_bytes: limits["maxHttpResponseBytes"]
                    .as_u64()
                    .ok_or("missing or invalid maxHttpResponseBytes")?,
                ..BrokerHostLimits::default()
            },
            storage,
            &BrokerHostOptions {
                // Compiling the component takes most of a test's time; it is stored by its hash.
                cwasm_dir: Some(concat!(env!("CARGO_TARGET_TMPDIR"), "/cwasm").into()),
                compiled_cache_mode: CompiledCacheMode::Publisher,
                provider_settings: Arc::new(BTreeMap::from([(
                    provider.clone(),
                    provider_settings.to_string(),
                )])),
                ..BrokerHostOptions::default()
            },
        )
        .await?;
        drop(loading);
        let assets = AssetDirectory::new(
            path.join("assets"),
            example["assets"]["maxInFlightBytes"]
                .as_u64()
                .ok_or("missing or invalid maxInFlightBytes")?,
        );
        std::fs::create_dir(path.join("assets"))?;
        registry.set_assets(assets.clone());
        let capabilities = registry
            .manifests()
            .next()
            .ok_or("missing provider manifest")?
            .capabilities
            .clone();
        let callers = ["blue", "green"].map(|caller| {
            let name = format!("{caller}-caller");
            assert_eq!(
                example["principals"][&name]["subjects"],
                json!([format!("drn:slack:user:example:{caller}")])
            );
            name.parse()
        });
        let world = PolicyWorld::new(
            callers.into_iter().collect::<Result<Vec<_>, _>>()?,
            capabilities
                .iter()
                .map(|capability| (capability.id.clone(), provider.clone())),
        )?
        .with_secrets(bindings.iter().map(|binding| binding.secret.clone()));
        let vm = &example["capabilities"]["vm"];

        let mut entries = Vec::new();
        for capability in capabilities {
            let mut constraints = vm["constraints"].clone();
            let own = &vm["capabilities"][capability.id.as_str()];
            assert!(own.is_object(), "the example has no {}", capability.id);
            merge(&mut constraints, &own["constraints"]);
            if !workspace {
                constraints
                    .as_object_mut()
                    .ok_or("expected VM constraints object")?
                    .remove("storage");
            }
            constraints["http"]["allowedHosts"] = json!([authority]);
            constraints["http"]["allowPlaintextLoopback"] = json!(true);
            entries.push((
                capability.id,
                ConstraintSet {
                    egress_profile: None,
                    provider: provider.clone(),
                    effect: capability.effect,
                    risk: capability.risk,
                    constraints: serde_json::from_value(constraints)?,
                },
            ));
        }
        let catalog = ConstraintCatalog::new(entries)?.with_agent_credentials(agents);
        let broker = Broker::new(
            registry,
            "broker".parse()?,
            PolicyEngine::new(&policies, &world)?,
            catalog,
            IdentityDirectory::empty(),
            BrokerLimits::default(),
        )?
        .with_secret_catalog(SecretCatalog::new(bindings, Arc::new(resolver))?)?;
        Ok(Self {
            broker,
            runner: None,
            caller: "blue",
            seen: Mutex::default(),
            assets,
            calls: AtomicU64::new(0),
            chat: Vec::new(),
            _root: root,
        })
    }

    /// Puts a file in the conversation; the first is `chat-asset:1`.
    pub fn chat(mut self, content_type: &str, bytes: &[u8]) -> Self {
        self.chat.push((content_type.into(), bytes.to_vec()));
        self
    }

    pub fn lines(&self) -> TestResult<Vec<String>> {
        Ok(self
            .seen
            .lock()
            .map_err(|e| e.to_string())?
            .iter()
            .map(Seen::line)
            .collect())
    }

    pub async fn run(&self, line: &str) -> TestResult<Ran> {
        self.run_with(line, None, None).await
    }

    /// Runs a command line whose stdin stays open for `delay`.
    pub async fn run_slowly(&self, line: &str, delay: Duration) -> TestResult<Ran> {
        let (end, feeder) = UnixStream::pair()?;
        let (ran, ()) = tokio::try_join!(self.run_reading(line, Some(end.into()), None), async {
            tokio::time::sleep(delay).await;
            drop(feeder);
            Ok(())
        })?;
        Ok(ran)
    }

    pub async fn run_with(
        &self,
        line: &str,
        stdin: Option<&[u8]>,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> TestResult<Ran> {
        let Some(bytes) = stdin else {
            return self.run_reading(line, None, cancel).await;
        };
        let (end, mut feeder) = UnixStream::pair()?;
        let bytes = bytes.to_vec();
        let writer = tokio::task::spawn_blocking(move || feeder.write_all(&bytes));
        let ran = self.run_reading(line, Some(end.into()), cancel).await;
        writer.await??;
        ran
    }

    /// Runs one command line with quotes, as a shell would split it.
    async fn run_reading(
        &self,
        line: &str,
        stdin: Option<OwnedFd>,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> TestResult<Ran> {
        let words = shlex::split(line).ok_or("unbalanced quotes in command")?;
        let (word, argv) = words.split_first().ok_or("empty command")?;
        let (stdout, mut reader) = UnixStream::pair()?;
        let read = tokio::task::spawn_blocking(move || {
            let mut text = String::new();
            reader.read_to_string(&mut text)?;
            std::io::Result::Ok(text)
        });
        let result = self.call(word, argv, stdin, stdout.into(), cancel).await;
        let output = read.await?;
        let mut ran = result?;
        ran.stdout.push_str(&output?);
        Ok(ran)
    }

    /// One command word as the gateway carries it: a proposal, then its invocation.
    pub async fn call(
        &self,
        word: &str,
        argv: &[String],
        stdin: Option<OwnedFd>,
        stdout: OwnedFd,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> TestResult<Ran> {
        let context = context(self.caller)?;
        let ended = |status, stdout: String, stderr| {
            Ok(Ran {
                status,
                stdout,
                stderr,
                attached: Vec::new(),
            })
        };
        let (capability, input, secret_use) = match self
            .broker
            .run_command(&context, None, None, word, argv, stdin.is_some())
            .await?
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
            let mut spool = self.assets.allocate().await?;
            for chunk in bytes.chunks(65_536) {
                spool = spool.write(chunk.to_vec()).await?;
            }
            let file = spool.finish().await?;
            descriptors.push(file.file().try_clone()?.into());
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
        let invocation = self.broker.invoke(
            &context,
            None,
            None,
            InvocationRequest {
                id: format!("call-{id}").parse()?,
                capability,
                input,
                secret_use,
                trace_parent: TraceParent::new([7; 16], [3; 8], 1)?,
            },
            AssetInputs {
                rows,
                descriptors,
                streams: Some(Streams { stdin, stdout }),
                cancel,
                ..AssetInputs::default()
            },
        );
        // Poll the stub on the calling task. A fixture error must fail the test even
        // when the command expects the runner to drop the connection.
        let result = if let Some(runner) = &self.runner {
            tokio::pin!(invocation);
            loop {
                tokio::select! {
                    result = &mut invocation => break result?,
                    reply = runner.respond(&self.seen, self.caller) => reply?,
                }
            }
        } else {
            invocation.await?
        };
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
                let mut bytes = vec![0; usize::try_from(asset.bytes)?];
                file.file().read_exact_at(&mut bytes, 0)?;
                Ok((asset.content_type.clone(), bytes))
            })
            .collect::<TestResult<_>>()?;
        Ok(Ran {
            status,
            stdout: String::new(),
            stderr: detail.unwrap_or_default(),
            attached,
        })
    }
}

fn storage_limits(example: &Value) -> TestResult<StorageLimits> {
    let mut limits = example["storage"].clone();
    limits
        .as_object_mut()
        .ok_or("expected storage limits object")?
        .remove("rootPath");
    Ok(serde_json::from_value(limits)?)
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

#[derive(Clone, Copy, Debug)]
pub enum ExampleMap {
    SecureFile,
    TokenRequest,
    /// Other command tests also exercise multiple slots, expiry and forbidden profiles.
    WithTestLogins,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Binding {
    id: String,
    capabilities: std::collections::BTreeSet<dekopon_core::CapabilityId>,
    sink: SecretSinkKind,
    allowed_hosts: Vec<String>,
    allowed_methods: Vec<String>,
    allowed_paths: Vec<HttpPathRule>,
    allow_query: bool,
    max_injections: u32,
}

impl ExampleMap {
    fn load(
        self,
        authority: &str,
        example: &Value,
    ) -> TestResult<(Vec<SecretUseBinding>, Resolver)> {
        let mut yaml = include_str!("../../examples/secret-map.yaml").to_owned();
        if matches!(self, Self::TokenRequest) {
            yaml = yaml
                .lines()
                .filter(|line| !line.contains("kind: secureFile"))
                .collect::<Vec<_>>()
                .join("\n")
                .replace("#    ", "    ");
        }
        let host = example["providerSettings"]["vm"]["baseUrl"]
            .as_str()
            .and_then(|url| url.strip_prefix("https://"))
            .ok_or("missing VM authority")?;
        assert_eq!(
            example["capabilities"]["vm"]["constraints"]["http"]["allowedHosts"],
            json!([host])
        );
        let map: Value = serde_yaml_ng::from_str(&yaml)?;
        let mut accounts = BTreeMap::new();
        let mut buyer_site = None;
        let mut bindings = Vec::new();
        for entry in map["secrets"].as_array().ok_or("missing secrets")? {
            let secret: SecretDrn = serde_json::from_value(entry["drn"].clone())?;
            assert_eq!(entry["destinations"], json!([host]));
            let source = &entry["source"];
            if secret.as_str() == BUYER {
                assert_eq!(source["kind"], "signedJwt");
                buyer_site = Some(serde_json::from_value(source["aud"].clone())?);
            } else {
                // Simulate issuance or file contents from the configured identity, never the DRN.
                let account = match self {
                    Self::TokenRequest => {
                        assert_eq!(source["kind"], "kubernetesTokenRequest");
                        assert_eq!(source["namespace"], "vm-clients");
                        assert_eq!(source["audience"], "vm-runner");
                        assert_eq!(source["expirationSeconds"], 600);
                        source["serviceAccount"]
                            .as_str()
                            .ok_or("missing service account")?
                    }
                    Self::SecureFile | Self::WithTestLogins => {
                        assert_eq!(source["kind"], "secureFile");
                        source["path"]
                            .as_str()
                            .and_then(|p| p.strip_prefix("/run/dekopon/"))
                            .ok_or("missing runner file")?
                    }
                };
                accounts.insert(secret.clone(), account.to_owned());
            }
            for mut binding in serde_json::from_value::<Vec<Binding>>(entry["bindings"].clone())? {
                assert_eq!(binding.allowed_hosts, [host]);
                // The loopback runner serves under an ingress prefix.
                for rule in &mut binding.allowed_paths {
                    let (HttpPathRule::Exact { path } | HttpPathRule::SegmentPrefix { path }) =
                        rule;
                    path.insert_str(0, "/runner");
                }
                bindings.push(SecretUseBinding {
                    binding_id: binding.id,
                    secret: secret.clone(),
                    capabilities: binding.capabilities,
                    sink: binding.sink,
                    basic_username: None,
                    header: None,
                    allowed_hosts: vec![authority.into()],
                    allowed_methods: binding.allowed_methods,
                    allowed_paths: binding.allowed_paths,
                    allow_query: binding.allow_query,
                    max_injections: binding.max_injections,
                });
            }
        }
        Ok((
            bindings,
            Resolver {
                accounts,
                buyer_site: buyer_site.ok_or("missing buyer login")?,
            },
        ))
    }
}
