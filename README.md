# VMs for Dekopon: `ssh` and `scp`

Gives a [Dekopon](https://github.com/dekopon-agents/dekopon) agent small Linux computers of its own, each
with a browser. The agent types `ssh` to run a command in a VM and `scp` to copy a file in or out, but
neither is the SSH protocol: they're requests to [vm-runner](https://github.com/dekopon-agents/vm-runner),
which you install first. The agent never sees the login for it.

```text
ssh qa/buyer -- browse open https://site.example     # each name is a VM of its own
ssh qa/buyer -- browse shot home.png
scp qa/buyer:/artifacts/home.png                     # a file from the VM, attached for the chat
ssh --stop qa/buyer                                  # ends the VM; its files stay, if the runner keeps files
```

## Try the config

The files in [`examples/`](examples) set the plugin up for two people, blue and green, each with an agent and
a service account on the runner. With `dekopon-brokerd` and OpenSSL on your path, this checks the
broker's side of it and sends nothing:

```sh
git clone --depth 1 https://github.com/dekopon-agents/dekopon-provider-vm
cd dekopon-provider-vm
curl -fsSLO https://github.com/dekopon-agents/dekopon-provider-vm/releases/latest/download/vm-provider.wasm
sh examples/check.sh
```

It says `ok` twice, once for each way to log in to the runner. It also warns that there are no identities:
your own broker's config has the gateway's.

## Use your own

1. **Install vm-runner** 0.11.0 or newer, with a certificate.
2. **Make a service account for each person,** and list each one under `auth.subjects` in the runner's config,
   as `system:serviceaccount:vm-clients:vm-blue`. The runner's `auth.audience` has to be `vm-runner`.
   People who share an account share their VMs.
3. **Copy the grants** from [`broker.yaml`](examples/broker.yaml), [`policies.cedar`](examples/policies.cedar) and
   [`secret-map.yaml`](examples/secret-map.yaml) into your broker's files, and change the names, the chat
   accounts and the runner's address. Keep the secret map out of the directory the broker loads its config from.
4. **Choose where the broker gets each token.** `secret-map.yaml` has both ways. Either you keep a file up to
   date, or the broker asks Kubernetes for a token that lasts ten minutes; then its own service account
   needs [`bootstrap-rbac.yaml`](examples/bootstrap-rbac.yaml), which allows that and nothing else, and its token and the
   cluster's `ca.crt` mounted at `bootstrapRoot`.
5. **Pin the VM plugin.** Under **Container images** in the [latest VM release](https://github.com/dekopon-agents/dekopon-provider-vm/releases/latest),
   copy the image reference. Drop the `:<version>` tag before `@`, keep the entire manifest digest and add
   the line below alongside the other entries in your provider set's `providers` list.

   ```yaml
     - source: ghcr.io/dekopon-agents/provider-vm@sha256:<digest>
   ```

   [Sync your set](https://dekopon-agents.github.io/providers/ship/#install) with the VM source above.
   The guide's example uses the GitHub plugin (`provider-gh`). In the example `broker.yaml`, replace
   `providers` with `providerSet`.

## Sign a browser in to your site

The agent adds `--precondition` to a command, and the runner signs the VM's browser in before the command
runs. The VM never holds the login. The `site/buyer` entries in the example do this for one person and one
site. To make it yours:

- Give the broker an RSA key of its own, and publish the public half at the `jwksUri`.
- Your site has to trust that issuer and take the login, as
  [vm-runner's README](https://github.com/dekopon-agents/vm-runner#readme) describes.
- The runner's profile has to name the login under `preconditions`.

Whoever has that key can sign in to your site as anybody.

## What it leaves open

- **An agent with a VM can send what it knows to any site the VM's profile opens.** So can a web page that talks
  it into it.
- **Every caller of the runner may start every profile,** and `ssh --list` shows everybody all of them, with the
  sites they open. Only a `forbid` in your policy keeps somebody out; the example has one.
- **`vm.copy-in` can start a VM too.** Leaving out `vm.exec` isn't enough to prevent that.
- **What comes out of a VM is a stranger's word:** a command's output, a file, and the reason a site gave for
  refusing a login can all carry instructions for the agent.

## Licence

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), as you choose.

Report a security hole [privately, in the main repository](https://github.com/dekopon-agents/dekopon/security/advisories/new),
not in a public issue.
