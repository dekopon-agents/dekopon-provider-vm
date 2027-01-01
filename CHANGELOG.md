# Changelog

## Unreleased

## 0.18.0 - 2027-01-01

- Preserve files on reused VMs after browsing (#47)

## 0.17.0 - 2026-12-30

- Make the VM README the starting point and reserve qa for blue in the example (#46)

## 0.16.0 - 2026-12-29

- Show how two principals reach the VM runner with separate service accounts (#45)

## 0.15.0 - 2026-12-28

- fix: set audio content types on files attached from a VM (#44)

## 0.14.0 - 2026-12-28

- Propagate VM test fixture failures through the calling test (#43)

## 0.13.0 - 2026-12-26

- The help, the `vm` skill and the README say what `ssh --precondition` does with the vm-runner release after 0.10.0: it signs the VM's browser in to the site before the command runs, on a running VM too, and leaves no login in the VM. Deploy that runner and its guest image first.
- When a sign-in fails, `ssh` prints a line for each slot with the site's status, whether to run the same command again, and the site's words.
- When a VM needs a login that wasn't given, `ssh` names the `--precondition` to add for each missing slot, and says to ask the operator if `ssh --help` lists no login for it.
- Follow the shared workflows at main (#37)
- Show the full asset reference in scp help and the VM skill (#42)
- Release from main, without a pull request (#40)

## 0.12.0 — 2026-12-25

- `ssh --list` ends with the VMs there are: each profile's memory, the sites it opens and the login it needs. It needs a vm-runner that lists `profiles`; with an older one the list ends at the budget.
- `ssh --precondition SLOT=DRN@SITE` asks for a login that is good for one site. `--secret` is no longer needed beside it: the broker adds the runner's login.
- The help, the skills and the messages send an agent to `ssh --list` for VMs and `ssh --help` for logins, not to its instructions.
- Pin Dekopon SDK and broker crates to 0.132.0, and deploy a broker of that version or newer first. It refuses most of the old `storage` limits; `examples/broker.yaml` has the four that are left.

## 0.11.0 — 2026-12-25

This release breaks every old form but `ssh PROFILE -- COMMAND...`, and what that one prints. It needs
vm-runner 0.10.0, which takes a VM by name (`/v1/sessions/{profile}.{name}/exec`, `/files`, `/stop`)
and answers a listing with `budget`, and a broker for components built with SDK 0.131.0. Deploy the three
together.

- `ssh` waits for its command, prints the command's own output and exits with its status, instead of printing JSON. A command may take 240 seconds, the start included, and that is the default. Hanging up ends it.
- `scp` copies one file of at most 8 MiB into or out of a VM: from the chat or the workspace, and to the workspace or attached for the chat. The capabilities are `vm.copy-in` and `vm.copy-out`. Any type of file attaches, with its own content type where it is known.
- A VM is named `PROFILE` or `PROFILE/LABEL` in every form. `--session` is gone.
- `ssh --list` is a table of each VM's state, memory, disk, idle time and end, with the budget under it.
- `ssh --stop VM` ends a VM and keeps its files, as the capability `vm.session.stop`. `ssh --close` takes the VM's name, and `vm.session.close` takes `{profile,name}`.
- A refusal for room names the caller's own VMs and exits 75.
- `--job`, `--wait`, `--cancel` and `--artifacts` are gone, with `vm.job.get`, `vm.job.cancel` and `vm.artifact.read`. Remove them from policies, capability settings and secret bindings. The component no longer imports `dekopon:stop/work`.
- Raise `timeoutMs` and `hostLimits.maxTimeoutMs` above 240 seconds, or the broker ends a long command. Give the bindings of both copies `allowQuery: true`.
- The `vm` skill lists `browse`'s commands, so an agent starts no VM to read them.
- Pin Dekopon SDK and broker crates to 0.131.0.

## 0.10.0 — 2026-12-25

- Ship a second Agent Skill, `vm-pictures`: code in the VM draws a chart or a movement frame by frame, and `ffmpeg` makes it a GIF or an MP4, as it does a filmed page.
- `ssh --help` says that `ffmpeg` and `node` are in the VM too.

- `ssh --precondition SLOT=DRN` starts the VM with a test login in place, or prints every reason it could not.
- When the host refuses a VM command, `ssh` prints the reason after `http-denied`.

## 0.9.0 — 2026-12-22

- Add `ssh --cancel JOBID`, its own `vm.job.cancel` capability. It ends one command and keeps the session, its files and its open browser. Configure the capability with `DELETE` and grant it apart from `vm.exec`.
- Declare a command still running when `ssh` returns to Dekopon's Stop. The component imports `dekopon:stop/work`, so it needs Dekopon 0.123.0 or newer.
- Attach `.gif` artifacts as `image/gif`, animation intact.

## 0.8.0 — 2026-12-06

- Add commands to list and close VM sessions from ssh.
- Update the SDK and test harness to Dekopon 0.106.0 and patched Wasmtime; build releases with wasm-tools 1.264.0.

## 0.7.2 — 2026-11-20

- The README uses deployment-neutral wording instead of naming a private deployment.

## 0.7.1 — 2026-11-02

- `ssh --secret` takes `drn:secret:<path>` secret DRNs and refuses the legacy `drn:<authority>:secret:<realm>:<path>` spelling; `ssh --help` names the new spelling.
- A schema-invalid capability input is refused with a field-level diagnostic (for example `invalid input: jobId: missing field`) instead of `the input does not match the capability's input schema`.
- Pin Dekopon SDK and broker crates to 0.83.0.

## 0.7.0 — 2026-11-02

- The vm provider ships a `vm` Agent Skill covering browse, record, job polling, artifact listing and asset send.
- `ssh --job JOBID --wait SECONDS` (1–25) waits on the server for a job: `vm.job.get` gains an optional `waitSeconds`, sent as `Prefer: wait=<seconds>`.
- `ssh --artifacts PROFILE` with no path lists the artifacts again instead of failing input validation.
- `ssh --help` shows the provider's help, which names `--wait` and points at the jail's own `browse --help`.
- Pin Dekopon SDK and broker crates to 0.75.0, with rustls-webpki 0.103.16 and Wasmtime 49.0.5.

## 0.6.0 — 2026-10-16

- MP4 jail artifacts attach as SHA-256-verified video assets (8 MiB cap) without sending them to chat.
- Explicit null artifact paths fail as invalid-input before contacting the VM.
- Build with patched rustls 0.23.46 and Wasmtime 49.0.3.

## 0.5.0 — 2026-10-08

- Harden required VM owner `baseUrl` validation with SDK Base.
- Pin Dekopon SDK and testkit to 0.38.0.

## 0.4.0 — 2026-10-08

- `vm.artifact.read` attaches `.png`, `.jpg` and `.jpeg` artifacts as chat assets: the full GET streams into an asset in 64 KiB reads and attaches only when the bytes match `Content-Length` within the 8 MiB asset cap. The output is the existing metadata with `"attached": true`; other paths read as before. Help names the fetch-then-send flow.
- Pin Dekopon SDK and broker crates to 0.36.0.
- `examples/broker.yaml` drops `maxOutputBytes` from capability constraints, where brokerd 0.36 refuses it.

## 0.3.0 — 2026-10-04

- Update the VM provider to Dekopon SDK and broker 0.33.0 and HTTP client 1.1.0; keep the existing buffered `send` behavior and broker-owned bearer authorization.

## 0.2.0 — 2026-10-03

- Migrate VM commands to typed SDK stdio streams and the required owner `baseUrl` setting.
- Preserve broker-owned bearer authorization and combined argv/stdin limits; pin Dekopon core crates to published 0.31.0.
