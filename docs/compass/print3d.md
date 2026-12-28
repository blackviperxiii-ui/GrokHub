# Compass: print3d (paint in 3MF files)

## Owns
- `crates/nyx-core/src/print3d/`: what is inside a print file. Today that is the `paint_color` paint in a 3MF: reading it, naming its filaments, and putting it back after an edit.
- Nothing here opens a printer or a socket. That is [creality](creality.md).

## Quick commands
- `cargo test -p nyx-core --lib print3d --locked`

## Key files
- `crates/nyx-core/src/print3d/paint.rs`: one triangle's code. `Paint::decode`, `encode`, `map`, and `HighForm`.
- `crates/nyx-core/src/print3d/painted.rs`: a whole package. `Painted::read`, `read_summary`, `apply`, `colour`, `default_filament`, `extract_plate_gcode`.
- `crates/nyx-core/data/test_painted_3mf/`: parts painted in Bambu Studio, with their source and license.

## Change recipe
- An edit that keeps the triangles (move, scale): `Painted::read` the original, run the tool, `apply` to its output. Tell the person about every part in `stripped`.
- A recolour: change the paint in `Painted::parts`, then `apply`. Paint a tool put on a part `Painted` knows is replaced.
- New fixture: check its license first, and take account ids out.

## What breaks it
- Reading slicer source to settle a question. The slicers that share this code are AGPL; use published notes or a file a slicer saved.
- Counting filaments from 0. States, `extruder` values and slots count from 1, the palette from 0.
- Reordering a triangle's corners: a cut is placed by that order, so `apply` treats it as a new mesh. Renumbering objects: parts are matched by object id.

## What depends on it
- Nothing yet.

## Non-obvious
- Slicers write filament 17 and up in two ways (`HighForm`). `Painted::read` takes the Bambu Studio one unless a code can only be read the other way, and `apply` writes the same one back.
- Two build objects can share one mesh and print it in different filaments, so `default_filament` needs both ids.
- PrusaSlicer writes the same codes under its own attribute name, which `Painted` doesn't look for.

## See also
- [creality](creality.md), [nyx-core](nyx-core.md)
