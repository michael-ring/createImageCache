//! createImageCache: reads an astrophotography directory tree, completes the
//! metadata of every FITS image and writes a jpg preview with the metadata
//! embedded.

mod catalog;
mod catalogs;
mod config;
mod fields;
mod fits;
mod format;
mod jpegmeta;
mod jsonmeta;
mod measure;
mod pipeline;
mod preview;
mod progress;
mod scan;
mod scope;
mod sky;
mod solve;
mod stretch;
mod target;
#[cfg(test)]
mod testutil;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

use stretch::StretchSelection;

/// Finds the images under a directory tree, collects their metadata from the
/// ImageMetaData*.json files, the image headers and the pixels, checks that
/// every image belongs to exactly one scope in the configuration file, and
/// writes jpg previews.
#[derive(Parser, Debug, PartialEq)]
#[command(version)]
struct Cli {
    /// Root of the astrophotography directory tree to search for *.fits and
    /// *.xisf files.
    #[arg(
        long,
        value_name = "DIR",
        value_parser = path_argument,
        required_unless_present = "download_catalogs"
    )]
    basedir: Option<PathBuf>,

    /// Directory where the jpg previews are stored, below one directory per
    /// scope and one per object. Without it nothing is written. A preview that
    /// already exists is left alone.
    #[arg(long, value_name = "DIR", value_parser = path_argument)]
    targetdir: Option<PathBuf>,

    /// How the linear image is stretched for the preview. `all` writes one jpg
    /// per method, named <image>.<method>.jpg, to compare them.
    #[arg(long, value_name = "METHOD", value_enum, default_value = "nina")]
    stretch: StretchSelection,

    /// List the previews that would be written, without reading or writing any
    /// image. Needs --targetdir.
    #[arg(long, requires = "targetdir")]
    dry_run: bool,

    /// Seconds a single frame may take to plate solve. A frame that does not
    /// solve in time is a warning and keeps its solved fields empty.
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = solve::DEFAULT_TIMEOUT_SECS,
        value_parser = clap::value_parser!(u64).range(1..)
    )]
    platesolve_timeout: u64,

    /// Download the Seiza star catalogs and the blind index that plate solving
    /// needs (2.8 GB to download, 3.6 GB on disk) and exit. Files that are already installed are kept.
    /// They go to SEIZA_CATALOG_DIR, or the platform's data directory.
    #[arg(long, conflicts_with_all = ["basedir", "targetdir", "dry_run"])]
    download_catalogs: bool,

    /// Print <alias>/<object> of the first FITS image whose telescope is in the
    /// configuration file, as soon as it is found, and exit with 0. Nothing is
    /// written. Without a match the exit code is 1.
    #[arg(long, requires = "basedir", conflicts_with_all = ["targetdir", "dry_run", "download_catalogs"])]
    detect_alias_object: bool,
    /// For every file, show how long each of the steps 5 to 8 (FITS header, Sun
    /// and Moon, pixel data, plate solve) took and what it filled, and which kind
    /// of plate solve was done.
    #[arg(short, long)]
    verbose: bool,

    /// Configuration file with the scope aliases. Default: createImageCache.json
    /// in the directory of the program, or the directory above it, or the one
    /// above that, or the per-user configuration directory.
    #[arg(long, value_name = "FILE", value_parser = path_argument)]
    config: Option<PathBuf>,
}

fn main() -> ExitCode {
    // clap prints help and usage errors itself and exits with 0 or 2.
    let cli = Cli::parse();
    match run(&cli) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(errors) => {
            eprintln!("{errors} error(s)");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

/// A path given on the command line.
///
/// A value that starts with `=` is almost always a typo such as
/// `--targetdir =C:\out`: the `=` belongs directly after the option name, or
/// not at all. Taken literally it names a directory `=C:` that no file system
/// accepts, and the error only shows up when the first jpg is written.
///
/// A leading `~` is replaced by the home directory. The shell does that for
/// `--targetdir ~/out` but not for `--targetdir=~/out` or a quoted value, and
/// Windows shells never do.
fn path_argument(value: &str) -> Result<PathBuf, String> {
    match value.strip_prefix('=') {
        Some(rest) => Err(format!(
            "the path \"{value}\" starts with '='. Write the option and the path as \
             `--option {rest}` or `--option={rest}`, without a space before the '='"
        )),
        None => expand_home(value, home_directory().as_deref()),
    }
}
/// The user's home directory: `HOME`, or `USERPROFILE` on Windows.
fn home_directory() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .find(|path| !path.as_os_str().is_empty())
}
/// Replaces a leading `~`, `~/` or `~\` by `home`. `~user` and a `~` anywhere
/// else are ordinary characters of the name.
fn expand_home(value: &str, home: Option<&std::path::Path>) -> Result<PathBuf, String> {
    let rest = match value.strip_prefix('~') {
        Some("") => "",
        Some(rest) if rest.starts_with(['/', '\\']) => &rest[1..],
        _ => return Ok(PathBuf::from(value)),
    };
    let home = home.ok_or_else(|| {
        format!("cannot expand '~' in \"{value}\": the HOME environment variable is not set")
    })?;
    Ok(if rest.is_empty() {
        home.to_path_buf()
    } else {
        home.join(rest)
    })
}
/// `path` made absolute, without touching the file system, so a relative
/// `--targetdir` still shows where the jpg really is.
fn complete_path(path: &std::path::Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}
/// The name of the file without its directory, for messages.
fn file_name(path: &std::path::Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Runs the tool and returns the number of errors that were reported. A
/// configuration that cannot be used stops the run before any image is read.
fn run(cli: &Cli) -> anyhow::Result<usize> {
    let Some(basedir) = &cli.basedir else {
        return download_catalogs();
    };
    let config_path = match &cli.config {
        Some(path) => path.clone(),
        None => config::default_path()?,
    };
    let config = config::load(&config_path)?;
    if cli.detect_alias_object {
        return match pipeline::detect_alias_object(basedir, &config) {
            Some(alias_object) => {
                println!("{alias_object}");
                Ok(0)
            }
            None => Err(anyhow::anyhow!(
                "no scope alias detected: no FITS image below {} has an object and a \
                 telescope that matches an alias in {}",
                basedir.display(),
                config_path.display()
            )),
        };
    }

    // Plate solving needs the Seiza catalogs. Say so once, before any work, and
    // how to get them, instead of failing frame after frame.
    let mut errors = 0;
    let mut solver = solve::Solver::Ready;
    if let Some((message, is_error)) = catalogs::startup_notice() {
        if is_error {
            eprintln!("error: {message}");
            errors += 1;
            solver = solve::Solver::Unavailable;
        } else {
            eprintln!("notice: {message}");
        }
    }

    // With --verbose a step that does real work shows its name as soon as it
    // starts, so a slow one (a plate solve can take minutes) is visible while it
    // runs; the time and the result complete the same line.
    let mut label_shown = false;
    let options = pipeline::Options {
        targetdir: cli.targetdir.as_deref(),
        selection: cli.stretch,
        dry_run: cli.dry_run,
        solve_timeout: std::time::Duration::from_secs(cli.platesolve_timeout),
    };
    let report = pipeline::run(
        basedir,
        &config,
        &config_path,
        &options,
        solver,
        &mut |event| match event {
            progress::Progress::Started(path) => println!("Working on {}", file_name(path)),
            progress::Progress::StepStarted(step) if cli.verbose => {
                print!("{}", progress::format_label(step));
                let _ = std::io::Write::flush(&mut std::io::stdout());
                label_shown = true;
            }
            progress::Progress::Step(report) if cli.verbose => {
                if label_shown {
                    println!("{}", progress::format_outcome(&report));
                } else {
                    println!("{}", progress::format_step(&report));
                }
                label_shown = false;
            }
            progress::Progress::StepStarted(_) | progress::Progress::Step(_) => {}
            progress::Progress::UpToDate if cli.verbose => {
                println!("  up to date, nothing to do");
            }
            progress::Progress::UpToDate => {}
            progress::Progress::Preview(preview::Event::Started(path)) => {
                println!("Writing preview for {}", file_name(path));
            }
            progress::Progress::Preview(preview::Event::Saved(path)) if cli.verbose => {
                println!(
                    "{}{}",
                    progress::format_name("saved"),
                    complete_path(path).display()
                );
            }
            progress::Progress::Preview(preview::Event::Saved(_)) => {}
            progress::Progress::Preview(preview::Event::Finished {
                elapsed,
                written,
                updated,
                failed,
            }) if cli.verbose => println!(
                "{}{:>9}  wrote {written}, updated {updated}, failed {failed}",
                progress::format_name("preview"),
                progress::format_duration(elapsed)
            ),
            progress::Progress::Preview(preview::Event::Finished { .. }) => {}
            progress::Progress::Warning(message) => eprintln!("warning: {message}"),
            progress::Progress::Error(message) => eprintln!("error: {message}"),
        },
    );
    errors += report.errors;
    if options.targetdir.is_some() {
        let outcome = &report.outcome;
        for path in &outcome.would_write {
            eprintln!("would write: {}", path.display());
        }
        for path in &outcome.would_update {
            eprintln!("would update the metadata of: {}", path.display());
        }
        if cli.dry_run {
            eprintln!(
                "previews: {} would be written, {} would get new metadata, {} up to date",
                outcome.would_write.len(),
                outcome.would_update.len(),
                outcome.up_to_date
            );
        } else {
            eprintln!(
                "previews: {} written, {} got new metadata, {} up to date",
                outcome.written, outcome.updated, outcome.up_to_date
            );
        }
    }
    Ok(errors)
}

/// Downloads the catalogs the plate solver needs into the catalog directory.
/// Returns the number of errors, which is zero: a failed download is an `Err`.
fn download_catalogs() -> anyhow::Result<usize> {
    let directory = catalogs::default_directory();
    eprintln!(
        "Downloading the Seiza catalogs for plate solving into {}",
        directory.display()
    );
    let mut progress = catalogs::ProgressPrinter::new();
    let summary = catalogs::download(
        catalogs::BASE_URL,
        &directory,
        catalogs::SOLVER_FILES,
        &mut |event| progress.show(&event),
    )?;
    println!(
        "{} downloaded, {} already installed. The catalogs are in {}",
        summary.installed,
        summary.skipped,
        directory.display()
    );
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;
    use stretch::StretchMethod;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("createImageCache").chain(args.iter().copied()))
    }

    #[test]
    fn a_path_that_starts_with_an_equals_sign_is_refused_with_a_hint() {
        let err = parse(&["--basedir", "d", "--targetdir", r"=C:\out"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ValueValidation);
        let text = err.to_string();
        assert!(text.contains(r"--option C:\out"), "{text}");
        assert!(parse(&["--basedir", "d", "--targetdir=/out"]).is_ok());
        assert!(parse(&["--basedir=/data", "--config=x.json"]).is_ok());
        assert!(parse(&["--basedir", "=d"]).is_err());
        assert!(parse(&["--basedir", "d", "--config", "=x"]).is_err());
    }

    #[test]
    fn a_leading_tilde_is_the_home_directory() {
        let home = std::path::Path::new("/home/me");
        let expand = |v: &str| expand_home(v, Some(home)).unwrap();
        assert_eq!(expand("~"), home);
        assert_eq!(expand("~/astro/out"), home.join("astro/out"));
        assert_eq!(expand(r"~\astro"), home.join("astro"));
        // Not a home reference: left as written.
        assert_eq!(expand("~other/x"), PathBuf::from("~other/x"));
        assert_eq!(expand("a/~/b"), PathBuf::from("a/~/b"));
        assert_eq!(expand("/data/~x"), PathBuf::from("/data/~x"));
        assert!(expand_home("~/x", None).unwrap_err().contains("HOME"));
        assert_eq!(expand_home("/x", None).unwrap(), PathBuf::from("/x"));
        // Through the parser, with the real home directory.
        let cli = parse(&["--basedir=~/data", "--targetdir", "~"]).unwrap();
        let home = home_directory().unwrap();
        assert_eq!(cli.basedir, Some(home.join("data")));
        assert_eq!(cli.targetdir, Some(home));
    }
    #[test]
    fn the_plate_solve_timeout_defaults_to_ten_seconds_and_must_be_positive() {
        let cli = parse(&["--basedir", "/data"]).unwrap();
        assert_eq!(cli.platesolve_timeout, 10);
        let cli = parse(&["--basedir", "/data", "--platesolve-timeout", "45"]).unwrap();
        assert_eq!(cli.platesolve_timeout, 45);
        for bad in ["0", "-3", "abc"] {
            assert!(parse(&["--basedir", "/data", "--platesolve-timeout", bad]).is_err());
        }
    }

    #[test]
    fn basedir_is_required_and_targetdir_is_optional() {
        let cli = parse(&["--basedir", "/data"]).unwrap();
        assert_eq!(cli.basedir, Some(PathBuf::from("/data")));
        assert_eq!(cli.targetdir, None);
        assert_eq!(cli.config, None);
        assert!(!cli.verbose);
        assert_eq!(cli.stretch, StretchSelection::One(StretchMethod::Nina));
        assert!(!cli.dry_run);

        let cli = parse(&["--targetdir", "/out", "--basedir", "/data"]).unwrap();
        assert_eq!(cli.basedir, Some(PathBuf::from("/data")));
        assert_eq!(cli.targetdir, Some(PathBuf::from("/out")));

        assert_eq!(
            parse(&[]).unwrap_err().kind(),
            ErrorKind::MissingRequiredArgument
        );
    }

    #[test]
    fn detect_alias_object_needs_a_basedir_and_stands_apart_from_writing() {
        assert!(!parse(&["--basedir", "d"]).unwrap().detect_alias_object);
        assert!(
            parse(&["--basedir", "d", "--detect-alias-object"])
                .unwrap()
                .detect_alias_object
        );
        assert!(parse(&["--detect-alias-object"]).is_err());
        assert!(parse(&[
            "--basedir",
            "d",
            "--detect-alias-object",
            "--targetdir",
            "o"
        ])
        .is_err());
        assert!(parse(&["--detect-alias-object", "--download-catalogs"]).is_err());
    }
    #[test]
    fn config_is_optional_and_takes_a_file() {
        let cli = parse(&["--basedir", "d", "--config", "/etc/my config.json"]).unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("/etc/my config.json")));
    }

    #[test]
    fn stretch_takes_a_method_or_all() {
        let stretch =
            |value: &str| parse(&["--basedir", "d", "--stretch", value]).map(|c| c.stretch);
        assert_eq!(stretch("all").unwrap(), StretchSelection::All);
        assert_eq!(
            stretch("percentile-asinh").unwrap(),
            StretchSelection::One(StretchMethod::PercentileAsinh)
        );
        for method in StretchMethod::ALL {
            assert_eq!(
                stretch(method.name()).unwrap(),
                StretchSelection::One(method)
            );
        }
        let err = stretch("sepia").unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidValue);
        assert!(
            err.to_string().contains("auto-mtf"),
            "lists the choices: {err}"
        );
    }

    #[test]
    fn dry_run_needs_a_target_directory() {
        assert!(
            parse(&["--basedir", "d", "--targetdir", "t", "--dry-run"])
                .unwrap()
                .dry_run
        );
        assert_eq!(
            parse(&["--basedir", "d", "--dry-run"]).unwrap_err().kind(),
            ErrorKind::MissingRequiredArgument
        );
    }

    #[test]
    fn download_catalogs_needs_no_basedir_and_stands_alone() {
        let cli = parse(&["--download-catalogs"]).unwrap();
        assert!(cli.download_catalogs);
        assert_eq!(cli.basedir, None);
        assert!(!parse(&["--basedir", "d"]).unwrap().download_catalogs);
        for other in [
            &["--download-catalogs", "--basedir", "d"][..],
            &["--download-catalogs", "--targetdir", "t"][..],
        ] {
            assert_eq!(
                parse(other).unwrap_err().kind(),
                ErrorKind::ArgumentConflict,
                "{other:?}"
            );
        }
    }

    #[test]
    fn verbose_has_a_long_and_a_short_form() {
        assert!(parse(&["--basedir", "d", "--verbose"]).unwrap().verbose);
        assert!(parse(&["--basedir", "d", "-v"]).unwrap().verbose);
        assert!(!parse(&["--basedir", "d"]).unwrap().verbose);
    }

    #[test]
    fn bad_arguments_are_usage_errors() {
        assert_eq!(
            parse(&["--basedir"]).unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
        assert_eq!(
            parse(&["--basedir", "x", "--other"]).unwrap_err().kind(),
            ErrorKind::UnknownArgument
        );
        assert_eq!(
            parse(&["--basedir", "x", "stray"]).unwrap_err().kind(),
            ErrorKind::UnknownArgument
        );
    }

    #[test]
    fn help_lists_all_options() {
        let err = parse(&["--help"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::DisplayHelp);
        let text = err.to_string();
        assert!(text.contains("--basedir <DIR>"));
        assert!(text.contains("--targetdir <DIR>"));
        assert!(text.contains("--config <FILE>"));
        assert!(text.contains("--stretch <METHOD>"));
        assert!(text.contains("--dry-run"));
        assert!(text.contains("--download-catalogs"));
        assert!(text.contains("--verbose"));
    }

    #[test]
    fn paths_with_spaces_are_kept_whole() {
        let cli = parse(&["--basedir", "/data/NGC 2467"]).unwrap();
        assert_eq!(cli.basedir, Some(PathBuf::from("/data/NGC 2467")));
    }
}
