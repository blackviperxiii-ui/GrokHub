# Compass: Matter controller sidecar (Order 0.144)

## Owns
- matter.js 0.18.x TypeScript sidecar over stdio JSON-RPC (`sidecars/matter-controller/`).
- Lazy download + sha256 seal in `crates/nyx-core/src/matter_sidecar.rs` (not in the installer).
- Fabric credentials: keychain `matter-fabric-<id>` and `{config}/home/fabric/*.sealed`.

## Quick commands
- `cargo test -p nyx-core --locked matter_sidecar`
- `cargo test -p nyx-agent --locked matter::`
- `cd sidecars/matter-controller && npm install && MATTER_VIRTUAL=1 npm start`

## Key files
- `sidecars/matter-controller/src/main.ts`: commission/read/invoke/remove.
- `crates/nyx-core/src/matter_sidecar.rs` and `crates/nyx-core/data/matter_sidecar.json`.
- `crates/nyx-agent/src/matter/`: rpc, store, ensure triggers.

## Change recipe
- New RPC method: add to the sidecar and `matter/rpc.rs`, with a literal test.
- New platform asset: pin url/size/sha256 in the manifest; keep installer clean.

## What breaks it
- Bundling the sidecar or Node into `src-tauri/tauri.conf.json`.
- Writing fabric root key bytes into plain files under `home/fabric/`.
- Sealing after a sha256 mismatch.

## What depends on it
- Future Home Matter tools and Add-a-device UI (Orders after 0.144).

## Non-obvious
- `MATTER_VIRTUAL=1` embeds an OnOff device for the `34970112332` round trip.
- Bad pairing codes must return error code `pase_failed`.

## See also
- [home-lan](home-lan.md), [home-assistant](home-assistant.md)
