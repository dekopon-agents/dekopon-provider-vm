# Contributing

Build and test the way CI does, in [provider-workflows](https://github.com/dekopon-agents/provider-workflows):

```sh
git clone --depth 1 https://github.com/dekopon-agents/provider-workflows ../provider-workflows
../provider-workflows/build.sh
DEKOPON_PROVIDER_COMPONENT=$PWD/vm-provider.wasm cargo test --locked --workspace
```

- An error never repeats a login the broker holds. It does repeat an option it doesn't know, and the runner's
  and the host's sentences pass through.
- The plugin gets no network, file system or process of its own. Everything goes through what the broker grants.
- A release is **Release from main**, run twice: without `publish_commit` for a preview, then with the commit
  the preview shows. Start from a commit whose CI passed. Pick a version that `ghcr.io/dekopon-agents/provider-vm` doesn't have yet: nothing checks,
  and the new image would take the old one's tag.
  A release that fails late has already pushed its image: take the next version.
