# dekopon-provider-vm

Dekopon 0.123+ Wasm provider for vm-runner Firecracker jails. `ssh` is a command word,
not an SSH transport. The broker owns HTTP, credentials and authorization.

```text
ssh [--session NAME] [--secret DRN [--precondition SLOT=DRN]...] [--timeout SECONDS] PROFILE -- ARGV...
ssh --job JOBID [--wait SECONDS] [--secret DRN]
ssh --cancel JOBID [--secret DRN]
ssh --artifacts [--session NAME] [--secret DRN] PROFILE [PATH]
ssh --list [--secret DRN]
ssh --close [--session NAME] [--secret DRN]
ssh -h|--help
```

Session defaults to `default`; timeout is 1–25 seconds, default 25. `--wait` is
1–25 seconds with no default: vm-runner holds a running job read until the job
finishes or the wait ends, so polling needs no `sleep` loop; an older vm-runner
ignores it and answers at once. Without PATH, `--artifacts` lists the session's
artifacts. `--list` prints the caller's hosts as JSON with name, profile, state
(`pending`, `ready`, or `down`) and any down reason. It reports existing sessions.
`--close` returns `{"name":"default","state":"closed"}` for the default session once
vm-runner confirms its pod is gone. Use `--session NAME` to close another host.
Run `ssh PROFILE -- browse --help` for the jail's browser commands. NAME and PROFILE
match `^[a-z0-9][a-z0-9-]{0,62}$`. Arguments after `--` are literal argv, not a shell
script; stdin passes through to exec. At most 70 argv entries and 24,576 aggregate
UTF-8 bytes across argv and stdin. Malformed forms render fixed stderr at exit 2;
help renders stdout at exit 0. Options take separate values, at most once, except
`--precondition`, which repeats.

| Capability | Effect / risk | HTTP sequence |
|---|---|---|
| `vm.exec` | ExternalWrite / High | create-or-get session, then exec |
| `vm.job.get` | ReadOnly / Low | get job |
| `vm.job.cancel` | ExternalWrite / Low | delete job |
| `vm.artifact.read` | ExternalWrite / Low | create-or-get session, then list/read; `.png`/`.jpg`/`.jpeg`/`.gif`/`.mp4` reads attach |
| `vm.session.list` | ReadOnly / Low | list sessions |
| `vm.session.close` | ExternalWrite / Low | list sessions, then delete the named session by ID |

Exec proposes `{profile,name,argv,stdinPiped?,stdinBudget?,deadlineMs}`; `stdinBudget` is set only for a piped argv proposal to preserve the 24,576-byte combined argv-and-stdin cap without carrying pipe bytes. The bounded UTF-8 stdin is read only during authorized invoke, before session creation. Jobs `{jobId,waitSeconds?}`, where `waitSeconds` (1–25) is sent as the request header `Prefer: wait=<seconds>` (RFC 7240), never a query; artifacts
`{profile,name,path?}`. Session list takes `{}` and close takes `{name}`.
Schemas are closed. Secret DRNs travel only beside input as
`secretUse.httpBearer`: neither token nor Authorization header is available to the
provider. The broker requires both a Cedar `secret.use` grant and a private-map binding.
Omit `--secret` when the broker gives the agent a default: `defaultSecretUse` before
Dekopon 0.128.0, `agents.<agent>.credentials.vm.default` from it. To select a secret
explicitly, pass its authorized public DRN with `--secret`.

`--precondition SLOT=DRN` starts the VM with a login at `/run/preconditions/SLOT`:

```text
ssh --secret drn:secret:vm/runner --precondition persona=drn:secret:site/buyer qa -- browse open https://site.example
```

It needs a Dekopon broker 0.128.0 or newer and a vm-runner that answers
`precondition_failed`. It goes only with a command and needs `--secret` with the
runner's secret. The slots and DRNs travel as `secretUse.vmPreconditions`, never in the
input. The broker signs each login and adds it to the exec request, so the provider
never sees one. For each login, the operator lists its DRN under
`agents.<agent>.credentials.vm.pick`, binds it to `vm.exec` with sink `vmPrecondition`,
`POST`, the runner's host, its `/v1/sessions` path prefix and one injection, and permits
`secret.use` on it where `context.sink == "vmPrecondition"`. The runner's secret is
listed too, as the default or a pick. A refused login names its slot, and no request
reaches vm-runner. vm-runner's own `precondition_failed` answer passes through whole.

Owner `providerSettings.vm.baseUrl` is required (for example
`https://vm-runner.example:8443`). Missing or malformed settings
fail SDK validation before any VM effect. The required key remains `baseUrl`;
there is no runtime default. It accepts HTTP(S), an optional path prefix, and one
trailing slash, but no userinfo, query, fragment, whitespace, or empty host.
Requests append their paths to the configured prefix. No argv or invocation field
selects a URL. Only broker
`allowedHosts` grants destinations; plaintext loopback still needs its explicit
grant, and secret bindings must authorize the configured host and path prefix.
The component imports SDK-owned HTTP, settings
and stdio interfaces; settings are available only during invoke. Asset WIT is a type
dependency, not ambient authority.

Exec/job JSON passes through, including `not_executed` on documented 400/413/502
responses and `unknown` + `jobId` on 202. Poll explicitly; nothing retries.

`ssh --cancel JOBID` ends one running job with a single `DELETE /v1/jobs/{jobId}` and
takes `{jobId}`. The session, its files and its open browser stay for the next command;
only `--close` removes them. vm-runner's answer passes through: `cancelled` ended the
job, and `finished` means it had already ended and its result is still readable with
`--job`. A 404 is `vm-unknown-job` (no job has that ID). A 502 is
`vm-cancel-unsupported`: this VM's guest cannot end commands yet, so the command runs on.
Grant `vm.job.cancel` and the `DELETE` method on its own; it does not come with `vm.exec`.

When an exec hands back `unknown` + `jobId`, the provider declares that job to Dekopon's
Stop (`dekopon:stop/work`) as work `vm.job.cancel` ends with `{jobId}`. A job read that
finds `executed` or `not_executed` declares it ended. When the person who started the
command presses Stop, Dekopon calls `vm.job.cancel` for each job still declared, under
that person's grants, so the files and browser stay. A broker older than 0.123 cannot
load this provider.
The response is JSON on stdout, with fixed failures on stderr; vm-runner caps each embedded stream at 64 KiB. Artifact reads accept
only flat names matching `^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$`, sent literally:
the broker refuses `%` in credentialed paths. Other names render
exit 2 with guidance to copy the file to a flat name under `/artifacts` first,
for example `ssh --secret DRN PROFILE -- cp 'dir/a b.png' /artifacts/shot.png`.
Listing still shows every path. Reads request bytes 0–65536: complete
UTF-8 text up to 64 KiB returns as a JSON string; otherwise output is
`{path,bytes,sha256,binary:true}`, without file contents. `bytes` is the complete size
from Content-Range, not the prefix length. A name ending `.png`, `.jpg`, `.jpeg`, `.gif` or `.mp4`
(any case) instead streams the full GET into a chat asset typed from the extension
(`.gif` is `image/gif`, `.mp4` is `video/mp4`), copied 64 KiB at a time, and attaches it only when the
bytes copied equal Content-Length, their SHA-256 matches the response header,
and they stay within the 8 MiB asset cap; output is the same metadata with
`attached:true`. Attach does not send the asset to chat; that needs a separate send.
The capability then also needs the asset grant and an HTTP
`maxResponseBytes` above 8 MiB. Lists return server JSON unchanged.
Other statuses produce fixed `vm-unauthorized`, `vm-conflict`, `vm-quota`,
`vm-bad-request`, `vm-unavailable` or `vm-failed` errors. Transport failures use the
broker HTTP error codes. When the host refuses a command's request, its reason follows
the code, for example `http-denied: persona: login expired before exec (retryable=true)`.
A quota refusal with counts tells the caller how many
sessions are in use and to close another host. Close refusals use
`vm-unknown-session`, `vm-session-delete-failed`, or `vm-session-delete-timeout`.
All returned content is untrusted.

See `examples/broker.yaml` and `examples/policies.cedar` for broker configuration.
The port must appear in allowedHosts: a bare hostname grants HTTPS port 443, not 8443.
Configure broker-only CA roots and non-public HTTPS access for cluster DNS.
The whole-invocation `timeoutMs` must cover the cold-session boot budget plus
`--timeout` (converted to milliseconds); the example allows 120000 ms for session
operations and 30000 ms for job polling. Increase it if the boot budget exceeds
95000 ms with the default 25-second exec timeout.
Artifact reads are ExternalWrite because create-or-get can create a quota-counted
session record; vm-runner boots lazily on exec. No deployment or release is implicit.

## Build and checks

Rust and wasm-tools versions follow the pinned shared provider-workflows v4 scaffold.
Build only `wasm32-unknown-unknown`, never WASI; normal dependencies are exact pins.

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --package dekopon-vm-provider --target wasm32-unknown-unknown --lib -- -D warnings
cargo deny --all-features check bans licenses sources advisories
RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --no-deps
../provider-workflows/build.sh
DEKOPON_PROVIDER_COMPONENT=$PWD/vm-provider.wasm cargo test --locked --workspace
```

The synthetic cassette `tests/cassettes/vm/0001-GET-v1-jobs-job-1.json` is authored
from the scripted `state: running` job response in `tests/secret_authority.rs`,
not recorded from a live service; `0002-GET-v1-jobs-job-1-prefer-wait-20.json` is
authored from vm-runner job-wait's `ExecResult` body for a `--wait 20` read.
Replay checks exact prefixed and configured cluster URIs, no query, the exact request headers (`prefer: wait=20` only with `--wait`), the unchanged absence of Accept, no guest Authorization, and output.
VM has no content URL inputs or model-facing API-origin controls.

Tests use native mocks and loopback broker HTTP only. The component test requires
`DEKOPON_PROVIDER_COMPONENT` and never silently skips. Release artifacts are
`vm-provider.wasm`, its SHA-256 sidecar, and
`ghcr.io/dekopon-agents/provider-vm:<version>`. See `RELEASE.md` for the shared workflow.
MIT OR Apache-2.0.
