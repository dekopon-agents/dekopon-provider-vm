# Changelog

## Unreleased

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
