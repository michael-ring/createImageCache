# AGENTS.md

Guidance for people and AI agents working on this repository.

## What this project is

`createImageCache` is a command-line tool (Rust) that recursively reads a astrophotography
directory tree and creates jpg previews of the found fits or xisf files.
It builds for macOS (arm64, x86_64), Linux (x86_64) and Windows (x86_64).

```
createImageCache
```

### Behavior, in the order it runs

**Steps 5 to 10 run image by image, not step by step.** Steps 1 to 4 (command
line, scan, JSON) run once for the whole tree. After that every FITS image is
taken through steps 5 to 10 completely, including its jpg and the metadata tag
in it, before the next image is started. The jpg of an image therefore exists as
soon as its own work is done, and the work that is not needed is decided first
(see "Deciding what an image needs"). The numbering below is the order of the
steps within one image.

1. **Read the command line and the configuration.** Parsed with `clap` (derive
   API); `--help` and `--version` are generated.
   - `--basedir <dir>` (required, except with `--download-catalogs`): root of the
     tree to search.
   - `--download-catalogs` (stands alone): download the catalogs the plate solver
     needs and exit; see "Catalogs".
   - `--targetdir <dir>` (optional): where the jpg previews are stored, as
     `<targetdir>/<alias>/<Object>/<stem>.jpg`. Without it nothing is written.
   - `--stretch <method>` (default `nina`, decided after comparing all
     methods on the test data): how the linear image is stretched. `all` writes one jpg per
     method, named `<stem>.<method>.jpg`. See "Stretching".
   - `--dry-run` (needs `--targetdir`): list the previews that would be written
     or get new metadata, without writing anything. Only the FITS header is read
     (for the `IMAGETYP` check and to find the directory), never the pixels.
   - `--detect-alias-object` (needs `--basedir`; not with `--targetdir`,
     `--dry-run` or `--download-catalogs`): print `<alias>/<object>` of the first
     FITS image whose `Telescope` (and `SiteLat`, where the configuration asks
     for it) matches exactly one alias and that has an `Object`, as soon as it
     is found, then exit with 0. The object is written as in the target
     directory name (see "Telescope aliases") and the separator is always `/`,
     for example `cdk14/NGC 2467`. Only the JSON files and FITS headers are
     read, never pixels or catalogs. Bias, flat, dark and snapshot frames are
     passed over. If no image gives a result the exit code is 1 with an error on
     stderr.
   - `--verbose`, `-v` (optional): for every file, show how long each of the
     steps 5 to 8 took and what it did; see "Output".
   - `--platesolve-timeout <seconds>` (default 10, at least 1): how long a
     single frame may take to plate solve, hinted and blind attempts together.
     A frame that does not solve in time is a warning, not an error; its solved
     fields stay empty. Raise it for wide-field frames that need a blind solve.
   - `--config <file>` (optional): the configuration file. Default:
     `createImageCache.json`, looked for in the directory of the program, then
     the directory above it, then the one above that, then the per-user
     configuration directory (`config::user_config_dir`:
     `~/Library/Application Support/createImageCache` on macOS,
     `%APPDATA%\createImageCache` on Windows, `$XDG_CONFIG_HOME/createImageCache`
     or `~/.config/createImageCache` elsewhere), so a copy installed inside an
     application bundle finds a configuration the user can edit; the first one
     found is used, and if none exists the error lists the paths
     (with `cargo run` pass `--config createImageCache.json`).

   A leading `~` in a path argument (`~`, `~/x`, `~\x`) is replaced by the home
   directory (`HOME`, or `USERPROFILE` on Windows), because the shell does not
   do it for `--targetdir=~/x`, for quoted values or on Windows. `~user` is not
   expanded. Without a home directory variable it is a usage error.
   A path argument that starts with `=` (typically `--targetdir =C:\out` with a
   space before the `=`) is a usage error with a hint, because it would
   otherwise name a directory that Windows rejects ("os error 123") when the
   first jpg is written.

   Usage errors exit with 2 and print the usage to stderr. The configuration is
   read and checked before any image is touched; a missing or invalid file stops
   the run with exit code 1 and a message that says what is wrong and where (see
   "Telescope aliases"). Then the Seiza catalogs are looked for, and if they are
   missing the user is told how to download them (see "Catalogs").
2. Recursively search the directory tree for `*.xisf` and `*.fits` files
   (extension compared case-insensitively). Create a unique list of the
   directories where files were found. A FITS file whose `IMAGETYP` header is
   `BIAS`, `FLAT`, `DARK` or `SNAPSHOT` (case-insensitive, surrounding spaces
   ignored) is skipped completely in steps 5 to 10: no `Working on` line, no
   preview, no error. The check reads only the header, before anything else is
   done for the image. A file without `IMAGETYP`, or whose header cannot be
   read, is not skipped. XISF files are not checked, because their headers are
   not read yet.
3. Base your work on a metadata structure with the fields below. For each image
   found in a directory, create a key that consists of the stem of the file
   name; it points to that image's metadata structure. All fields start empty.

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

   `Alias` is the scope alias of step 9. It is filled when the image is routed
   to its directory; `ImageMetaData*.json` never contains it.
4. **Load the JSON metadata.** For each directory in the list, load every file
   whose name matches `ImageMetaData*.json` (case-insensitive). Both
   `ImageMetaData.json` and `ImageMetaData-2025-12-07.json` occur in the test
   data. Iterate through the objects in each file. Take the stem of the
   `FilePath` value as the key into the structure. `FilePath` holds a Windows
   path (for example `C:/Users/Pilot/Pictures/x.fits`), so split on both `/`
   and `\` and take the last segment, then strip the extension. Do not use
   `Path::file_stem` on it, because `\` is not a separator on macOS and Linux.
   Fill the structure with the matching JSON fields; JSON fields that are not in
   the structure (for example `Gain`, `Airmass`) are ignored. Entries whose key
   matches no image found on disk are ignored.
   - Float values are reduced to two decimal places (truncated to two digits).
   - `ExposureStart` in the JSON has no seconds (`"2026-11-30 02:09"`). Add them
     from `ExposureStartUTC` (example `"2026-11-30T05:09:11.2142967Z"`): take the
     seconds without decimals (`11`) and append them (`"2026-11-30 02:09:11"`).
5. **Fill gaps from the FITS header.** For each image, for each field that is
   empty, try the FITS header of the image file. Only the header is read, never
   the pixel data (files are about 200 MB). FITS keywords are matched
   case-insensitively. Mapping (FITS keyword to structure field):

   | FITS keyword | Field | Notes |
   |---|---|---|
   | `EXPOSURE` | `Duration` | |
   | `DATE-LOC` | `ExposureStart` | reformat to `YYYY-MM-DD hh:mm:ss`, drop decimals |
   | `CCD-TEMP` | `CameraTemp` | |
   | `TELESCOP` | `Telescope` | |
   | `PIERSIDE` | `PierSide` | |
   | `SITELAT` | `SiteLat` | sexagesimal, see below |
   | `SITELONG` | `SiteLong` | sexagesimal, see below |
   | `FILTER` | `FilterName` | |
   | `OBJECT` | `Object` | |
   | `OBJCTRA` | `ObjectRA` | |
   | `OBJCTDEC` | `ObjectDEC` | |
   | `OBJCTROT` | `ObjectROT` | |
   | `FOCUSPOS` | `FocuserPosition` | |
   | `ROTATOR` | `RotatorPosition` | |
   | `CLOUDCVR` | `CloudCover` | |
   | `MPSAS` | `Mpsas` | |
   | `SUNANGLE` | `SunAngle` | |
   | `MOONANGL` | `MoonAngle` | |

   - Float values are reduced to two decimal places, as in step 4.
   - `SiteLat` and `SiteLong` are never rounded to two decimals. They are
     converted to signed sexagesimal `DD MM SS` with no decimals, whatever their
     source (FITS or JSON). Seconds are truncated, with carry into
     minutes and degrees. Example: `-30.52631` becomes `-30 31 34`.
6. **Compute Sun and Moon angles.** For each FITS image that still has an empty
   `SunAngle` or `MoonAngle`, and has `ObjectRA`, `ObjectDEC`, `SiteLat` and
   `SiteLong` filled, compute the angle between the target and the Sun or Moon
   as described under "Decisions so far". The exposure time comes from the FITS
   header (`DATE-AVG`, else `DATE-OBS`, both UTC). Only empty fields are filled.
   If an input is missing the fields stay empty and no error is raised. In the
   test data the headers already carry both angles, so this step is a fallback.
7. **Compute from pixel data.** For each FITS image that still has an empty
   field among `ADUMin`, `ADUMax`, `ADUMean`, `ADUMedian`, `ADUStDev`,
   `DetectedStars`, `HFR`, `FWHM`, `Eccentricity` or `PSFSignalWeight`, read the
   pixels and compute
   those fields, as described under "Decisions so far". Only empty fields are
   filled, so JSON values win, and an image whose ten fields are all filled is
   not opened. An image whose
   header could not be read in step 5 is skipped here.
8. **Plate solve.** For each FITS image that has an empty `SolvedRA`,
   `SolvedDEC` or `SolvedRotation`, solve the frame with `seiza` and fill them,
   as described under "Plate solving". An image that does not solve is a warning
   on stderr and leaves the fields empty; it is not an error. Missing star
   catalogs are one error for the whole run, reported at startup (see
   "Catalogs"); no frame is tried then.
9. **Resolve scope and target directory.** For the FITS image, find its scope
   alias from `Telescope` and `SiteLat` and make its directory name, as
   described under "Telescope aliases". Problems are reported on stderr once per
   cause, with the number of images and one example, and make the exit code 1.
   The alias name is also stored in the image's `Alias` field, so it ends up in
   the embedded metadata.
10. **Write previews.** With `--targetdir`, write the jpg of the image if it got
   a directory in step 9, as described under "Stretching", with the metadata
   structure embedded right after the jpg is encoded, or complete the metadata of
   an existing jpg. Errors on one image are reported and counted; the others are
   still processed.

#### Deciding what an image needs

Before anything else, the header of the file is read for `IMAGETYP`; bias, flat,
dark and snapshot frames stop here (see step 2).

The directory of the jpg (`<alias>/<Object>/`) depends on `Telescope`, `SiteLat`
and `Object`. After the JSON (step 4) the tool therefore checks whether these
three have a value; if not, step 5 (the FITS header, which is cheap) runs first
to supply them. Then the jpg is looked at, before any other step:

1. **No jpg** (for `--stretch all`: for any of the methods): steps 5 to 8 run
   for every empty field and the missing jpgs are written, each with its tag.
2. **The jpg exists and its tag has every key** of the 35-field structure (a key
   whose value is `null` counts: it records that the value was looked for and
   not found): the image is up to date. Nothing else is done, no file is read
   beyond the header lookups above.
3. **The jpg exists and its tag lacks keys** (an older version wrote fewer
   fields), or has no readable tag: the tag's content is put into the structure
   first, wherever the structure has no value yet. Then steps 5 to 8 run, which
   only work for what is still empty, so only the missing values cost time.
   The jpg then gets the complete tag. Only the comment segment of the file is
   rewritten, the picture is not encoded again (`jpegmeta::replace_comment`,
   written to a hidden file and renamed over the jpg). A file that is not a jpg
   is reported as an error and left alone.

With `--dry-run` the decision is made the same way, nothing else runs, and the
files are listed as `would write:` and `would update the metadata of:`.

**Output.** Before the steps work on a FITS file, the tool prints
`Working on <file name>` to stdout (the name without its directory), one line per
file in the order they are processed. Everything else (warnings, errors, the
preview summary, `would write:` lines of a dry run) goes to stderr. There is no
final report. XISF files get no line, because their headers are not read yet.

A frame skipped because of its `IMAGETYP` prints nothing at all, not even a
`Working on` line, and is not counted anywhere.

**`--verbose`.** After each `Working on` line, one indented line per step 5 to 8
for that file, on stdout in the same order. A step that ran shows its time, how
many fields it filled, and a remark; a step that had nothing to do says why and
shows no time:
```
Working on ATR2600M_Lacerta FN1506c_Sii_100_600.00_2025-12-07_22-50-44_0.00°C_High Conversion Gain.fits
  FITS header      0.12 ms  filled 17 fields
  Sun and Moon   skipped, nothing to fill
  pixel data        3.37 s  filled 10 fields
  plate solve        63 ms  filled 3 fields; hinted solve (around the position and pixel scale in the header), 600 stars found, 426 matched, rms 3.23", 1.7087"/px
```
- Times are wall-clock for the step, from `Instant`: `0.30 ms`, `42 ms`,
  `2.84 s`. "Filled" counts the fields that were empty before the step and have a
  value after it.
- Reasons for skipping: `nothing to fill` (all the fields the step writes
  already have a value, so the file is not even opened) and, for step 8, `the
  catalogs are not installed`.
- The plate solve remark says which kind of solve was done, from `seiza`'s
  `SolveSource`: **hinted** (around the position and pixel scale in the header,
  about 0.1 s), **blind** (the header position did not solve, so the whole sky is
  searched, several seconds), or **header WCS confirmed** (the file had its own
  WCS). It adds the stars found, the stars matched to the catalog, the residual
  RMS in arcseconds and the solved pixel scale. A frame that does not solve says
  `not solved: <reason>`.
- **Every file lists all four steps.** A step that fails shows `failed, see the
  error` and the error follows on stderr; the later steps of that file are not
  run, and each of them is listed as `skipped, an earlier step failed`, so a
  step never silently disappears from the output.
- **A running step is visible.** A step that does real work prints its name as
  soon as it starts and completes the line when it ends, so a slow
  step (the pixel computation takes about 3 s per frame, a blind plate solve
  several seconds, up to `--platesolve-timeout`) does not look like a missing line:
  ```
    pixel data     (printed when the step starts)
    pixel data        3.14 s  filled 10 fields     (the same line, completed)
  ```
  A skipped step prints its whole line at once.
- **Step 10 is visible too.** With `--targetdir`, a frame that needs a preview
  prints `Writing preview for <file name>` before it is read and stretched
  (seconds for a 60 MP frame; before this line existed the tool looked hung after
  the last `Working on` line). With `--verbose` the line
  `  preview          1.84 s  wrote 1, updated 0, failed 0` follows.
  With `--verbose`, a line `  saved          <complete path>` follows for every
  jpg that was written or got complete metadata (`Event::Saved`), before the
  `preview` line. The path is absolute, also when `--targetdir` is relative.
  `preview::apply` reports this through `Event::Started` and `Event::Finished`;
  `Finished` is also sent when the frame cannot be read. Dry runs print nothing.
- **Up to date.** An image whose jpg is complete prints only its `Working on`
  line; with `--verbose` `  up to date, nothing to do` follows (after the
  FITS header line, when the header had to be read to find the directory).
- The summary on stderr is `previews: N written, N got new metadata, N up to
  date`.
- Without `--verbose` the output is unchanged, apart from the `Writing preview`
  lines.

**Definition of "empty"**, which decides what the fill steps 5 to 8 may write:
the key is missing, the value is `null`, or the value
is an empty or whitespace-only string. `0` and `0.0` are values, not empty
(`CameraTemp` and `CloudCover` are legitimately `0.0` in the test data).

### Scope

The tool implements steps 1 to 10 for `*.fits` files only. It writes jpg
previews only when `--targetdir` is given. XISF files are found in step 2 but
their headers and pixels are not read yet (the test data has none).

With the shipped configuration the `cdk14` images resolve to `cdk14/NGC 2467` and
the `speedy` images to `speedy/Abell 85`, so a run over `test/` reports no
errors. A scope missing from the configuration gives the "add the scope" error
described under "Telescope aliases".

Fields that have no source stay empty: the three `GuidingRMS*` fields without an
`ImageMetaData*.json` (the `speedy` directory has none) and `Mpsas` where the
FITS header has no `MPSAS` keyword (all `speedy` frames). A test checks this set
on the test data; the tool no longer prints it.

### Telescope aliases

`createImageCache.json` names each telescope with a short, readable alias. The
alias is the first directory level below `--targetdir`; the second level is the
object.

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

**Structure**
- Each key under `telescopealiases` is an alias. It becomes a directory name, so
  it must be a valid one: not empty, none of `< > : " / \ | ? *`, no leading or
  trailing space or dot.
- The object under an alias lists conditions; **all** must hold (AND). It must
  not be empty. Condition names are case-insensitive. Other top-level keys are
  allowed and ignored.
- `TELESCOPE`: a name or a non-empty list of names; the image matches if its
  `Telescope` equals any of them.
- `SITELAT`: a latitude between -90 and 90, written as `DD MM SS` or as decimal
  degrees. Both the configured value and the image's `SiteLat` are converted to
  `DD MM SS` (seconds truncated, as everywhere else) and compared as text, so a
  site matches only when its latitude agrees to the second. Config values are
  stored as `DD MM SS` in the file.

**Matching**
- Text comparison ignores letter case and surrounding whitespace.
- No match: an error that names the telescope and latitude, tells the user to
  add the scope to the configuration file and shows the entry to add. A
  `TELESCOPE` that is used at several sites needs a `SITELAT` too.
- More than one match: an error that names the aliases and their lines in the
  file. The user must change the conditions so exactly one matches.
- An image without `Telescope` or `Object` also gives an error.

**Directory name**
`<targetdir>/<alias>/<Object>/`. In the object name, spaces are kept and the
characters that are not valid in Windows file names (`< > : " / \ | ? *` and
control characters) are removed. Leading and trailing spaces and dots are
removed, and a Windows device name such as `CON` gets an underscore appended.
An object with nothing left is an error.

**Configuration errors** stop the run before any image is read:
- file not found: says where it looked and how to use `--config`;
- invalid JSON: file, line, column, the parser's reason, the line itself with a
  marker under the column, and the usual causes;
- valid JSON with the wrong content: every problem listed with its path and line,
  and the expected structure.

Not detected: the same alias written twice (the JSON parser keeps the last one).

### Stretching

A preview is made from the linear pixel data in three steps.
1. The frame is read once and reduced by binning (blocks are averaged, a partial
   block at the right or bottom edge is dropped). A frame of up to 30 megapixels
   (30,000,000 pixels, the limit included) is reduced to half the width and half
   the height (2 by 2 blocks). A larger frame is reduced to a quarter of the
   width and height (4 by 4 blocks). The test cameras: `speedy` is 25.9 MP and
   becomes 3112 by 2084; `cdk14` is 102 MP and becomes 2916 by 2187. Samples
   become `0..1` by dividing by 65535.
2. The chosen stretch turns the samples into 8-bit gray. All stretches are the
   models of `seiza-stretch`, run with the linked color strategy on mono data.
3. The gray image is written as an 8-bit jpg at quality 50 (stored as gray
   replicated into RGB, which `seiza-image-io` requires), with the image's
   metadata embedded (see "Embedded metadata"), atomically.

**Methods.** Some work on the image alone; the others need levels that the tool
derives from the image (`Levels`: the median, the noise as 1.4826 times the MAD,
and the 1st and 99.5th percentiles):

| `--stretch` | Model | Parameters |
|---|---|---|
| `identity` | clamp to 0..1 | none: the linear picture, mostly black |
| `linear` | linear | black and white at the 1st and 99.5th percentile (derived) |
| `asinh` | asinh | the same black and white, strength 10 (derived) |
| `percentile-asinh` | asinh on percentiles | resolves the same percentiles itself |
| `mtf` | explicit midtones transfer | N.I.N.A. levels derived from the median and noise |
| `ht` | PixInsight histogram transformation | the same clip points, midtone derived to put the median on the target |
| `ghs` | generalized hyperbolic stretch | symmetry point at the background, stretch factor found by bisection so the median reaches the target |
| `auto-mtf` | median and MAD auto stretch | target median 0.2, shadows clip -2.8 sigma |
| `nina` | N.I.N.A. auto stretch, exact histogram | defaults of `StretchParams` |
| `median-anchor` | median anchor | crate defaults (median to 0.25) |
| `layered` | layered stretch | crate defaults |
| `layered-hdr` | layered stretch with HDR headroom | crate defaults, clipped to SDR |

The target median is 0.2 and the black point 2.8 sigma below the median, as
N.I.N.A.'s auto stretch uses. A flat image (no measurable noise) gets an identity
curve from the derived stretches.

**Comparison of the test data.** `--stretch all` over `test/` writes 156 jpgs
(13 frames, 12 methods) in about 25 s; `jpg/` (git-ignored) holds them. Findings:
- `asinh` and `percentile-asinh` are byte-identical, because the derived levels
  are the percentiles the other one resolves.
- `mtf` is identical to `auto-mtf` by construction (a test asserts it); `ht` and
  `nina` differ only by rounding (24-bit lookup table, exact histogram).
- So there are about seven distinct looks: identity, linear, asinh, auto-mtf,
  ghs, median-anchor and layered (`layered-hdr` is close to `layered` once
  clipped to SDR). The user chose `nina`, N.I.N.A.'s auto stretch, as the
  default.

### Plate solving

`seiza` solves each FITS frame (`seiza::image_solve::solve_image`): it reads the
frame, finds stars, and solves around the pointing (`RA`, `DEC`) and pixel scale
(`FOCALLEN`, `XPIXSZ`) from the header, which takes about 0.1 s. When that hint
is wrong it falls back to a blind solve with the pixel scale limited to half to
double the header's (0.1 to 30 arcsec/px without one). A frame has
`--platesolve-timeout` seconds (default 10).

Fields written, from the solved center of the image:
- `SolvedRA`: `HH MM SS`, the form of `ObjectRA`.
- `SolvedDEC`: `+DD MM SS` or `-DD MM SS`, the form of `ObjectDEC`, with the sign
  always written.
- `SolvedRotation`: `seiza`'s `Wcs::rotation_degrees`, truncated (toward zero)
  to one decimal, a JSON number. It is the angle of the image's y axis on the
  sky from south toward east, from -180 to 180: both test cameras read about
  -179.9, a north-up frame. It is not the mechanical `RotatorPosition`.
- Seconds and decimals are truncated, as everywhere else. A solve that only
  returns the header's own unconfirmed position counts as not solved.

Needs the Seiza catalogs on disk, see "Catalogs" below. The tests that solve
real frames skip themselves when no star catalog is installed.

Results on the test data (7 `cdk14` and 6 `speedy` frames): all solve, hinted,
with 420 to 500 matched stars, residuals of 0.5 and 3.2 arcseconds, and a
center within a few arcseconds of the header's `OBJCTRA` and `OBJCTDEC`.

### Catalogs

Plate solving reads the Seiza star catalogs from disk. `seiza::data_paths` finds
them: the `SEIZA_STAR_DATA` and `SEIZA_BLIND_INDEX` variables, then the files in
`SEIZA_CATALOG_DIR`, then the platform's data directory (macOS
`~/Library/Application Support/fyi.Seiza.seiza/catalogs`, Linux
`~/.local/share/seiza/catalogs`). A star catalog is needed for every solve. The
blind index only matters when the position in the FITS header is wrong; solves
that start from a correct position work without it.

**Check at startup.** After the configuration is read, before any image is
processed, the tool looks for the catalogs:
- No star catalog: one **error** (exit code 1, counted) that explains that plate
  solving is skipped and how to get the catalogs, and no frame is solved. The
  rest of the run, including the previews, goes on. Example:
  ```
  error: no Seiza star catalog is installed, so plate solving (SolvedRA, SolvedDEC, SolvedRotation) is skipped.
    No star catalog was found in the catalog directory or the other places the solver looks.
    To download the catalogs (2.8 GB to download, 3.6 GB on disk) into <directory>, run:
        createImageCache --download-catalogs
    Set SEIZA_CATALOG_DIR first to use another directory.
  ```
  If a `SEIZA_*` variable points somewhere without a catalog, the resolver's own
  explanation is shown instead of the generic line.
- Star catalog but no blind index: a **notice**, not an error, with the same
  command. The notice says that frames with a correct header position still
  solve.
- Everything there: nothing is printed.

**Download (`--download-catalogs`).** Fetches the files the solver can use into
the catalog directory (`SEIZA_CATALOG_DIR` or the platform directory above) and
exits. No `seiza` program and no `seiza-download` crate is needed: the tool
speaks the published protocol itself.
- The bundle is at `https://downloads.seiza.fyi/data/v4`: `manifest.json` lists
  every file with `key`, `bytes` and `sha256`, and for most files a zstd
  `transport` that is about 20 % smaller. The file is at `<base>/<key>`.
- Files, smallest first: `stars-lite-tycho2.bin` (25.5 MB), `stars-gaia.bin`
  (367 MB), `stars-deep-gaia17.bin` (1.5 GB) and `blind-gaia16.idx` (1.6 GB):
  2.8 GB to download, 3.6 GB on disk. The solver uses the deepest star catalog
  it finds, so the smaller ones are only used when the deeper one is absent; all
  three are fetched because that was asked for.
- Not fetched: the optional 8.7 GB `stars-deep-gaia20.bin` and the files the tool
  does not read (objects, minor bodies, transients, photometry, distances,
  spectra, identifiers).
- A file that is already installed with the size the manifest gives is kept and
  not hashed again. Anything else is downloaded. The files go one after the
  other and the first failure stops the run; completed files stay.
- Each file is streamed, through the zstd decoder when there is a transport,
  into a hidden `.<name>.part` file while its SHA-256 and size are checked
  against the manifest: the transfer (when compressed) and the final file. The
  transfer is cut off at one byte over the manifest's size, so a wrong server
  cannot fill the disk. Only a file that passes every check is renamed to its
  final name; on any failure the `.part` file is removed.
- Progress goes to stderr: a percentage that updates in place on a terminal, and
  one line per ten percent in a log. The summary goes to stdout.
- The HTTP client is `ureq` with `rustls` and bundled root certificates, so no
  system certificate store or OpenSSL is needed. Timeouts: 30 s to connect.
  There is no resume: an interrupted file starts again.
- Tested without the network against a local HTTP server (both transports,
  skipping, corruption, oversize, 404, unreachable server, unknown name), and
  once for real: all four files downloaded in about a minute and are
  byte-identical to the ones `seiza setup` installed.

### Embedded metadata

Every jpg carries the metadata structure of its image (step 3, all 35 fields as
they are after steps 4 to 8) as JSON text in the JPEG comment segment (COM,
marker `FF FE`), the one segment JPEG defines for arbitrary text.

- One line of compact JSON, UTF-8, an object with every field in declaration
  order. A field with no value is `null`.
- Measured quantities are JSON **numbers**, written exactly as stored, so the
  two decimals stay: `"Duration":1200.00`, `"HFR":3.48`, `"ADUMin":381`. These
  are `Duration`, `CameraTemp`, the five `ADU*` fields, `DetectedStars`, `HFR`,
  `FWHM`, `Eccentricity`, `PSFSignalWeight`, the three `GuidingRMS*` fields, `FocuserPosition`,
  `RotatorPosition`, `ObjectROT`, `SolvedRotation`, `CloudCover`, `SunAngle`, `MoonAngle` and
  `Mpsas`.
- Everything else is a **string**, even when it looks numeric, because it is a
  name, a time or a coordinate: `FilterName`, `ExposureStart`, `PierSide`,
  `Telescope` (a telescope called `305` stays `"305"`), `Alias`, `Object`, and the
  `DD MM SS` fields `SiteLat`, `SiteLong`, `ObjectRA`, `ObjectDEC`, `SolvedRA`,
  `SolvedDEC`.
- A numeric field whose stored text is not a valid JSON number (for example
  `n/a`) is written as a string, so the JSON is always valid.
  Example (shortened): `{"FilterName":"OIII","ExposureStart":"2026-11-30
  02:09:11","Duration":1200.00, ... ,"SiteLat":"-30 31 34", ... ,"Mpsas":20.73}`.
- The segment is placed after the JFIF segment, before the image tables.
- A comment holds at most 65533 bytes; the structure is about 700. A larger one
  is an error for that image.
- `seiza-image-io` cannot write a comment, so the jpg is encoded to a hidden
  temporary file, the comment is inserted into those bytes, and the result is
  renamed to the final name. The final name never holds a jpg without its
  metadata, and the helper files are removed on success and on failure.
- Read it back with any tool that shows JPEG comments: `file x.jpg`,
  `exiftool -Comment x.jpg`, or Pillow's `Image.open(f).info["comment"]`.
- jpgs without a comment, or with a comment that lacks keys, get a complete one
  on the next run (see "Deciding what an image needs"). The key set is the
  version of the format: when a field is added to the structure, existing jpgs
  are completed on the next run.

### Output file name

`<stem>.jpg`, the original file name with the extension changed. With
`--stretch all` the method is added: `<stem>.<method>.jpg`. The stem is made safe
for any file system the same way object names are.

### Re-running on the same directory

The tool must be safe to run repeatedly:

- When the jpg file for an image already exists it is never replaced. Its tag is
  read (only the jpg, not the frame). A complete tag means nothing is done; an
  incomplete one is completed in place, with the picture left byte for byte as it
  was. To regenerate a preview, delete it.
- With `--stretch all`, only the missing methods are created; each existing one
  is checked on its own.

### Safety rules (keep these when changing the code)

- Never follow symbolic links (`WalkDir::follow_links(false)`).
- Errors on one file must not stop the run. They are counted, printed to
  stderr, and the process exits 1 at the end.

### Decisions so far

- Floating point numbers will be stored with two decimals
- Crate choice: the user picked `seiza-xisf`, `seiza-fits`, `seiza-stars` and
  `satkit` (see "Approved crates").
- Image statistics (`ADUMin`, `ADUMax`, `ADUMean`, `ADUMedian`, `ADUStDev`) are
  computed with `seiza-fits` (`FitsImage::statistics`).
- Star measurement uses `seiza-stars` in HocusFocus mode
  (`hocus_focus_star_detection`, `HocusFocusParams::v4()`), not the N.I.N.A.
  3.3 detector. Settled by comparing against the 7 `cdk14` entries in
  `ImageMetaData.json` (spike, not in the repo):
  - `ADUMin`, `ADUMax`, `ADUMean`, `ADUMedian`, `ADUStDev` from
    `FitsImage::statistics()` match the JSON on all 7 images.
  - `HFR` from HocusFocus v4 (`average_hfr`, pixels) is within 0.03 of the JSON
    (under 1 %) on all 7. `Nina33` gives 4.5 to 4.9, `Nina32` 4.9 to 5.2.
  - `FWHM` is in arcseconds: with `psf_type = PSFType::Moffat4`, the median of
    the per-star `PSFModel::fwhm` (pixels) times `206.265 * XPIXSZ / FOCALLEN`
    is within 0.05 of the JSON (1 to 2.5 %). Without PSF fitting it is 20 % high;
    `Nina33` gives 5.1 to 5.7 px.
  - `Eccentricity` is the median of the per-star `PSFModel::eccentricity`.
    Use the same `Moffat4` fit as for `FWHM`: it is within 0.014 of the JSON
    (Gaussian fitting is within 0.013, but would need a second fit).
    `Nina33` gives 0.36 to 0.41, against 0.45 to 0.53 in the JSON.
  - `PSFSignalWeight` is an approximation of PixInsight's PSF Signal Weight
    (the Subframe Selector measure), built from its published structure
    (`measure::psf_signal_weight`): the sum of the stars' fluxes plus the sum of
    their mean fluxes (flux divided by the area of the ellipse at one tenth of
    the star's maximum), divided by noise times background, all on the 0..1
    sample scale. Flux is the summed pixels above the local background
    (`HocusFocusStar::flux`) of every detected star. The ellipse is a circle of
    radius `sqrt(10^0.25 - 1) * 2.2 * HFR`: 2.2 is the median ratio of the
    fitted Moffat sigma to the HFR over the 11,300 stars of the test frames
    (2.29 `cdk14`, 2.11 `speedy`), so no PSF fit is needed. Noise and background
    are the detector's own kappa-sigma values. PixInsight uses a multiscale noise
    estimate and normalization constants it does not publish (here 1). The value
    ranks the frames of one session against each other and is **not comparable**
    to PixInsight's number. Against the same weight from the fitted PSF areas the
    shortcut differs by 0.1 % (`cdk14`) and 0.9 % (`speedy`).
- The per-star PSF fit (Moffat, for `FWHM` and `Eccentricity`) is run only when
  one of those two fields is empty (`measure::needs_psf_fit`). The detector fits
  one star after the other, which is about four fifths of the time of step 7
  (4.7 s of 5.5 s for 3944 stars on the test frame; one minute on a slow
  Windows machine). A frame whose JSON has both, as N.I.N.A.'s does, is
  detected without the fit and takes about a quarter of the time. The fit
  needs the detector's own bounding boxes, so it cannot be run separately on all
  cores: a try with boxes estimated from the pixel count was slower and moved
  `FWHM` by 15 %.
  - `DetectedStars` does not match: HocusFocus v4 finds 22 to 30 % more stars
    than the JSON on all 7 (for example 1397 against 1102). No setting tried
    closes the gap. The field is computed anyway and documented as approximate
    until the rule is found.
- Pixel data is read in three places only: computing the ten fields (step 7),
  plate solving (step 8) and writing previews (step 10). Every other field uses
  only JSON and FITS header data.
- `SunAngle` and `MoonAngle` are computed with `satkit` (`lpephem::sun` and
  `lpephem::moon`; seiza has no public Sun or Moon position code). Settled by
  comparing with the `SUNANGLE` and `MOONANGL` header values of all 13 test
  frames (spike, not in the repo):
  - Geocentric positions in the J2000 frame are 0.15 to 0.25 degrees off for the
    Sun and 0.8 to 1.1 degrees off for the Moon.
  - Moving both bodies to the site (`SiteLat`, `SiteLong`, sea level) removes the
    Moon's parallax, which is up to a degree.
  - Comparing in the mean-of-date frame, with the target coordinates as given,
    removes the Sun's offset.
  - The method is therefore: topocentric positions, in the mean-of-date frame,
    at the middle of the exposure. Errors against the headers: Sun at most
    0.004 degrees, Moon at most 0.18 degrees. `DATE-OBS` instead of `DATE-AVG`
    is slightly worse (Sun 0.009).
  - The Moon's limit is satkit's low-precision lunar model (documented as about
    0.3 degrees). A better Moon needs JPL ephemeris data, which satkit
    downloads at run time; not used.
- jpg previews are always created from the first `<Image>` element.
- Previews are reduced to half the width and height for frames of up to 30
  megapixels and to a quarter for larger ones (`HALF_SIZE_UP_TO_PIXELS`,
  `SMALL_FRAME_FACTOR`, `LARGE_FRAME_FACTOR`). jpg quality is 50 on
  `seiza-image-io`'s 1 to 100 scale (`JPEG_QUALITY`). A run over `test/` writes
  files of about 0.7 to 1.0 MB (about 6.5 MP each), in about 19 s, and peaks at
  about 1.2 GB of memory.

## Repository layout

| Path | Purpose |
|---|---|
| `AGENTS.md` | This file. |
| `README.md` | Short user-facing introduction: what the tool does, options, configuration. Keep it in line with this file when options change. |
| `.gitignore` | Ignores `target/`, `dist/`, `jpg/`, IDE and OS files. `Cargo.lock` and `test/` stay tracked. |
| `License.md` | The tool's license (0BSD), what a distributed binary must carry, and the licenses of all crates in the build. Copied into `dist/` by `build-all.sh`. |
| `createImageCache.json` | Local configuration: `telescopealiases` (see "Telescope aliases"). Not shipped in releases. |
| `createImageCache.json.sample` | Placeholder configuration (`telescope1`, …) shipped in releases instead; it must stay a valid configuration. |
| `test/` | Real astrophotography data (`cdk14/`, `speedy/`). Read-only input: tests must never modify it. |
| `build-all.sh` | Builds release binaries for all four targets into `dist/` as `createImageCache-<target>[.exe]` and copies `createImageCache.json.sample` and `License.md` next to them. Releases are public, so they never contain the local `createImageCache.json`. |
| `dist/`, `target/` | Build output. Git-ignored. |

Each module has its own unit tests. Keep new code in the module that owns the responsibility.

## Tools and environment

Development host: macOS arm64.

- **Rust toolchain:** managed by `rustup` (`brew install rustup`, keg-only). The
  Homebrew `rust` package cannot add targets, so use rustup's toolchain:
  ```
  export PATH=/opt/homebrew/opt/rustup/bin:$PATH
  ```
  Components: `rustfmt`, `clippy`. Targets: `aarch64-apple-darwin`,
  `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`,
  `x86_64-pc-windows-gnu`.
- **Cross-compiling:** `zig` (`brew install zig`) and `cargo-zigbuild`
  (`cargo install cargo-zigbuild`). `zstd-sys` compiles C code, so Linux and
  Windows builds need a C cross-compiler; zig provides it without Docker.
  macOS targets use plain `cargo build`. Windows uses the GNU target because
  zig cannot produce MSVC binaries.

## Build, run, test

```
cargo build --release          # native build
cargo run -- --basedir <dir> [--targetdir <dir>] [--stretch <method>] [--dry-run] [--config <file>]
cargo run -- --download-catalogs   # fetch the plate-solving catalogs, then exit
cargo run -- --help
cargo test                     # unit tests
cargo clippy --all-targets     # lints, must be clean
cargo fmt                      # formatting
./build-all.sh                 # all four targets into dist/
```

### Testing approach

Tests live next to the code (`mod tests` in each module) and use
`testutil::TempDir` for anything they write. When adding behavior, add a test that asserts that behavior's own expected
values, not only that existing tests still pass.

## Rust best practices for this repository

### Design
- Keep functions small and single-purpose. Separate decision logic (pure, easy
  to test) from I/O (reading files, writing output). For example, converting a
  decimal degree to `DD MM SS` or taking the stem of a `FilePath` is pure and
  takes plain values; reading a FITS header or a JSON file is I/O.
- Make illegal states unrepresentable: use enums instead of booleans and
  strings that must be interpreted. For example, a field value is either
  filled or empty, not a string that may be `""`.
- Pass paths as `&Path`, not `&str` or `&PathBuf`. Do not assume UTF-8 file
  names; handle `to_str()` failing.
- Do not add features, options or abstractions that were not asked for.

### Errors
- Use `anyhow::Result` with `.context(...)` in the application. Add a message
  that says what was being done and to which path.
- No `unwrap()`/`expect()` outside tests. Do not panic on bad input files.
- Failures on one file are reported and counted; they do not abort the run.

### Safety of code that writes files
The only files the tool writes are the jpg previews (`preview.rs`).
- Code that writes a file must have a test and a `--dry-run` path.
- Never replace an existing jpg, only its metadata comment (see "Re-running on the same directory").
- Write to a temporary file in the same directory, then rename it, so a failed
  run never leaves a partial jpg (`save_jpeg` does this).
- Never follow symlinks while walking the tree.

### Portability (Windows, macOS, Linux)
- Use `std::path` and `Path::join`/`with_file_name`. Never build paths with
  `/` or `\` in strings.
- Do not depend on file-name case sensitivity. Compare extensions with
  `eq_ignore_ascii_case`.
- Do not use platform-specific APIs without `cfg` gates. Test file names must
  be valid on Windows.
- Keep dependencies pure Rust where possible. A crate with C code (like
  `zstd-sys`) must build with `cargo zigbuild` for all targets.

### Dependencies
- Add a crate only when it removes real work. Check maintenance and license
  first. Run `cargo add` and commit `Cargo.lock` for this binary.
- Enable only the features you use.
- Only the crates under "Approved crates" may be added. Ask before adding
  any other.
- The tool is licensed 0BSD (`License.md`), which holds because every crate in
  the build is permissive. A new crate (and its dependencies) must be too: no
  GPL, AGPL or LGPL unless the crate offers a permissive alternative, and
  weak copyleft such as MPL-2.0 only when it is a library used unmodified.
  After a change to `Cargo.lock`, check the licenses with `cargo metadata` and
  update the list in `License.md`.

#### Approved crates
| Crate | Use |
|---|---|
| `seiza-fits` | FITS header and pixel reading; image statistics (`ADU*` fields) |
| `seiza-xisf` | XISF reading and writing (not used yet) |
| `clap` | Command-line parsing. Derive API; default features only. |
| `seiza-stretch` | The stretch models (`StretchModel` and friends). Needed directly; `seiza-fits` only re-exports a few. |
| `seiza-image-io` | Encoding the jpg (`save_jpeg`). Added with the stretch work: it is the seiza crate that writes JPEG. |
| `seiza` | Plate solving (`image_solve::solve_image`) for `SolvedRA`, `SolvedDEC` and `SolvedRotation`. License Apache-2.0 and CC-BY-4.0 (embedded constellation data). It still depends on `seiza-fits` 0.11 and `seiza-image-io` 0.16, so those two exist twice in the build. |
| `ureq` | HTTPS client for `--download-catalogs`: synchronous, `rustls` with bundled roots, 42 crates, builds for all four targets. Default features. |
| `zstd` | Decoding the zstd transport of the catalog downloads. Already in the build through `seiza-xisf`. Without default features. |
| `sha2` | SHA-256 of the downloaded catalogs. Already in the build. |
| `seiza-stars` | Star detection and measurement (`DetectedStars`, `HFR`, `FWHM`, `Eccentricity`, `PSFSignalWeight`) |
| `satkit` | Sun and Moon positions (`SunAngle`, `MoonAngle`). Add with `--no-default-features`: the default features download data at run time. |
| `anyhow` | Error handling |
| `serde_json` | Reading `ImageMetaData*.json` |
| `walkdir` | Directory walking |

Crates that these pull in (for example `seiza-stretch`, `seiza-imgproc`,
`nalgebra`, `rayon`) are allowed as transitive dependencies only; do not name
them in `Cargo.toml` unless the code needs them directly.

### Style and quality gates
- `cargo fmt` and `cargo clippy` must be clean before finishing a change.
- Use `///` doc comments for functions with non-obvious behavior, such as the
  sexagesimal truncation or the `FilePath` stem. Explain why, not what.
- Name things by domain meaning (`exposure_start`, `site_lat`), keep magic
  strings (FITS keywords, JSON keys, field names) in named `const`s.
- Avoid needless cloning and large intermediate buffers. Image files are
  hundreds of MB; never read pixel data when only the header is needed, and keep
  one copy of the samples at a time when pixel data is needed.
- Prefer iterators over index loops. Use `?` over nested `match` on `Result`.
- Do not use `unsafe`.

### Tests
- Put unit tests next to the code in `#[cfg(test)] mod tests`.
- Tests must not touch anything outside `std::env::temp_dir()`. Use
  `testutil::TempDir`, which is unique per test and removed on drop even when
  the test fails.
- Assert expected values and effects (file exists / does not exist), not just
  "no error".
- Real test data is available in `test/`, use it when appropriate. It is
  read-only: copy to a `TempDir` if a test needs to write. Resolve it with
  `Path::new(env!("CARGO_MANIFEST_DIR")).join("test")`.
- `testutil` is a `#[cfg(test)]` module in `src/testutil.rs` (`TempDir`, `test_data()`).

