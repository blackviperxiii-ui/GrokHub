# Creality profile data

Official OrcaSlicer **v2.5.4**, commit
`74449c731fb5ebcbb13dd950aa2016feef83a76c`:
[upstream profiles](https://github.com/OrcaSlicer/OrcaSlicer/tree/74449c731fb5ebcbb13dd950aa2016feef83a76c/resources/profiles).
The data retains its upstream AGPL-3.0 license (see LICENSE.txt); the archive
contains configuration data only, not slicer source or executable code.

`profiles.json.gz` is a lossless JSON repack of the vendor index and all
1,367 indexed JSON records (57 printer models, 122 machine records including
bases, 416 process records, 772 filament records). It includes every
inheritance parent referenced by the index. No values are rewritten. The bed
models, textures and cover images remain in the separately managed upstream
OrcaSlicer executable package; they are not needed for headless settings
materialization. For the verified Linux x86-64 release, all referenced bed
models and textures match the tagged source byte-for-byte.

Rebuild deterministically with:

```sh
git clone --depth 1 --branch v2.5.4 https://github.com/OrcaSlicer/OrcaSlicer.git /tmp/orca-profile-source
python3 scripts/bundle-creality-profiles.py /tmp/orca-profile-source
```

The loader resolves settings into a fresh per-job directory, exposes compatible
process/material choices, and feeds the files to the existing CLI runner. It
requires an exact printer/nozzle and never substitutes a generic printer.
Eleven upstream machine defaults name a missing process, and five nozzle
variants have no compatible filament in this pinned index. The loader reports
missing/incompatible selections instead of guessing. The K2 Plus 0.4/0.6/0.8
generic PLA default points at an incompatible K2-wide entry; we choose the
explicitly compatible K2 Plus PLA entry for those variants. TPU uses the
existing calibration opt-out policy; material feed and print approval remain
separate preflight checks. No printer is contacted in profile preparation.
