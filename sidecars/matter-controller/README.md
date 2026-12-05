# Matter controller sidecar

TypeScript Matter controller on `@matter/main` 0.18.x. The Rust core drives it
over stdio JSON-RPC (`commission`, `read`, `invoke`, `remove`). Fabric storage
calls go back to Rust (`storage.get` / `set` / `delete`); key bytes never land
in plain files.

This package is **not** bundled in the installer. Nyx Agent lazy-downloads a
pinned, sha256-sealed archive the first time smart home needs it.

## Local

```sh
npm install
MATTER_VIRTUAL=1 npm start
```

`MATTER_VIRTUAL=1` embeds a matter.js OnOff device on a `NetworkSimulator` so
`commission("34970112332")` then `read(..., "OnOff", "onOff")` works offline.
