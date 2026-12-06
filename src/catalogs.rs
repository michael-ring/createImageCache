//! The Seiza star catalogs the plate solver reads: finding out whether they are
//! installed, and downloading them.
//!
//! The catalogs are published by the Seiza project at
//! `https://downloads.seiza.fyi/data/v4`. That is a `manifest.json` that lists
//! every file with its size and SHA-256, plus a smaller zstd-compressed
//! transport for each, and the files themselves under the manifest's keys. The
//! download here speaks that protocol directly: every byte is checked against
//! the manifest while it is streamed to a temporary file, and the file only
//! gets its final name when it is complete and correct.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Where the Seiza project publishes its catalog bundle.
pub const BASE_URL: &str = "https://downloads.seiza.fyi/data/v4";
const MANIFEST_NAME: &str = "manifest.json";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const COPY_BUFFER_BYTES: usize = 1 << 20;
/// The progress callback is called at most once per this many bytes.
const PROGRESS_STEP_BYTES: u64 = 4 << 20;
const ZSTD_ENCODING: &str = "zstd";

/// The files the plate solver can use: the three star catalogs, smallest first,
/// and the index for blind solves.
///
/// Left out on purpose: the optional 8.7 GB deep catalog `stars-deep-gaia20.bin`,
/// and the object, minor-body, transient, photometry, distance and spectra
/// files, which the solver does not read.
pub const SOLVER_FILES: &[&str] = &[
    "stars-lite-tycho2.bin",
    "stars-gaia.bin",
    "stars-deep-gaia17.bin",
    "blind-gaia16.idx",
];

/// The index that blind solves need; hinted solves work without it.
const BLIND_INDEX: &str = "blind-gaia16.idx";

/// How a compressed copy of a file is hosted.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Transport {
    key: String,
    bytes: u64,
    sha256: String,
}

/// A file of the bundle, as the manifest describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Artifact {
    name: String,
    key: String,
    bytes: u64,
    sha256: String,
    zstd: Option<Transport>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Manifest {
    version: String,
    artifacts: Vec<Artifact>,
}

fn text_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn parse_manifest(text: &str) -> Result<Manifest> {
    let root: Value = serde_json::from_str(text).context("the catalog manifest is not JSON")?;
    let version = text_of(&root, "version")
        .context("the catalog manifest has no version")?
        .to_string();
    let files = root
        .get("files")
        .and_then(Value::as_array)
        .context("the catalog manifest has no list of files")?;
    let transports = root
        .get("transports")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);

    let mut artifacts = Vec::new();
    for file in files {
        let name = text_of(file, "name").context("a manifest file has no name")?;
        let bytes = file
            .get("bytes")
            .and_then(Value::as_u64)
            .with_context(|| format!("manifest file {name} has no size"))?;
        let sha256 = text_of(file, "sha256")
            .with_context(|| format!("manifest file {name} has no checksum"))?;
        let zstd = transports
            .iter()
            .find(|t| {
                text_of(t, "name") == Some(name) && text_of(t, "encoding") == Some(ZSTD_ENCODING)
            })
            .and_then(|t| {
                Some(Transport {
                    key: text_of(t, "key")?.to_string(),
                    bytes: t.get("bytes")?.as_u64()?,
                    sha256: text_of(t, "sha256")?.to_string(),
                })
            });
        artifacts.push(Artifact {
            name: name.to_string(),
            key: text_of(file, "key").unwrap_or(name).to_string(),
            bytes,
            sha256: sha256.to_string(),
            zstd,
        });
    }
    Ok(Manifest { version, artifacts })
}

/// What a download reports while it works.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The file is already installed with the right size.
    Skipped { name: String, bytes: u64 },
    /// A download starts; `bytes` is the size that will be transferred.
    Started { name: String, bytes: u64 },
    /// `done` of `total` bytes of the transfer are in.
    Progress { name: String, done: u64, total: u64 },
    /// The file is complete, checked and installed; `bytes` is its final size.
    Installed { name: String, bytes: u64 },
}

/// The outcome of a download.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Summary {
    pub installed: usize,
    pub skipped: usize,
}

/// Bytes read and their running SHA-256, shared so that the numbers can be read
/// while a decoder still owns the reader.
#[derive(Default)]
struct Tally {
    sha: Sha256,
    bytes: u64,
}

struct TallyReader<R> {
    inner: R,
    tally: Rc<RefCell<Tally>>,
}

impl<R: Read> Read for TallyReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buffer)?;
        let mut tally = self.tally.borrow_mut();
        tally.sha.update(&buffer[..n]);
        tally.bytes += n as u64;
        Ok(n)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn digest_of(tally: &Rc<RefCell<Tally>>) -> String {
    hex(tally.borrow().sha.clone().finalize().as_slice())
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .user_agent(concat!("createImageCache/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn get(agent: &ureq::Agent, url: &str) -> Result<ureq::Body> {
    let response = agent
        .get(url)
        .call()
        .with_context(|| format!("requesting {url}"))?;
    Ok(response.into_body())
}

/// Streams one artifact into a temporary file next to `target`, checks it, and
/// renames it into place. The temporary file is removed on every failure.
fn fetch(
    agent: &ureq::Agent,
    base_url: &str,
    artifact: &Artifact,
    target: &Path,
    report: &mut dyn FnMut(Event),
) -> Result<()> {
    let (key, transfer_bytes) = match &artifact.zstd {
        Some(transport) => (transport.key.as_str(), transport.bytes),
        None => (artifact.key.as_str(), artifact.bytes),
    };
    let url = format!("{base_url}/{key}");
    let part = target.with_file_name(format!(".{}.part", artifact.name));

    let result = (|| -> Result<()> {
        let body = get(agent, &url)?;
        report(Event::Started {
            name: artifact.name.clone(),
            bytes: transfer_bytes,
        });
        let transferred = Rc::new(RefCell::new(Tally::default()));
        // Never take more than the manifest promised: a wrong or hostile server
        // must not be able to fill the disk.
        let limited = body.into_reader().take(transfer_bytes + 1);
        let counted = TallyReader {
            inner: limited,
            tally: Rc::clone(&transferred),
        };
        let mut source: Box<dyn Read> = if artifact.zstd.is_some() {
            Box::new(
                zstd::stream::read::Decoder::new(counted)
                    .with_context(|| format!("starting to decode {url}"))?,
            )
        } else {
            Box::new(counted)
        };

        let mut file =
            std::fs::File::create(&part).with_context(|| format!("creating {}", part.display()))?;
        let installed = Rc::new(RefCell::new(Tally::default()));
        let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
        let mut reported = 0u64;
        loop {
            let n = source
                .read(&mut buffer)
                .with_context(|| format!("reading {url}"))?;
            if n == 0 {
                break;
            }
            {
                let mut tally = installed.borrow_mut();
                tally.sha.update(&buffer[..n]);
                tally.bytes += n as u64;
                if tally.bytes > artifact.bytes {
                    bail!(
                        "{} is larger than the {} bytes the manifest lists",
                        artifact.name,
                        artifact.bytes
                    );
                }
            }
            file.write_all(&buffer[..n])
                .with_context(|| format!("writing {}", part.display()))?;
            let done = transferred.borrow().bytes;
            if done - reported >= PROGRESS_STEP_BYTES {
                reported = done;
                report(Event::Progress {
                    name: artifact.name.clone(),
                    done,
                    total: transfer_bytes,
                });
            }
        }
        drop(source);

        if let Some(transport) = &artifact.zstd {
            let tally = transferred.borrow();
            if tally.bytes != transport.bytes {
                bail!(
                    "{}: received {} bytes, the manifest says {}",
                    artifact.name,
                    tally.bytes,
                    transport.bytes
                );
            }
            drop(tally);
            if !digest_of(&transferred).eq_ignore_ascii_case(&transport.sha256) {
                bail!(
                    "{}: the download is corrupt (checksum mismatch)",
                    artifact.name
                );
            }
        }
        let size = installed.borrow().bytes;
        if size != artifact.bytes {
            bail!(
                "{}: the file is {size} bytes, the manifest says {}",
                artifact.name,
                artifact.bytes
            );
        }
        if !digest_of(&installed).eq_ignore_ascii_case(&artifact.sha256) {
            bail!("{}: the file is corrupt (checksum mismatch)", artifact.name);
        }
        file.sync_all()
            .with_context(|| format!("flushing {}", part.display()))?;
        drop(file);
        std::fs::rename(&part, target)
            .with_context(|| format!("moving {} into place", target.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result.with_context(|| format!("downloading {}", artifact.name))?;
    report(Event::Installed {
        name: artifact.name.clone(),
        bytes: artifact.bytes,
    });
    Ok(())
}

/// Installs the files `names` of the bundle at `base_url` into `directory`.
///
/// A file that is already there with the size the manifest lists is left alone
/// (it is not hashed again, which would read gigabytes). Anything else is
/// downloaded. The files are fetched one after the other; the first failure
/// stops the run, and files completed before it stay installed.
pub fn download(
    base_url: &str,
    directory: &Path,
    names: &[&str],
    report: &mut dyn FnMut(Event),
) -> Result<Summary> {
    std::fs::create_dir_all(directory)
        .with_context(|| format!("creating directory {}", directory.display()))?;
    let agent = agent();
    let manifest_url = format!("{base_url}/{MANIFEST_NAME}");
    let manifest_text = get(&agent, &manifest_url)?
        .read_to_string()
        .with_context(|| format!("reading {manifest_url}"))?;
    let manifest = parse_manifest(&manifest_text)
        .with_context(|| format!("the manifest at {manifest_url}"))?;

    // Look everything up first, so a missing name fails before any download.
    let wanted: Vec<&Artifact> = names
        .iter()
        .map(|name| {
            manifest
                .artifacts
                .iter()
                .find(|artifact| artifact.name == *name)
                .ok_or_else(|| anyhow!("{name} is not in the catalog bundle {}", manifest.version))
        })
        .collect::<Result<_>>()?;

    let mut summary = Summary::default();
    for artifact in wanted {
        let target = directory.join(&artifact.name);
        let present = std::fs::metadata(&target)
            .map(|meta| meta.is_file() && meta.len() == artifact.bytes)
            .unwrap_or(false);
        if present {
            report(Event::Skipped {
                name: artifact.name.clone(),
                bytes: artifact.bytes,
            });
            summary.skipped += 1;
            continue;
        }
        fetch(&agent, base_url, artifact, &target, report)?;
        summary.installed += 1;
    }
    Ok(summary)
}

/// What is installed for the plate solver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    /// No usable star catalog; `reason` is the resolver's own explanation.
    Missing {
        reason: String,
    },
    /// A star catalog but no blind index: hinted solves work, blind ones do not.
    StarsOnly {
        stars: PathBuf,
    },
    Complete {
        stars: PathBuf,
        blind: PathBuf,
    },
}

/// Looks for the catalogs where the solver will look (see
/// `seiza::data_paths`): the `SEIZA_*` variables, then the catalog directory.
pub fn installed() -> Installed {
    let stars = match seiza::data_paths::star_data(None) {
        Ok(stars) => stars,
        Err(err) => {
            // The resolver's own text for "nothing found" recommends the
            // `seiza` program; here the instructions name this tool instead.
            let reason = if matches!(err, seiza::data_paths::DataPathError::NoDefault { .. }) {
                "No star catalog was found in the catalog directory or the other places the \
                 solver looks."
                    .to_string()
            } else {
                err.to_string()
            };
            return Installed::Missing { reason };
        }
    };
    match seiza::data_paths::blind_index_beside(None, &stars) {
        Ok(Some(blind)) => Installed::Complete { stars, blind },
        _ => Installed::StarsOnly { stars },
    }
}

/// The directory the catalogs are downloaded into: `SEIZA_CATALOG_DIR`, else
/// the platform's data directory, the same place `seiza setup` uses.
pub fn default_directory() -> PathBuf {
    seiza::data_paths::default_catalog_dir()
}

/// The name of the running program, for the instructions shown to the user.
fn program_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "createImageCache".to_string())
}

/// Shows the events of a download on the terminal: one line per file, and
/// where stderr is a terminal a percentage that updates in place.
pub struct ProgressPrinter {
    live: bool,
    last_percent: Option<u64>,
}

impl ProgressPrinter {
    pub fn new() -> Self {
        use std::io::IsTerminal;
        ProgressPrinter {
            live: std::io::stderr().is_terminal(),
            last_percent: None,
        }
    }

    pub fn show(&mut self, event: &Event) {
        match event {
            Event::Skipped { name, bytes } => {
                eprintln!("  {name}: already installed ({})", megabytes(*bytes));
            }
            Event::Started { name, bytes } => {
                self.last_percent = None;
                eprintln!("  {name}: downloading {}", megabytes(*bytes));
            }
            Event::Progress { name, done, total } => {
                let percent = percent_of(*done, *total);
                // On a terminal every change is shown; in a log, every tenth.
                let due = if self.live {
                    self.last_percent != Some(percent)
                } else {
                    percent / 10 != self.last_percent.unwrap_or(u64::MAX) / 10
                };
                if due {
                    self.last_percent = Some(percent);
                    if self.live {
                        eprint!("\r  {}", progress_line(name, *done, *total));
                    } else {
                        eprintln!("  {}", progress_line(name, *done, *total));
                    }
                }
            }
            Event::Installed { name, bytes } => {
                if self.live && self.last_percent.is_some() {
                    eprint!("\r\x1b[2K");
                }
                eprintln!("  {name}: installed ({})", megabytes(*bytes));
            }
        }
    }
}

fn percent_of(done: u64, total: u64) -> u64 {
    (done.min(total) * 100).checked_div(total).unwrap_or(100)
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

/// `stars-gaia.bin: 45% (128.0 of 284.6 MB)`.
fn progress_line(name: &str, done: u64, total: u64) -> String {
    format!(
        "{name}: {}% ({} of {})",
        percent_of(done, total),
        megabytes(done).trim_end_matches(" MB"),
        megabytes(total)
    )
}

/// What to tell the user when no star catalog is installed.
pub fn missing_message(reason: &str, directory: &Path, program: &str) -> String {
    format!(
        "no Seiza star catalog is installed, so plate solving (SolvedRA, SolvedDEC, \
         SolvedRotation) is skipped.\n\
         \x20 {reason}\n\
         \x20 To download the catalogs ({SOLVER_DOWNLOAD_SIZE}) into {}, run:\n\
         \x20     {program} --download-catalogs\n\
         \x20 Set SEIZA_CATALOG_DIR first to use another directory.",
        directory.display()
    )
}

/// What to tell the user when the blind index is missing.
pub fn blind_missing_message(directory: &Path, program: &str) -> String {
    format!(
        "the Seiza blind index ({BLIND_INDEX}) is not installed. Frames whose header position \
         is correct still solve, but a wrong position cannot be recovered.\n\
         \x20 To download it ({BLIND_DOWNLOAD_SIZE}) into {}, run (files that are already \
         installed are kept):\n\
         \x20     {program} --download-catalogs",
        directory.display()
    )
}

/// The sizes shown to the user for `SOLVER_FILES`: 21.9 + 298.4 + 1,177.6 +
/// 1,292.8 MB are transferred (zstd), 25.5 + 367.3 + 1,541.3 + 1,633.5 MB are
/// installed.
const SOLVER_DOWNLOAD_SIZE: &str = "2.8 GB to download, 3.6 GB on disk";
/// The blind index alone: 1,292.8 MB transferred, 1,633.5 MB installed.
const BLIND_DOWNLOAD_SIZE: &str = "1.3 GB to download, 1.6 GB on disk";

/// The instructions for the current machine, or `None` when everything is there.
/// The second value says whether the problem is an error (no star catalog) or
/// only a notice (no blind index).
pub fn startup_notice() -> Option<(String, bool)> {
    let directory = default_directory();
    let program = program_name();
    match installed() {
        Installed::Missing { reason } => {
            Some((missing_message(&reason, &directory, &program), true))
        }
        Installed::StarsOnly { .. } => Some((blind_missing_message(&directory, &program), false)),
        Installed::Complete { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn sha(bytes: &[u8]) -> String {
        hex(Sha256::digest(bytes).as_slice())
    }

    /// A small HTTP server that serves fixed bodies and counts requests.
    struct Server {
        base: String,
        routes: Arc<Mutex<HashMap<String, Vec<u8>>>>,
        hits: Arc<Mutex<Vec<String>>>,
    }

    impl Server {
        fn start() -> Server {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let routes: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
            let hits: Arc<Mutex<Vec<String>>> = Arc::default();
            let (served_routes, served_hits) = (Arc::clone(&routes), Arc::clone(&hits));
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let mut request_line = String::new();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    if reader.read_line(&mut request_line).is_err() {
                        continue;
                    }
                    // Read the headers up to the empty line.
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) <= 2 {
                            break;
                        }
                    }
                    let path = request_line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .to_string();
                    served_hits.lock().unwrap().push(path.clone());
                    let body = served_routes.lock().unwrap().get(&path).cloned();
                    let _ = match body {
                        Some(body) => {
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body))
                        }
                        None => stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        ),
                    };
                }
            });
            Server { base, routes, hits }
        }

        fn serve(&self, path: &str, body: Vec<u8>) {
            self.routes.lock().unwrap().insert(format!("/{path}"), body);
        }

        fn requests(&self) -> Vec<String> {
            self.hits.lock().unwrap().clone()
        }
    }

    /// Content that compresses (so the transport differs from the file).
    fn sample(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| ((i / 7) as u8).wrapping_add(seed))
            .collect()
    }

    /// Bytes that do not compress, so that the transfer is as big as the file.
    fn noise(len: usize) -> Vec<u8> {
        let mut state = 0x2545_F491u32;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 8) as u8
            })
            .collect()
    }

    /// Publishes `files` (name, content) with a zstd transport for the names in
    /// `compressed`, and returns the manifest text.
    fn publish(server: &Server, files: &[(&str, Vec<u8>)], compressed: &[&str]) {
        let mut file_entries = Vec::new();
        let mut transport_entries = Vec::new();
        for (name, content) in files {
            let digest = sha(content);
            let key = format!("artifacts/{digest}/{name}");
            file_entries.push(format!(
                r#"{{"name":"{name}","key":"{key}","bytes":{},"sha256":"{digest}"}}"#,
                content.len()
            ));
            server.serve(&key, content.clone());
            if compressed.contains(name) {
                let encoded = zstd::encode_all(content.as_slice(), 3).unwrap();
                let encoded_digest = sha(&encoded);
                let transport_key = format!("artifacts/{encoded_digest}/{name}.zst");
                transport_entries.push(format!(
                    r#"{{"name":"{name}","encoding":"zstd","key":"{transport_key}","bytes":{},"sha256":"{encoded_digest}"}}"#,
                    encoded.len()
                ));
                server.serve(&transport_key, encoded);
            }
        }
        let manifest = format!(
            r#"{{"version":"test-bundle","files":[{}],"transports":[{}]}}"#,
            file_entries.join(","),
            transport_entries.join(",")
        );
        server.serve("manifest.json", manifest.into_bytes());
    }

    fn run(server: &Server, dir: &Path, names: &[&str]) -> (Result<Summary>, Vec<Event>) {
        let mut events = Vec::new();
        let result = download(&server.base, dir, names, &mut |event| events.push(event));
        (result, events)
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_manifest_of_the_real_bundle_format_is_understood() {
        let text = r#"{"version":"v","files":[
            {"name":"a.bin","key":"artifacts/aa/a.bin","bytes":10,"sha256":"aa"},
            {"name":"b.bin","bytes":20,"sha256":"bb"}],
          "transports":[{"name":"a.bin","encoding":"zstd","key":"artifacts/zz/a.bin.zst","bytes":4,"sha256":"zz"},
            {"name":"b.bin","encoding":"gzip","key":"x","bytes":1,"sha256":"y"}]}"#;
        let manifest = parse_manifest(text).unwrap();
        assert_eq!(manifest.version, "v");
        assert_eq!(manifest.artifacts[0].key, "artifacts/aa/a.bin");
        assert_eq!(manifest.artifacts[0].zstd.as_ref().unwrap().bytes, 4);
        // No key means the name is the key, and only zstd transports are used.
        assert_eq!(manifest.artifacts[1].key, "b.bin");
        assert_eq!(manifest.artifacts[1].zstd, None);
    }

    #[test]
    fn a_bad_manifest_says_what_is_missing() {
        for (text, needle) in [
            ("not json", "not JSON"),
            (r#"{"files":[]}"#, "no version"),
            (r#"{"version":"v"}"#, "no list of files"),
            (
                r#"{"version":"v","files":[{"bytes":1,"sha256":"x"}]}"#,
                "no name",
            ),
            (r#"{"version":"v","files":[{"name":"a"}]}"#, "no size"),
            (
                r#"{"version":"v","files":[{"name":"a","bytes":1}]}"#,
                "no checksum",
            ),
        ] {
            let message = format!("{:#}", parse_manifest(text).unwrap_err());
            assert!(message.contains(needle), "{text}: {message}");
        }
    }

    #[test]
    fn files_are_downloaded_checked_and_installed_through_either_transport() {
        let server = Server::start();
        let (plain, packed, random) = (sample(300_000, 1), sample(900_000, 9), noise(9_000_000));
        publish(
            &server,
            &[
                ("plain.bin", plain.clone()),
                ("packed.bin", packed.clone()),
                ("random.bin", random.clone()),
            ],
            &["packed.bin", "random.bin"],
        );
        let dir = TempDir::new("catalogs-ok");
        let (result, events) = run(
            &server,
            dir.path(),
            &["plain.bin", "packed.bin", "random.bin"],
        );
        assert_eq!(
            result.unwrap(),
            Summary {
                installed: 3,
                skipped: 0
            }
        );
        assert_eq!(std::fs::read(dir.path().join("plain.bin")).unwrap(), plain);
        assert_eq!(
            std::fs::read(dir.path().join("packed.bin")).unwrap(),
            packed
        );
        assert_eq!(
            std::fs::read(dir.path().join("random.bin")).unwrap(),
            random
        );
        assert_eq!(
            leftovers(dir.path()),
            ["packed.bin", "plain.bin", "random.bin"]
        );

        // The compressed files were fetched through their transports, not plain.
        let requests = server.requests();
        assert!(
            requests.iter().any(|r| r.ends_with("packed.bin.zst")),
            "{requests:?}"
        );
        assert!(
            !requests.iter().any(|r| r.ends_with("/packed.bin")),
            "{requests:?}"
        );
        assert!(
            requests.iter().any(|r| r.ends_with("/plain.bin")),
            "{requests:?}"
        );

        // The transfer size reported for a compressible file is the small one.
        let started: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::Started { name, bytes } => Some((name.as_str(), *bytes)),
                _ => None,
            })
            .collect();
        assert_eq!(started[0], ("plain.bin", 300_000));
        assert!(started[1].1 < 900_000, "{started:?}");

        // The big transfer crosses the 4 MB progress step; progress never
        // exceeds the transfer size and only moves forward.
        let transfer = started[2].1;
        let progress: Vec<u64> = events
            .iter()
            .filter_map(|e| match e {
                Event::Progress { name, done, total } if name == "random.bin" => {
                    assert_eq!(*total, transfer);
                    assert!(done <= total);
                    Some(*done)
                }
                _ => None,
            })
            .collect();
        assert!(!progress.is_empty(), "{events:?}");
        assert!(
            progress.windows(2).all(|pair| pair[0] < pair[1]),
            "{progress:?}"
        );
        assert!(matches!(
            events.last(),
            Some(Event::Installed { name, bytes: 9_000_000 }) if name == "random.bin"
        ));
    }

    #[test]
    fn a_file_that_is_already_installed_is_not_downloaded_again() {
        let server = Server::start();
        let content = sample(50_000, 3);
        publish(&server, &[("a.bin", content.clone())], &[]);
        let dir = TempDir::new("catalogs-skip");
        std::fs::write(dir.path().join("a.bin"), &content).unwrap();
        let (result, events) = run(&server, dir.path(), &["a.bin"]);
        assert_eq!(
            result.unwrap(),
            Summary {
                installed: 0,
                skipped: 1
            }
        );
        assert_eq!(
            events,
            [Event::Skipped {
                name: "a.bin".into(),
                bytes: 50_000
            }]
        );
        assert_eq!(
            server.requests(),
            ["/manifest.json"],
            "only the manifest was fetched"
        );
    }

    #[test]
    fn a_file_of_the_wrong_size_is_downloaded_again() {
        let server = Server::start();
        let content = sample(50_000, 3);
        publish(&server, &[("a.bin", content.clone())], &[]);
        let dir = TempDir::new("catalogs-redo");
        std::fs::write(dir.path().join("a.bin"), b"truncated").unwrap();
        let (result, _) = run(&server, dir.path(), &["a.bin"]);
        assert_eq!(result.unwrap().installed, 1);
        assert_eq!(std::fs::read(dir.path().join("a.bin")).unwrap(), content);
    }

    #[test]
    fn corrupt_data_is_rejected_and_nothing_is_left_behind() {
        for compressed in [false, true] {
            let server = Server::start();
            let content = sample(200_000, 5);
            let names: &[&str] = if compressed { &["bad.bin"] } else { &[] };
            publish(&server, &[("bad.bin", content.clone())], names);
            // Serve other bytes of the right length under the real key.
            let digest = sha(&content);
            let key = if compressed {
                let encoded = zstd::encode_all(content.as_slice(), 3).unwrap();
                format!("artifacts/{}/bad.bin.zst", sha(&encoded))
            } else {
                format!("artifacts/{digest}/bad.bin")
            };
            let mut tampered = if compressed {
                zstd::encode_all(content.as_slice(), 3).unwrap()
            } else {
                content.clone()
            };
            let middle = tampered.len() / 2;
            tampered[middle] ^= 0xFF;
            server.serve(&key, tampered);

            let dir = TempDir::new("catalogs-corrupt");
            let (result, _) = run(&server, dir.path(), &["bad.bin"]);
            let message = format!("{:#}", result.unwrap_err());
            assert!(message.contains("bad.bin"), "{message}");
            assert!(
                message.contains("checksum")
                    || message.contains("corrupt")
                    || message.contains("reading"),
                "compressed={compressed}: {message}"
            );
            assert_eq!(
                leftovers(dir.path()),
                Vec::<String>::new(),
                "compressed={compressed}"
            );
        }
    }

    #[test]
    fn a_server_that_sends_too_much_is_cut_off() {
        let server = Server::start();
        let content = sample(10_000, 7);
        publish(&server, &[("big.bin", content.clone())], &[]);
        let key = format!("artifacts/{}/big.bin", sha(&content));
        server.serve(&key, sample(2_000_000, 7));
        let dir = TempDir::new("catalogs-toobig");
        let (result, _) = run(&server, dir.path(), &["big.bin"]);
        let message = format!("{:#}", result.unwrap_err());
        assert!(
            message.contains("larger than") || message.contains("bytes"),
            "{message}"
        );
        assert_eq!(leftovers(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn a_missing_artifact_is_an_error_naming_the_url() {
        let server = Server::start();
        let content = sample(1_000, 2);
        publish(&server, &[("gone.bin", content.clone())], &[]);
        let key = format!("artifacts/{}/gone.bin", sha(&content));
        server.routes.lock().unwrap().remove(&format!("/{key}"));
        let dir = TempDir::new("catalogs-404");
        let (result, _) = run(&server, dir.path(), &["gone.bin"]);
        let message = format!("{:#}", result.unwrap_err());
        assert!(message.contains("gone.bin"), "{message}");
        assert!(
            message.contains("404") || message.contains("status"),
            "{message}"
        );
        assert_eq!(leftovers(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn a_name_the_bundle_does_not_have_fails_before_any_download() {
        let server = Server::start();
        publish(&server, &[("a.bin", sample(100, 1))], &[]);
        let dir = TempDir::new("catalogs-unknown");
        let (result, events) = run(&server, dir.path(), &["a.bin", "nope.bin"]);
        let message = format!("{:#}", result.unwrap_err());
        assert!(
            message.contains("nope.bin is not in the catalog bundle test-bundle"),
            "{message}"
        );
        assert!(events.is_empty());
        assert_eq!(leftovers(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn an_unreachable_server_is_an_error_naming_the_manifest_url() {
        let dir = TempDir::new("catalogs-down");
        let mut events = Vec::new();
        // Port 1 on localhost refuses connections.
        let result = download("http://127.0.0.1:1", dir.path(), &["a.bin"], &mut |e| {
            events.push(e)
        });
        let message = format!("{:#}", result.unwrap_err());
        assert!(
            message.contains("http://127.0.0.1:1/manifest.json"),
            "{message}"
        );
    }

    #[test]
    fn the_solver_files_are_the_three_star_catalogs_and_the_blind_index() {
        assert_eq!(SOLVER_FILES.len(), 4);
        assert!(SOLVER_FILES
            .iter()
            .all(|name| name.ends_with(".bin") || name.ends_with(".idx")));
        assert!(SOLVER_FILES.contains(&BLIND_INDEX));
        assert!(!SOLVER_FILES.iter().any(|name| name.contains("gaia20")));
    }

    #[test]
    fn the_messages_tell_the_user_how_to_download() {
        let dir = Path::new("/data/seiza/catalogs");
        let missing = missing_message("no star catalog found", dir, "createImageCache");
        assert!(
            missing.contains("no Seiza star catalog is installed"),
            "{missing}"
        );
        assert!(
            missing.contains("createImageCache --download-catalogs"),
            "{missing}"
        );
        assert!(missing.contains("/data/seiza/catalogs"), "{missing}");
        assert!(missing.contains("SEIZA_CATALOG_DIR"), "{missing}");
        assert!(missing.contains("no star catalog found"), "{missing}");
        assert!(missing.contains("2.8 GB to download"), "{missing}");
        let blind = blind_missing_message(dir, "cic");
        assert!(blind.contains("blind-gaia16.idx"), "{blind}");
        assert!(blind.contains("cic --download-catalogs"), "{blind}");
        assert!(blind.contains("1.3 GB to download"), "{blind}");
        assert!(blind.contains("already installed are kept"), "{blind}");
    }

    #[test]
    fn progress_numbers_are_formatted_for_people() {
        assert_eq!(percent_of(0, 200), 0);
        assert_eq!(percent_of(50, 200), 25);
        assert_eq!(percent_of(300, 200), 100, "never above 100");
        assert_eq!(percent_of(5, 0), 100, "an empty transfer is complete");
        assert_eq!(megabytes(25_473_888), "25.5 MB");
        assert_eq!(
            progress_line("stars-gaia.bin", 128_000_000, 284_600_000),
            "stars-gaia.bin: 44% (128.0 of 284.6 MB)"
        );
    }

    #[test]
    fn installed_reports_what_the_solver_would_find() {
        // Whatever this machine has, the answer is one of the three states and
        // agrees with the resolver the solver itself uses.
        match installed() {
            Installed::Missing { reason } => {
                assert!(seiza::data_paths::star_data(None).is_err());
                assert!(!reason.is_empty());
            }
            Installed::StarsOnly { stars } | Installed::Complete { stars, .. } => {
                assert_eq!(seiza::data_paths::star_data(None).unwrap(), stars);
            }
        }
    }
}
