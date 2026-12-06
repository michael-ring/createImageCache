# License

## This tool: 0BSD

createImageCache is released under the BSD Zero Clause License (SPDX: `0BSD`).

```
Copyright (C) 2026 by Michael Ring <mail@michael-ring.org>

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH
REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY
AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT,
INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM
LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR
OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR
PERFORMANCE OF THIS SOFTWARE.
```

This covers the source code of this repository. It does not cover the
third-party software below, which keeps its own licenses, or the sample images
in `test/`, which are photographs and their metadata.

## Why 0BSD

The licenses of everything the tool is built from limit what the tool's own
license may be. All 201 crates in the build (`Cargo.lock` of 2026-12-07,
every target) were checked, from `cargo metadata`:

- None is under GPL, AGPL, or LGPL alone, and none has a "viral" term that
  would pass on to the tool. Every crate is permissive, with two special cases
  described below.
- So the tool's own code may use any license. The most permissive ones are the
  public-domain dedications (Unlicense, CC0) and the no-attribution licenses
  (0BSD, MIT-0). 0BSD was chosen because it allows everything MIT does without
  even requiring the notice to be kept, and, unlike Unlicense and CC0, it is a
  real license and not a dedication of rights, which not every legal system
  (Germany, for one) can make.
- Choosing 0BSD for the tool does **not** remove the obligations that come
  with the libraries inside a distributed binary. See the next section.

## What a distributed binary must carry

Giving someone a compiled `createImageCache` also redistributes the libraries in
it. Their licenses ask for these things:

1. **MIT, BSD, Zlib, Apache-2.0 and the other permissive licenses:** keep each
   library's copyright notice and license text with the binary. 15 crates are
   Apache-2.0 only (the `seiza-*` crates and `nalgebra`, `approx`, `simba`);
   Apache-2.0 also asks that a `NOTICE` file, if a crate has one, is passed on.
2. **`seiza` (Apache-2.0 AND CC-BY-4.0):** the constellation line data embedded
   in it is under CC BY 4.0 and must be credited:
   *Constellation Lines dataset, copyright (c) 2005-2023 Marc van der Sluys,
   hemel.waarnemen.com, DOI 10.5281/zenodo.10397192, licensed under CC BY 4.0
   (https://creativecommons.org/licenses/by/4.0/). Source:
   https://github.com/MarcvdSluys/ConstellationLines.* The tool never draws
   constellations, but the data is part of the linked crate, so the credit is
   given here.
3. **`option-ext` 0.2.0 (MPL-2.0):** the one weak-copyleft crate (pulled in by
   `directories` through `seiza`, so it is in all four builds). The MPL applies to the files of that crate only, not to this
   tool. Redistributing it unmodified only requires that its source remains
   available: https://crates.io/crates/option-ext. If you ever change that
   crate, the changed files must be published under the MPL-2.0.
4. **`r-efi` (MIT OR Apache-2.0 OR LGPL-2.1-or-later):** used here under its MIT
   option. It is only built for UEFI targets and is in none of the four builds this
   tool ships.
5. **`unicode-ident`** carries the Unicode-3.0 data license in addition to
   MIT or Apache-2.0; keep its notice.
6. **The download stack** (`ureq` with `rustls`, `ring`, `rustls-webpki`,
   `untrusted` and `webpki-roots`, used by `--download-catalogs`):
   - `ring` is ISC for its own code and also contains code from BoringSSL under
     the Apache-2.0 and ISC licenses, with its own notices in the files
     `LICENSE`, `LICENSE-BoringSSL` and `LICENSE-other-bits` of the crate; keep
     all three.
   - `rustls-webpki` and `untrusted` are ISC: keep the copyright notice and the
     permission notice.
   - `webpki-roots` is Mozilla's list of root certificates, as data, under the
     Community Data License Agreement - Permissive 2.0. Sharing it asks that the
     agreement text (https://cdla.dev/permissive-2-0/) goes with it.

The full license texts for a release come from the crates themselves. Generate
them with a tool such as `cargo about` or `cargo bundle-licenses` before you
publish binaries; this file lists the crates and their licenses and does not
reproduce all of the texts.

Not part of this repository, not in the binary and not covered here: the Seiza
star catalogs. `createImageCache --download-catalogs` fetches them from
https://downloads.seiza.fyi when the user asks for it, and the plate solver reads
them from disk. They are Gaia- and Tycho-2-derived data with their own terms
(for Gaia see https://www.cosmos.esa.int/web/gaia/data-license), which apply to
whoever downloads and uses them.

## Third-party crates in the build

Grouped by license expression. Where a crate offers a choice (`OR`), any one of
the options may be used. Versions are shown only where two exist side by side.

**MIT OR Apache-2.0** (132)

anstream, anstyle, anstyle-parse, anstyle-query, anstyle-wincon, anyhow, atomic-polyfill, autocfg, base64, bitflags, block-buffer 0.10.4/0.12.1, cc, cfg-if, chrono, clap, clap_builder, clap_derive, clap_lex, cobs, colorchoice, const-oid, cpufeatures 0.2.17/0.3.1, crc32fast, critical-section, crossbeam-deque, crossbeam-epoch, crossbeam-utils, crypto-common 0.1.7/0.2.2, digest 0.10.7/0.11.3, directories, dirs-sys, either, embedded-io 0.4.0/0.6.1, errno, fastrand, fdeflate, find-msvc-tools, flate2, getrandom 0.2.17/0.4.3, glam 0.30.10/0.31.1/0.32.1/0.33.12, half, hash32, heapless, heck, http, httparse, hybrid-array, image, is_terminal_polyfill, itoa, jobserver, keccak, libc, lock_api, log, matrixmultiply, memmap2, multiversion, multiversion-macros, num-bigint, num-complex, num-integer, num-rational, num-traits, once_cell, once_cell_polyfill, percent-encoding, pkg-config, png, postcard, proc-macro2, process_path, quick-error, quote, rawpointer, rayon, rayon-core, rustc-hash, rustc_version, rustls-pki-types, rustversion, satkit, scopeguard, semver, serde, serde_core, serde_derive, serde_json, sha1, sha2 0.10.9/0.11.3, sha3, shlex, sponge-cursor, stable_deref_trait, syn 2.0.119/3.0.10, tempfile, thiserror, thiserror-impl, typenum, ureq, ureq-proto, utf8-zero, utf8parse, version_check, weezl, winapi, winapi-i686-pc-windows-gnu, winapi-x86_64-pc-windows-gnu, windows-link, windows-sys 0.52.0/0.61.2, windows-targets, windows_aarch64_gnullvm, windows_aarch64_msvc, windows_i686_gnu, windows_i686_gnullvm, windows_i686_msvc, windows_x86_64_gnu, windows_x86_64_gnullvm, windows_x86_64_msvc, zeroize

**MIT** (16)

bytes, crunchy, fax, generic-array, libm, libredox, lz4_flex, numeris, quick-xml, redox_users, simd-adler32, spin, strsim, tiff, twox-hash, zmij

**Apache-2.0** (15)

approx, nalgebra, seiza-calibration, seiza-core, seiza-fits 0.11.0/0.12.0, seiza-image-io 0.16.0/0.17.0, seiza-imgproc, seiza-stars, seiza-stats, seiza-stretch, seiza-xisf 0.12.0/0.13.0, simba

**Unlicense OR MIT** (6)

byteorder, byteorder-lite, memchr, same-file, walkdir, winapi-util

**Zlib OR Apache-2.0 OR MIT** (4)

bytemuck, bytemuck_derive, safe_arch, wide

**Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT** (3)

linux-raw-sys, rustix, wasi

**BSD-3-Clause** (3)

subtle, zstd, zstd-safe

**BSD-2-Clause** (2)

kamadak-exif, mutate_once

**BSD-2-Clause OR Apache-2.0 OR MIT** (2)

zerocopy, zerocopy-derive

**BSD-3-Clause OR Apache-2.0** (2)

moxcms, pxfm

**ISC** (2)

rustls-webpki, untrusted

**MIT OR Apache-2.0 OR Zlib** (2)

zune-core, zune-jpeg

**MIT OR Zlib OR Apache-2.0** (2)

miniz_oxide 0.8.9/0.9.1

**(MIT OR Apache-2.0) AND Unicode-3.0** (1)

unicode-ident

**0BSD OR MIT OR Apache-2.0** (1)

adler2

**Apache-2.0 AND CC-BY-4.0** (1)

seiza

**Apache-2.0 AND ISC** (1)

ring

**Apache-2.0 OR ISC OR MIT** (1)

rustls

**BSD-3-Clause AND BSD-2-Clause** (1)

zstd-sys

**CDLA-Permissive-2.0** (1)

webpki-roots

**MIT OR Apache-2.0 OR LGPL-2.1-or-later** (1)

r-efi

**MPL-2.0** (1)

option-ext

**Zlib** (1)

zlib-rs
