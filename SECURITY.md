# Security

Report vulnerabilities privately through GitHub Security Advisories. Never include credentials
or private command or file contents in public issues.

## Trust boundary

Only the broker links this component's HTTP, asset, workspace and owner-settings imports. There is no
WASI, socket, process or environment access, and no filesystem but the workspace the broker grants.
`ssh` and `scp` propose operations; they grant nothing.
Exec is ExternalWrite/High because arbitrary guest commands may make network requests.
What a command prints, a file from a VM and the runner's sentences are untrusted, including possible
prompt injection.

## Secrets

`--secret DRN` proposes a public name outside the closed invocation input. The broker requires
both a Cedar grant and an owner-authored private-map binding before resolving or injecting
Bearer credentials. The provider never sets Authorization or receives token bytes.
Settings select an endpoint but grant no authority; broker constraints remain authoritative.
Bind the token narrowly to the vm-runner authority and the `/v1/sessions` path prefix. Allow a query
only for the two copies, whose file path travels in it.
