use async_trait::async_trait;
use dekopon_broker::{
    AgentCredentials, AuthenticatedContext, Broker, BrokerLimits, CapabilityRoute,
    ConstraintCatalog, ConstraintSet, IdentityDirectory, IssuedToken, PolicyEngine, PolicyWorld,
    ProviderCredentials, SecretCatalog, SecretMaterial, SecretResolutionError, SecretResolver,
    SecretUseBinding, VmLoginError,
};
use dekopon_broker_host::{
    BrokerHostLimits, BrokerHostOptions, BrokerProviderRegistry, LeftWork, UpcallRequest,
    asset::AssetInputs,
};
use dekopon_broker_protocol::Streams;
use dekopon_capability::{AssetConstraints, ExecutionConstraints, HttpConstraints, HttpPathRule};
use dekopon_concurrency::Queue;
use dekopon_core::{Actor, SecretBytes, SecretDrn, SecretSinkKind};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    net::TcpListener,
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const SECRET: &str = "drn:secret:vm/token";
pub const TOKEN: &str = "broker-only-test-token";
pub const BUYER: &str = "drn:secret:site/buyer";
pub const SELLER: &str = "drn:secret:site/seller";
/// A login that expires within three seconds of being signed.
pub const BRIEF: &str = "drn:secret:site/brief";
/// A login the agent lists and the secret map binds, but no policy permits.
pub const UNGRANTED: &str = "drn:secret:site/admin";
/// The token the test broker signs for a login.
pub fn login_token(login: &str) -> String {
    format!("signed-for-{login}")
}
#[derive(Debug)]
struct Resolver;
#[async_trait]
impl SecretResolver for Resolver {
    async fn resolve(&self, _: &SecretDrn) -> Result<SecretMaterial, SecretResolutionError> {
        Ok(SecretMaterial::new(TOKEN.as_bytes().to_vec()))
    }
    async fn vm_login(&self, secret: &SecretDrn) -> Result<IssuedToken, VmLoginError> {
        let lifetime = if secret.as_str() == BRIEF { 3 } else { 300 };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        Ok(IssuedToken {
            token: SecretBytes::new(login_token(secret.as_str()).into_bytes()),
            jti: format!("id-of-{secret}"),
            exp: now.as_secs() + lifetime,
        })
    }
}
pub fn component() -> PathBuf {
    std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .expect("built component")
        .into()
}
pub fn context() -> AuthenticatedContext {
    AuthenticatedContext::attested(
        "caller".parse().unwrap(),
        Actor::Agent {
            agent: "vm-test".parse().unwrap(),
        },
        "gateway".parse().unwrap(),
        "drn:slack:user:example:user".parse().unwrap(),
    )
    .unwrap()
}
/// One invocation's stdout and its gateway conversation, which takes each Stop declaration
/// and hands them all back once the invocation ends.
pub fn streams() -> (
    AssetInputs,
    UnixStream,
    tokio::task::JoinHandle<Vec<LeftWork>>,
) {
    let (stdout, peer) = UnixStream::pair().unwrap();
    let (upcalls, mut requests) = Queue::backpressure("test.upcalls", 1);
    let conversation = tokio::spawn(async move {
        let mut declared = Vec::new();
        while let Some(request) = requests.recv().await {
            match request {
                UpcallRequest::LeftWork {
                    work, delivered, ..
                } => {
                    declared.push(work);
                    delivered.send(()).unwrap();
                }
                UpcallRequest::Script(script) => panic!("no child script: {}", script.script),
            }
        }
        declared
    });
    (
        AssetInputs {
            streams: Some(Streams {
                stdin: None,
                stdout: OwnedFd::from(stdout),
            }),
            upcalls: Some(upcalls),
            ..AssetInputs::default()
        },
        peer,
        conversation,
    )
}
pub async fn broker(
    authority: &str,
    prefix: &str,
    deny: bool,
    asset_root: Option<&std::path::Path>,
    agent_default: bool,
) -> Broker {
    let runner: SecretDrn = SECRET.parse().unwrap();
    let logins = [BUYER, SELLER, BRIEF, UNGRANTED].map(|drn| drn.parse::<SecretDrn>().unwrap());
    let mut registry = BrokerProviderRegistry::load_with_options(
        [component()],
        BrokerHostLimits {
            max_http_response_bytes: 9 * 1024 * 1024,
            ..BrokerHostLimits::default()
        },
        None,
        &BrokerHostOptions {
            provider_settings: Arc::new(BTreeMap::from([(
                "vm".parse().unwrap(),
                json!({"baseUrl":format!("http://{authority}{prefix}/")}).to_string(),
            )])),
            ..BrokerHostOptions::default()
        },
    )
    .await
    .unwrap();
    if let Some(root) = asset_root {
        registry.set_assets(dekopon_http_host::asset::AssetDirectory::new(
            root.to_owned(),
            20 * 1024 * 1024,
        ));
    }
    let capabilities = registry.manifests().next().unwrap().capabilities.clone();
    let world = PolicyWorld::new(
        ["caller".parse().unwrap()],
        capabilities
            .iter()
            .map(|c| (c.id.clone(), "vm".parse().unwrap())),
    )
    .unwrap()
    .with_secrets(logins.iter().chain([&runner]).cloned());
    let policy = format!(
        r#"
        @id("invoke") permit(principal == Dekopon::Principal::"caller", action, resource == Dekopon::Provider::"vm");
        @id("secret") permit(principal == Dekopon::Principal::"caller", action == Dekopon::Action::"secret.use", resource == Dekopon::Secret::"{SECRET}") when {{ context.provider == "vm" && context.sink == "httpBearer" }};
        @id("login") permit(principal == Dekopon::Principal::"caller", action == Dekopon::Action::"secret.use", resource) when {{ context.capability == "vm.exec" && context.sink == "vmPrecondition" && [Dekopon::Secret::"{BUYER}", Dekopon::Secret::"{SELLER}", Dekopon::Secret::"{BRIEF}"].contains(resource) }};
        {}
    "#,
        if deny {
            r#"@id("deny-token") forbid(principal, action == Dekopon::Action::"secret.use", resource);"#
        } else {
            ""
        }
    );
    let methods = |id: &str| match id {
        "vm.session.list" => vec!["GET".into()],
        "vm.session.close" => vec!["GET".into(), "DELETE".into()],
        "vm.job.cancel" => vec!["DELETE".into()],
        _ => vec!["GET".into(), "POST".into()],
    };
    let request_limit = |id: &str| match id {
        "vm.session.list" | "vm.job.cancel" => 1,
        _ => 2,
    };
    let mut bindings: Vec<_> = capabilities
        .iter()
        .map(|capability| {
            let id = capability.id.as_str();
            let allowed_paths = match id {
                "vm.session.list" => vec![HttpPathRule::Exact {
                    path: format!("{prefix}/v1/sessions"),
                }],
                "vm.session.close" => vec![HttpPathRule::SegmentPrefix {
                    path: format!("{prefix}/v1/sessions"),
                }],
                "vm.job.cancel" => vec![HttpPathRule::SegmentPrefix {
                    path: format!("{prefix}/v1/jobs"),
                }],
                _ => ["/v1/sessions", "/v1/jobs"]
                    .into_iter()
                    .map(|p| HttpPathRule::SegmentPrefix {
                        path: format!("{prefix}{p}"),
                    })
                    .collect(),
            };
            SecretUseBinding {
                binding_id: id.to_owned(),
                secret: runner.clone(),
                capabilities: BTreeSet::from([capability.id.clone()]),
                sink: SecretSinkKind::HttpBearer,
                basic_username: None,
                allowed_hosts: vec![authority.into()],
                allowed_methods: methods(id),
                allowed_paths,
                allow_query: false,
                max_injections: request_limit(id),
            }
        })
        .collect();
    bindings.extend(logins.iter().map(|login| SecretUseBinding {
        binding_id: format!("login-{}", login.as_str().rsplit('/').next().unwrap()),
        secret: login.clone(),
        capabilities: BTreeSet::from(["vm.exec".parse().unwrap()]),
        sink: SecretSinkKind::VmPrecondition,
        basic_username: None,
        allowed_hosts: vec![authority.into()],
        allowed_methods: vec!["POST".into()],
        allowed_paths: vec![HttpPathRule::SegmentPrefix {
            path: format!("{prefix}/v1/sessions"),
        }],
        allow_query: false,
        max_injections: 1,
    }));
    let catalog = ConstraintCatalog::new(capabilities.into_iter().map(|c| {
        let id = c.id.as_str();
        let artifact = id == "vm.artifact.read";
        let allowed_methods = methods(id);
        let max_requests = request_limit(id);
        (
            c.id,
            ConstraintSet {
                route: CapabilityRoute::Generic,
                egress_profile: None,
                provider: "vm".parse().unwrap(),
                effect: c.effect,
                risk: c.risk,
                constraints: ExecutionConstraints {
                    timeout_ms: 10000,
                    http: Some(HttpConstraints {
                        allowed_hosts: vec![authority.into()],
                        allowed_methods,
                        max_requests,
                        max_request_bytes: 200000,
                        max_response_bytes: if artifact { 9 * 1024 * 1024 } else { 1048576 },
                        allow_plaintext_loopback: true,
                        propagate_trace: false,
                        request_templates: Vec::new(),
                        signed_download: None,
                    }),
                    asset: artifact.then_some(AssetConstraints {
                        attach: true,
                        remove: false,
                        send: false,
                    }),
                    ..ExecutionConstraints::default()
                },
            },
        )
    }))
    .unwrap();
    let mut credentials = ProviderCredentials {
        pick: BTreeSet::from(logins),
        ..ProviderCredentials::default()
    };
    if agent_default {
        credentials.default.insert(runner);
    } else {
        credentials.pick.insert(runner);
    }
    let catalog = catalog.with_agent_credentials(BTreeMap::from([(
        "vm-test".parse().unwrap(),
        AgentCredentials {
            by_provider: BTreeMap::from([("vm".parse().unwrap(), credentials)]),
        },
    )]));
    Broker::new(
        registry,
        "broker".parse().unwrap(),
        PolicyEngine::new(&policy, &world).unwrap(),
        catalog,
        IdentityDirectory::empty(),
        BrokerLimits::default(),
    )
    .unwrap()
    .with_secret_catalog(SecretCatalog::new(bindings, Arc::new(Resolver)).unwrap())
    .unwrap()
}
/// Answers one loopback connection per response, in order; returns each request's head.
pub fn serve(listener: TcpListener, responses: Vec<Vec<u8>>) -> thread::JoinHandle<Vec<String>> {
    serve_after(listener, Duration::ZERO, responses)
}
/// [`serve`], holding each answer back for `delay`.
pub fn serve_after(
    listener: TcpListener,
    delay: Duration,
    responses: Vec<Vec<u8>>,
) -> thread::JoinHandle<Vec<String>> {
    thread::spawn(move || {
        let mut paths = Vec::new();
        for response in responses {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let mut buf = [0; 4096];
                let n = stream.read(&mut buf).unwrap();
                assert_ne!(n, 0);
                request.extend_from_slice(&buf[..n]);
                assert!(request.len() < 32768);
            }
            let header_end = request
                .windows(4)
                .position(|part| part == b"\r\n\r\n")
                .unwrap()
                + 4;
            let headers = String::from_utf8(request[..header_end].to_vec()).unwrap();
            let length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .and_then(|n| n.parse::<usize>().ok())
                })
                .unwrap_or(0);
            while request.len() - header_end < length {
                let mut buf = [0; 4096];
                let n = stream.read(&mut buf).unwrap();
                assert_ne!(n, 0);
                request.extend_from_slice(&buf[..n]);
            }
            paths.push(headers);
            thread::sleep(delay);
            for chunk in response.chunks(65_536) {
                stream.write_all(chunk).unwrap();
            }
        }
        paths
    })
}
