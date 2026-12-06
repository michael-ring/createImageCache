//! What the tool reports while it works: which file is being processed and,
//! with `--verbose`, how long each of the metadata steps 5 to 8 took for it.

use std::path::Path;
use std::time::Duration;

/// The per-file steps that fill the metadata, as numbered in AGENTS.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Step 5: the FITS header.
    Header,
    /// Step 6: Sun and Moon angles.
    SunMoon,
    /// Step 7: statistics and stars from the pixel data.
    Pixels,
    /// Step 8: plate solving.
    PlateSolve,
}

impl Step {
    #[cfg(test)]
    pub fn number(self) -> u8 {
        match self {
            Step::Header => 5,
            Step::SunMoon => 6,
            Step::Pixels => 7,
            Step::PlateSolve => 8,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Step::Header => "FITS header",
            Step::SunMoon => "Sun and Moon",
            Step::Pixels => "pixel data",
            Step::PlateSolve => "plate solve",
        }
    }
}

/// What one step did for one file.
#[derive(Debug, Clone, PartialEq)]
pub struct StepReport {
    pub step: Step,
    pub elapsed: Duration,
    /// Fields that were empty before the step and have a value now.
    pub filled: usize,
    /// Why the step had nothing to do, if it did not run.
    pub skipped: Option<&'static str>,
    /// More about what happened, such as how a plate solve was done.
    pub note: Option<String>,
}

/// An event while the files are processed.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress<'a> {
    /// Work on this file begins.
    Started(&'a Path),
    /// A step that does real work for the current file begins. A step that is
    /// skipped is only reported as done.
    StepStarted(Step),
    /// A step for the current file is done.
    Step(StepReport),
    /// Every preview of the current file exists and its metadata is complete,
    /// so nothing is done for it.
    UpToDate,
    /// The previews of the current file are being written.
    Preview(crate::preview::Event<'a>),
    /// A problem that does not stop the run, for stderr.
    Warning(&'a str),
    /// An error, for stderr. The run goes on and exits with 1 at the end.
    Error(&'a str),
}

/// `0.3 ms`, `42 ms` or `2.84 s`: three significant figures at most.
pub fn format_duration(elapsed: Duration) -> String {
    let millis = elapsed.as_secs_f64() * 1000.0;
    if millis < 1.0 {
        format!("{millis:.2} ms")
    } else if millis < 10.0 {
        format!("{millis:.1} ms")
    } else if millis < 1000.0 {
        format!("{millis:.0} ms")
    } else {
        format!("{:.2} s", millis / 1000.0)
    }
}

fn fields(count: usize) -> String {
    match count {
        1 => "1 field".to_string(),
        n => format!("{n} fields"),
    }
}

/// The start of a `--verbose` line: a name, padded so that what follows lines
/// up.
pub fn format_name(name: &str) -> String {
    format!("  {name:<14} ")
}

/// The start of a `--verbose` line for a step. Shown while the step is still
/// running.
pub fn format_label(step: Step) -> String {
    format_name(step.name())
}

/// The rest of the line: the time and what was filled, or why the step was
/// skipped.
pub fn format_outcome(report: &StepReport) -> String {
    match report.skipped {
        Some(reason) => format!("skipped, {reason}"),
        None => {
            let mut text = format!(
                "{:>9}  filled {}",
                format_duration(report.elapsed),
                fields(report.filled)
            );
            if let Some(note) = &report.note {
                text.push_str("; ");
                text.push_str(note);
            }
            text
        }
    }
}

/// One whole line for `--verbose`, for example
/// `  plate solve       312 ms  filled 3 fields; hinted solve ...`.
pub fn format_step(report: &StepReport) -> String {
    format!("{}{}", format_label(report.step), format_outcome(report))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(step: Step, millis: u64, filled: usize) -> StepReport {
        StepReport {
            step,
            elapsed: Duration::from_millis(millis),
            filled,
            skipped: None,
            note: None,
        }
    }

    #[test]
    fn durations_are_short_and_readable() {
        assert_eq!(format_duration(Duration::from_micros(300)), "0.30 ms");
        assert_eq!(format_duration(Duration::from_micros(4_200)), "4.2 ms");
        assert_eq!(format_duration(Duration::from_millis(42)), "42 ms");
        assert_eq!(format_duration(Duration::from_millis(999)), "999 ms");
        assert_eq!(format_duration(Duration::from_millis(2_840)), "2.84 s");
        assert_eq!(format_duration(Duration::from_secs(75)), "75.00 s");
        assert_eq!(format_duration(Duration::ZERO), "0.00 ms");
    }

    #[test]
    fn the_steps_keep_the_numbers_of_the_specification() {
        let numbers: Vec<(u8, &str)> =
            [Step::Header, Step::SunMoon, Step::Pixels, Step::PlateSolve]
                .iter()
                .map(|s| (s.number(), s.name()))
                .collect();
        assert_eq!(
            numbers,
            [
                (5, "FITS header"),
                (6, "Sun and Moon"),
                (7, "pixel data"),
                (8, "plate solve")
            ]
        );
    }

    #[test]
    fn a_step_that_ran_shows_time_and_filled_fields() {
        let line = format_step(&report(Step::Pixels, 2_840, 9));
        assert_eq!(line, "  pixel data        2.84 s  filled 9 fields");
        assert_eq!(
            format_step(&report(Step::Header, 12, 1)),
            "  FITS header        12 ms  filled 1 field"
        );
    }

    #[test]
    fn a_skipped_step_says_why_and_shows_no_time() {
        let mut skipped = report(Step::SunMoon, 0, 0);
        skipped.skipped = Some("nothing to fill");
        assert_eq!(
            format_step(&skipped),
            "  Sun and Moon   skipped, nothing to fill"
        );
    }

    #[test]
    fn a_note_is_appended() {
        let mut solved = report(Step::PlateSolve, 312, 3);
        solved.note = Some("hinted solve".to_string());
        assert_eq!(
            format_step(&solved),
            "  plate solve       312 ms  filled 3 fields; hinted solve"
        );
    }

    #[test]
    fn the_lines_of_steps_that_ran_line_up_whatever_the_time() {
        let mut lines = Vec::new();
        for (step, millis) in [
            (Step::Header, 3),
            (Step::Pixels, 2_840),
            (Step::PlateSolve, 312),
        ] {
            lines.push(format_step(&report(step, millis, 2)));
        }
        let column: Vec<usize> = lines.iter().map(|l| l.find("filled").unwrap()).collect();
        assert!(column.windows(2).all(|w| w[0] == w[1]), "{lines:#?}");
    }

    #[test]
    fn a_line_is_the_label_followed_by_the_outcome() {
        let mut solved = report(Step::PlateSolve, 312, 3);
        solved.note = Some("hinted solve".to_string());
        assert_eq!(format_label(Step::PlateSolve), "  plate solve    ");
        assert_eq!(
            format!(
                "{}{}",
                format_label(Step::PlateSolve),
                format_outcome(&solved)
            ),
            format_step(&solved)
        );
        // The label is the same width for every step, so a line printed in two
        // parts looks the same as one printed at once.
        let widths: Vec<usize> = [Step::Header, Step::SunMoon, Step::Pixels, Step::PlateSolve]
            .iter()
            .map(|s| format_label(*s).chars().count())
            .collect();
        assert!(widths.windows(2).all(|w| w[0] == w[1]), "{widths:?}");
    }
}
