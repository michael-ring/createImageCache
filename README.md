# createImageCache

A command-line tool that walks an astrophotography directory tree, collects the
metadata of every FITS image, and writes a small jpg preview of each one into a
tidy `<alias>/<object>/` folder structure. The full metadata is embedded in each
jpg, so the previews can be indexed without opening the 100 MB originals.

Written in Rust. Builds for macOS (arm64, x86_64), Linux (x86_64) and Windows
(x86_64).

## What it does

For every `*.fits` file below `--basedir`:

1. Loads the matching `ImageMetaData*.json` files (N.I.N.A. style) in the same
   directories.
2. Fills the gaps from the FITS header (header only, never the pixels).
3. Computes what is still missing: Sun and Moon angles, image statistics, star
   count, HFR, FWHM and eccentricity, and the plate-solved position and rotation.
4. Finds the scope alias from the telescope name (and site latitude) using
   `createImageCache.json`.
5. With `--targetdir`, writes `<targetdir>/<alias>/<Object>/<name>.jpg` with the
   metadata stored as JSON in the jpg comment.

Frames whose `IMAGETYP` is `BIAS`, `FLAT`, `DARK` or `SNAPSHOT` are skipped.
Without `--targetdir` nothing is written. XISF files are found but not read yet.

The tool is safe to re-run. An existing jpg is never replaced. A jpg whose
embedded metadata lacks keys only gets its comment rewritten, and a complete
one is left alone.

## Install

```
cargo build --release
```

`./build-all.sh` builds all four targets into `dist/`. It needs `rustup`, `zig`
and `cargo-zigbuild` (see `AGENTS.md`, "Tools and environment"). It also copies
`createImageCache.json.sample` and `License.md` next to the binaries.

## Usage

```
createImageCache --basedir <DIR> [--targetdir <DIR>] [options]
```

| Option | Meaning |
|---|---|
| `--basedir <DIR>` | Root of the tree to search. Required, except with `--download-catalogs`. |
| `--targetdir <DIR>` | Where the previews go, as `<alias>/<Object>/<name>.jpg`. |
| `--stretch <METHOD>` | Stretch of the preview. Default `nina`. `all` writes one jpg per method (`<name>.<method>.jpg`). |
| `--dry-run` | List what would be written, change nothing. Needs `--targetdir`. |
| `--platesolve-timeout <SECONDS>` | Time allowed per frame for plate solving. Default 10. |
| `--download-catalogs` | Download the Seiza star catalogs (2.8 GB) for plate solving, then exit. |
| `--detect-alias-object` | Print `<alias>/<object>` of the first matching image and exit with 0. Exit 1 if there is none. |
| `-v`, `--verbose` | Show the time and result of each step per file. |
| `--config <FILE>` | Configuration file. See below. |

Examples:

```
# Write previews
createImageCache --basedir /data/astro --targetdir /data/previews

# See what would happen
createImageCache --basedir /data/astro --targetdir /data/previews --dry-run

# Which folder does this tree belong in?
createImageCache --basedir /data/astro/2026-11-30 --detect-alias-object
# cdk14/NGC 2467
```

Exit codes: 0 on success, 1 if any error was reported or the configuration is
unusable, 2 for a usage error.

## Configuration

`createImageCache.json` maps telescope names to short aliases. Each alias becomes
the first folder level of the previews. The file is looked for next to the
program, then in the directory above, then in the one above that, and finally
in the per-user configuration directory: `~/Library/Application
Support/createImageCache/` on macOS, `%APPDATA%\createImageCache\` on Windows,
`~/.config/createImageCache/` on Linux. `--config` names a file explicitly.
Releases contain `createImageCache.json.sample` with placeholder aliases; copy
it to `createImageCache.json` in one of these places and edit it.

```json
{
  "telescopealiases": {
    "sharpy":  { "TELESCOPE": ["SQA-55", "SQA55"] },
    "rh-305":  { "TELESCOPE": "305" },
    "cdk17cl": { "TELESCOPE": ["PW17", "CDK17"], "SITELAT": "-30 28 12" },
    "cdk17nm": { "TELESCOPE": ["PW17", "CDK17"], "SITELAT": "35 19 52" }
  }
}
```

All conditions of an alias must hold. Use `SITELAT` (`DD MM SS` or decimal
degrees) to tell apart a telescope name that is used at several sites. A
telescope that matches no alias, or more than one, is reported as an error
that shows what to add.

## Plate solving catalogs

Plate solving (`SolvedRA`, `SolvedDEC`, `SolvedRotation`) needs the Seiza star
catalogs. Without them the run still writes previews and reports one error.

```
createImageCache --download-catalogs
```

This downloads about 2.8 GB (3.6 GB on disk) into `SEIZA_CATALOG_DIR`, or the
platform's data directory. Downloads are checked against SHA-256 sums.

## Embedded metadata

Each jpg carries one line of JSON in its comment segment with these 35 fields,
`null` where no source had a value:

```
FilterName, ExposureStart, Duration, CameraTemp,
ADUStDev, ADUMean, ADUMedian, ADUMin, ADUMax,
DetectedStars, HFR, FWHM, Eccentricity, PSFSignalWeight,
GuidingRMSArcSec, GuidingRMSRAArcSec, GuidingRMSDECArcSec,
FocuserPosition, RotatorPosition, PierSide,
Telescope, Alias, SiteLat, SiteLong,
Object, ObjectRA, ObjectDEC, ObjectROT,
SolvedRA, SolvedDEC, SolvedRotation,
CloudCover, SunAngle, MoonAngle, Mpsas
```

Read it back with `exiftool -Comment x.jpg` or `file x.jpg`.

## Development

```
cargo test
cargo clippy --all-targets
cargo fmt
```

`test/` holds real frames and is read-only input for the tests.
`AGENTS.md` describes the full behavior, design decisions and coding rules.

## License

0BSD, see `License.md`. It also lists the licenses of all crates in the build.
