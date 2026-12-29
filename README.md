# dekopon-provider-vm

Dekopon provider for vm-runner's small VMs. It adds two command words, `ssh` and `scp`. Neither is
the SSH transport. The broker owns HTTP, credentials and authorization.

[Try two callers offline](#try-two-callers-offline) to check runner access and a separate browser login.

```text
ssh qa/buyer -- browse open https://site.example     # one VM per name
scp chat-asset:3 qa/buyer:cart.csv                   # a file from the chat, in
scp notes/cart.csv qa/buyer:cart.csv                 # a workspace file, in
scp qa/buyer:/artifacts/checkout.mp4 .               # out, to the workspace
scp qa/buyer:/artifacts/home.png                     # out, attached for the chat
ssh --list
ssh --stop qa/buyer                                  # ends the VM, keeps its files
ssh --close qa/buyer                                 # ends it and deletes them
```

A VM is named `PROFILE` or `PROFILE/LABEL`, in every form and in the listing. Both parts match
`^[a-z0-9][a-z0-9-]{0,62}$`. `PROFILE` alone is the VM that the runner calls `PROFILE.default`.

`ssh` starts the VM if needed, waits for the command, prints its output and exits with its status.
Arguments after `--` are one argv, not a shell line. A command may have 70 words and, with its piped
stdin, 24,576 bytes; stdin must be UTF-8. It may take 240 seconds, the start included.
`--timeout SECONDS` shortens that. When the caller hangs up, the broker drops the connection and the
runner ends the command. The provider sends one request for each command line and repeats none.

`scp` copies one file of at most 8 MiB, in or out. It checks the length and the SHA-256 of a file that
comes out before the file appears in the workspace or the chat. A path without a leading slash is
under the VM's `/home/jail`. Attaching does not send: that needs a separate send.
`scp` sets the attachment's content type from the file extension. It recognizes `.mp4`, `.mp3`,
`.wav`, `.ogg`, `.opus`, `.m4a`, `.aac`, `.flac`, `.png`, `.jpg`, `.jpeg`, `.gif`, `.txt`, `.csv`, `.md`,
`.json`, `.html`, `.pdf`, `.xlsx` and `.docx`. Other files use `application/octet-stream`.

| Exit status | When |
|---|---|
| the command's own | it ran to its end |
| 2 | the command line is wrong; nothing was sent |
| 75 | there is no room for another VM; the runner's sentence names the caller's VMs |
| 124 | the time limit ended the command |
| 128 and the signal | a signal ended the command: 137 when it was killed |
| 255 | `ssh` or `scp` itself failed and says how, or the command exited 255 |

When the answer is lost, for example because the runner was restarted, the message says that the command
may have run or that the file may have been copied. Look before repeating it.

The runner's own sentences reach the caller, with the VM's name written as `ssh` takes it. The runner
gives at most 64 KiB of stdout, and `ssh` says on stderr when that was cut. The broker passes on
1 KiB of stderr, so `ssh` keeps its end. All of it is untrusted.

`ssh --list` ends with every profile the runner has, the sites it opens and the logins it needs:

```text
VMs you can ask for:
  qa      1152 MiB  opens https://*.site.example
                    needs a login: --precondition persona=LOGIN@SITE (your logins: ssh --help)
  travel   640 MiB  opens https://www.maps.example, https://*.maps.example
If a rule refuses a start, that is final: this person or this chat isn't allowed that VM. Say so, and don't try another name.
```

The list is the same for everybody. Who may start a profile is for the broker's policy to say, with a
`forbid` on the path `/v1/sessions/PROFILE.*`, after any prefix in `baseUrl`. The broker then refuses
the command, or a copy that would start the VM, before the runner hears of it.

## Capabilities

| Capability | Effect / risk | Request to the runner |
|---|---|---|
| `vm.exec` | ExternalWrite / High | `POST /v1/sessions/{vm}/exec` |
| `vm.copy-in` | LocalWrite / Low | `PUT /v1/sessions/{vm}/files?path=PATH` |
| `vm.copy-out` | LocalWrite / Low | `GET /v1/sessions/{vm}/files?path=PATH` |
| `vm.session.list` | ReadOnly / Low | `GET /v1/sessions` |
| `vm.session.stop` | ExternalWrite / Low | `POST /v1/sessions/{vm}/stop` |
| `vm.session.close` | ExternalWrite / Low | `DELETE /v1/sessions/{vm}` |

Grant each on its own. `vm.copy-in` can start a VM. The two copies are local writes because the broker
gives a workspace to no external write.

It needs vm-runner 0.10.0 or later, which has these routes: one that takes a VM by name, copies a file by a path in the
query, answers a listing with `budget` and has `stop`. `ssh --list` shows the profiles of a runner
that lists them. `--precondition` needs the vm-runner release after 0.10.0, the first that signs the
browser in from outside the VM. It needs a broker that runs components built with SDK 0.132.0.

## Try two callers offline

Start in the checkout root with OpenSSL and `dekopon-brokerd` on PATH. The checker used here
ships in the [Dekopon 0.223.0 archive](https://github.com/dekopon-agents/dekopon/releases/tag/v0.223.0).
The first two commands build the component with the pinned Rust toolchain and wasm-tools.
Skip them if you already have the matching `vm-provider.wasm` in the checkout root.
The last command needs Rust and the locked test dependencies.

```sh
cargo build --locked --release --target wasm32-unknown-unknown --lib
wasm-tools component new target/wasm32-unknown-unknown/release/dekopon_vm_provider.wasm -o vm-provider.wasm
export DEKOPON_PROVIDER_COMPONENT="$PWD/vm-provider.wasm"
sh examples/check.sh
cargo test --locked --test commands example_
```

[The check script](examples/check.sh) copies the component and policy into a new private directory,
rewrites the example paths there, makes throwaway files, a CA and a signing key, then runs
`dekopon-brokerd check --materialized "$work/broker.yaml"` for each runner source. Expect two
`ok` results. The warning about no identities is expected. A running broker also needs its
gateway peer and chat attestation configured.

[The command tests](tests/commands.rs) run the component through the pinned broker with attested
chats and a loopback runner. They simulate file contents, issuance and signing. For both sources,
each caller can list and copy as its own account. For example, blue's
`ssh --list --secret drn:secret:vm/green` fails before a runner call. Only blue can sign in as the
buyer, and only at `https://pr-12.site.example`. The tests also inspect the bootstrap grant.
No cluster, live runner or browser is needed.

## Configuration

### Runner identities

[broker.yaml](examples/broker.yaml) pairs each chat subject with a principal and gives each
agent a default runner DRN. [policies.cedar](examples/policies.cedar) pairs each principal with
its agent for VM commands and names its bearer in a `secret.use` permit. The broker also permits
default selections automatically, so keep each runner DRN on its own agent.

| Principal | Agent | Runner default | Service account in `vm-clients` |
|---|---|---|---|
| `blue-caller` | `blue-agent` | `drn:secret:vm/blue` | `vm-blue` |
| `green-caller` | `green-agent` | `drn:secret:vm/green` | `vm-green` |

Install [secret-map.yaml](examples/secret-map.yaml) at `secretMapPath` as a broker-owned 0600
file **outside** any broker fragment directory. Keep credentials out of `providerSettings`.
Choose one source per runner DRN. Both use the same bindings and Cedar policy.

- **Files** — As shipped, each `secureFile` points to a different broker-owned 0600 regular file
  containing that account's runner bearer. Keep it current and avoid projected-volume symlinks.
- **Kubernetes** — Replace each `secureFile` line with the commented `kubernetesTokenRequest`
  source below it. Mount the broker bootstrap account's projected API token and cluster CA
  at `bootstrapRoot` with the indicated keys. [bootstrap-rbac.yaml](examples/bootstrap-rbac.yaml)
  shows the Role and RoleBinding for `broker/vm-bootstrap`. It can create
  [serviceaccounts/token subresources](https://kubernetes.io/docs/reference/access-authn-authz/rbac/#referring-to-resources)
  for `vm-blue` and `vm-green` in `vm-clients` only. The Role limits account names. Each source
  requests a 600-second lifetime and audience `vm-runner`.

The runner must accept that audience and authorize both
`system:serviceaccount:vm-clients:vm-blue` and `system:serviceaccount:vm-clients:vm-green`
for the listed operations. The bootstrap account only calls the Kubernetes API. The broker
adds the selected bearer to the runner request. Neither agent nor provider gets the bytes.

### Provider settings and limits

`providerSettings.vm`:

- `baseUrl` is required, for example `https://vm-runner.example:8443`. It takes HTTP or HTTPS and an
  optional path prefix, and no userinfo, query or fragment. Only the broker's `allowedHosts` grants a
  destination, and the port must appear there: a bare hostname grants port 443.
- `workspace` is optional and true. Set it to false where the copies have no workspace grant. `scp`
  then names the attach form instead of failing with the broker's storage error.

Limits:

- `timeoutMs` and `hostLimits.maxTimeoutMs` must exceed 240 seconds, and
  `serverLimits.shutdownGraceMs` must exceed them.
- A workspace file on its way in counts against `vm.copy-in`'s `maxRequestBytes`.
- `vm.copy-out`'s `maxResponseBytes` should let the runner's largest file through, or a file that is
  too large fails with the broker's words instead of its size.
- Both copies need read-write workspace storage. `vm.copy-out` also needs `asset.attach`.
- With a storage grant on either copy, the broker answers every `ssh` and `scp` from a caller outside a
  chat with 127, `ssh --list` too. Where such callers need `ssh`, leave out both storage grants and set
  `workspace` to false.
- The secret bindings of both copies need `allowQuery: true`, because the file's path is in the query.

### Optional site login

Blue's `credentials.vm.pick` lists `drn:secret:site/buyer` separately. Its `signedJwt` source
names one exact audience. Use a broker-only RSA key and publish its public key at `jwksUri`.
The site must trust the issuer and claims, and the runner profile must take the `persona` slot.
To omit this login, remove the pick, its map entry and the `blue-buyer` Cedar permit together.

`--precondition SLOT=DRN@SITE` signs the VM's browser in to `SITE` before the command runs. There is no
login page to fill in and no file to read:

```text
ssh --precondition persona=drn:secret:site/buyer@https://pr-12.site.example qa -- browse open https://pr-12.site.example
```

Any command can carry it, on a running VM too: to become someone else, or after the site's own logout,
send the next command with a login. The command that starts a VM, a stopped one included, needs every
login its profile names. `scp` carries none. Repeat the flag for another slot. `SITE` is the one site
the login is for: `https://` and a host, with an optional port. The broker checks it against the login's own sites and
signs a login for that site alone. A login for a single site needs no `@SITE`. The broker adds the
runner's default bearer. `--secret` selects a permitted runner DRN.

An explicit runner selection alone travels as `secretUse.httpBearer`. With a login, the provider
proposes `secretUse.vmPreconditions` with slots, DRNs and sites outside the command input.
The broker signs the login and adds it to the request out of the provider's sight. The buyer's
`secret.use` permit and binding allow a single `vmPrecondition` injection on `vm.exec`'s
POST to the runner under `/v1/sessions`. A broker refusal names the slot before any runner call.
The copy bindings only carry the runner bearer. Their query permission carries a file path.
A copy cannot supply a precondition or sign in the browser. Start a VM that requires a login
with `ssh --precondition` before copying in.

When a sign-in fails, the command doesn't run, and the VM stays as it was. `ssh` prints a line for each
slot that failed: the site's status, whether to run the same command again, and the site's words,
shortened to fit the broker's 1 KiB:

```text
ssh: not run: precondition failed
  persona: refused (status 401); don't run the same command again: the login was already used
  admin: refused (status 503); run the same command again, it brings a new login: Back in a minute
```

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

`tests/fixtures/browse-help.txt` is the text of `browse --help` in vm-runner's `images/guest/browse`.
A test holds the skill's list to it, and a CI job of its own holds it to vm-runner's `main`.

Tests use native mocks and loopback broker HTTP only. The component test requires
`DEKOPON_PROVIDER_COMPONENT` and never silently skips. Release artifacts are
`vm-provider.wasm`, its SHA-256 sidecar, and
`ghcr.io/dekopon-agents/provider-vm:<version>`. See `RELEASE.md` for the shared workflow.
MIT OR Apache-2.0.
