//! Display stretches: turn linear samples into the 8-bit gray of a preview.
//!
//! Every model of `seiza-stretch` is offered. Some work from the image alone.
//! Others need levels the caller has to supply, so [`model_for`] derives them
//! from the image's own statistics, as described on [`Levels`].

use anyhow::{bail, Context, Result};
use clap::builder::PossibleValue;
use clap::ValueEnum;
use seiza_fits::{midtones_transfer_function, statistics_u16, stretch_u16_to_u8};
use seiza_stretch::{
    ColorStrategy, GhsParams, ImageShape, LayeredHdrParams, LayeredParams, MedianAnchorParams,
    ResolvedCurve, StretchAnalysis, StretchConfig, StretchModel, StretchParams,
};

/// A frame with at most this many pixels (30 megapixels) is reduced to half
/// its width and height; a larger one to a quarter.
pub const HALF_SIZE_UP_TO_PIXELS: usize = 30_000_000;
/// Reduction in width and height of a frame up to that size: half.
pub const SMALL_FRAME_FACTOR: usize = 2;
/// Reduction in width and height of a larger frame: a quarter.
pub const LARGE_FRAME_FACTOR: usize = 4;

/// Samples the data-driven models look at to resolve their levels.
const MAX_ANALYSIS_SAMPLES: usize = 200_000;
/// Where the background median lands, as N.I.N.A.'s auto stretch does.
const TARGET_MEDIAN: f64 = 0.2;
/// Black point in robust sigmas from the median, as N.I.N.A.'s auto stretch.
const SHADOWS_CLIP_SIGMA: f64 = -2.8;
/// Percentiles that bound the range of the linear and asinh stretches, and the
/// asinh strength, as `seiza`'s own linear preview uses.
const BLACK_PERCENTILE: f64 = 0.01;
const WHITE_PERCENTILE: f64 = 0.995;
const ASINH_STRENGTH: f64 = 10.0;
/// Sigma of normally distributed data from its median absolute deviation.
const NORMAL_MAD_SCALE: f64 = 1.4826;
/// Iterations that narrow the GHS stretch factor down to the target.
const GHS_SEARCH_STEPS: usize = 40;
const GHS_MAX_STRETCH_FACTOR: f64 = 20.0;

/// A stretch the user can ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StretchMethod {
    Identity,
    Linear,
    Asinh,
    PercentileAsinh,
    Mtf,
    Ht,
    Ghs,
    AutoMtf,
    Nina,
    MedianAnchor,
    Layered,
    LayeredHdr,
}

impl StretchMethod {
    pub const ALL: [StretchMethod; 12] = [
        Self::Identity,
        Self::Linear,
        Self::Asinh,
        Self::PercentileAsinh,
        Self::Mtf,
        Self::Ht,
        Self::Ghs,
        Self::AutoMtf,
        Self::Nina,
        Self::MedianAnchor,
        Self::Layered,
        Self::LayeredHdr,
    ];

    /// The name used on the command line and in file names.
    pub fn name(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Linear => "linear",
            Self::Asinh => "asinh",
            Self::PercentileAsinh => "percentile-asinh",
            Self::Mtf => "mtf",
            Self::Ht => "ht",
            Self::Ghs => "ghs",
            Self::AutoMtf => "auto-mtf",
            Self::Nina => "nina",
            Self::MedianAnchor => "median-anchor",
            Self::Layered => "layered",
            Self::LayeredHdr => "layered-hdr",
        }
    }

    fn help(self) -> &'static str {
        match self {
            Self::Identity => "no stretch: the linear samples, clamped",
            Self::Linear => "linear, 1st to 99.5th percentile to black and white",
            Self::Asinh => "asinh, on the same range as linear",
            Self::PercentileAsinh => "asinh on percentiles, as seiza's own preview",
            Self::Mtf => "midtones transfer, levels derived from the image (N.I.N.A. style)",
            Self::Ht => "PixInsight histogram transformation, levels derived from the image",
            Self::Ghs => "generalized hyperbolic stretch, symmetry point at the background",
            Self::AutoMtf => "auto midtones transfer from median and MAD (N.I.N.A. auto stretch)",
            Self::Nina => "N.I.N.A. auto stretch from the exact histogram",
            Self::MedianAnchor => "background median placed on a target, closed form",
            Self::Layered => "luminance stretch that treats large and fine structure apart",
            Self::LayeredHdr => "layered stretch with HDR headroom, clipped to SDR",
        }
    }
}

/// What `--stretch` selects: one method, or every method for comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StretchSelection {
    All,
    One(StretchMethod),
}

const SELECTIONS: [StretchSelection; 13] = [
    StretchSelection::All,
    StretchSelection::One(StretchMethod::Identity),
    StretchSelection::One(StretchMethod::Linear),
    StretchSelection::One(StretchMethod::Asinh),
    StretchSelection::One(StretchMethod::PercentileAsinh),
    StretchSelection::One(StretchMethod::Mtf),
    StretchSelection::One(StretchMethod::Ht),
    StretchSelection::One(StretchMethod::Ghs),
    StretchSelection::One(StretchMethod::AutoMtf),
    StretchSelection::One(StretchMethod::Nina),
    StretchSelection::One(StretchMethod::MedianAnchor),
    StretchSelection::One(StretchMethod::Layered),
    StretchSelection::One(StretchMethod::LayeredHdr),
];

impl StretchSelection {
    /// The methods this selection runs, in a fixed order.
    pub fn methods(self) -> Vec<StretchMethod> {
        match self {
            Self::All => StretchMethod::ALL.to_vec(),
            Self::One(method) => vec![method],
        }
    }
}

impl ValueEnum for StretchSelection {
    fn value_variants<'a>() -> &'a [Self] {
        &SELECTIONS
    }

    fn to_possible_value(&self) -> Option<PossibleValue> {
        Some(match self {
            Self::All => PossibleValue::new("all")
                .help("every method, one jpg each, with the method in the file name"),
            Self::One(method) => PossibleValue::new(method.name()).help(method.help()),
        })
    }
}

/// A linear image reduced for preview, as samples in `[0, 1]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Preview {
    pub samples: Vec<f32>,
    pub width: usize,
    pub height: usize,
}

/// How much a frame is reduced for its preview, in width and height: 2 (half)
/// for a frame of up to 30 megapixels, 4 (a quarter) for a larger one.
pub fn reduction_factor(width: usize, height: usize) -> usize {
    if width.saturating_mul(height) <= HALF_SIZE_UP_TO_PIXELS {
        SMALL_FRAME_FACTOR
    } else {
        LARGE_FRAME_FACTOR
    }
}

/// Bins 16-bit samples down by `factor` in width and height (1 keeps the size).
///
/// Whole `factor` by `factor` blocks are averaged and a partial block at the
/// right or bottom edge is dropped. Averaging before the stretch removes much
/// of the noise the stretch would otherwise amplify. Samples are scaled to
/// `[0, 1]` by 65535.
pub fn bin_to_preview(
    samples: &[u16],
    width: usize,
    height: usize,
    factor: usize,
) -> Result<Preview> {
    if width == 0 || height == 0 || samples.len() != width * height {
        bail!(
            "the {} samples do not fill {width} by {height} pixels",
            samples.len()
        );
    }
    let factor = factor.max(1);
    if factor == 1 {
        return Ok(Preview {
            samples: samples
                .iter()
                .map(|&sample| f32::from(sample) / f32::from(u16::MAX))
                .collect(),
            width,
            height,
        });
    }
    let (out_width, out_height) = ((width / factor).max(1), (height / factor).max(1));
    let (block_width, block_height) = (factor.min(width), factor.min(height));
    let divisor = (block_width * block_height) as f32 * f32::from(u16::MAX);
    let mut out = Vec::with_capacity(out_width * out_height);
    let mut sums = vec![0u32; out_width];
    for out_y in 0..out_height {
        sums.fill(0);
        for row in 0..block_height {
            let start = (out_y * block_height + row) * width;
            for (out_x, sum) in sums.iter_mut().enumerate() {
                let block = &samples[start + out_x * block_width..][..block_width];
                *sum += block.iter().map(|&s| u32::from(s)).sum::<u32>();
            }
        }
        out.extend(sums.iter().map(|&sum| sum as f32 / divisor));
    }
    Ok(Preview {
        samples: out,
        width: out_width,
        height: out_height,
    })
}

/// Levels read from the image that the explicit stretches need.
///
/// `median` and `noise` come from the robust statistics (noise is the MAD
/// scaled to a standard deviation); `black` and `white` are the 1st and 99.5th
/// percentiles. Explicit stretches (linear, asinh, mtf, ht, ghs) take their
/// parameters from these, so each gets a sensible result without the user
/// typing numbers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Levels {
    pub median: f64,
    pub noise: f64,
    pub black: f64,
    pub white: f64,
}

pub fn levels(samples: &[f32]) -> Result<Levels> {
    let statistics = StretchAnalysis::analyze(samples, 1, MAX_ANALYSIS_SAMPLES)
        .context("analyzing the image")?
        .linked_statistics();
    let plan = StretchConfig::percentile_asinh(
        BLACK_PERCENTILE,
        WHITE_PERCENTILE,
        ASINH_STRENGTH,
        MAX_ANALYSIS_SAMPLES,
    )
    .resolve_for(samples, 1)
    .context("finding the percentiles of the image")?;
    let Some(&ResolvedCurve::Asinh { black, white, .. }) = plan.curves().first() else {
        bail!("the percentile stretch did not resolve to a range");
    };
    Ok(Levels {
        median: statistics.median,
        noise: statistics.mad * NORMAL_MAD_SCALE,
        black: f64::from(black),
        white: f64::from(white),
    })
}

/// The shadows, midtone and highlights of N.I.N.A.'s auto stretch for these
/// levels, written out so the explicit MTF reproduces `AutoMtf` exactly.
/// `None` when the background has no measurable noise.
fn nina_levels(levels: &Levels) -> Option<(f64, f64, f64)> {
    let noise = levels.noise as f32;
    if noise <= f32::EPSILON {
        return None;
    }
    let median = levels.median as f32;
    let clip = SHADOWS_CLIP_SIGMA as f32;
    Some(if median > 0.5 {
        let highlights = median - clip * noise;
        let midtone =
            midtones_transfer_function(TARGET_MEDIAN, f64::from(1.0 - (highlights - median)));
        (0.0, midtone, f64::from(highlights))
    } else {
        let shadows = (median + clip * noise).max(0.0);
        let midtone = midtones_transfer_function(TARGET_MEDIAN, f64::from(median - shadows));
        (f64::from(shadows), midtone, 1.0)
    })
}

/// Histogram transformation levels: the clip points of the auto stretch, with
/// the midtone that puts the median on the target after the rescale.
fn ht_levels(levels: &Levels) -> Option<(f64, f64, f64)> {
    let (shadows, _, highlights) = nina_levels(levels)?;
    let rescaled_median = (levels.median - shadows) / (highlights - shadows);
    Some((
        shadows,
        midtones_transfer_function(TARGET_MEDIAN, rescaled_median),
        highlights,
    ))
}

fn config(model: StretchModel) -> StretchConfig {
    StretchConfig {
        model,
        color_strategy: ColorStrategy::Linked,
        max_analysis_samples: MAX_ANALYSIS_SAMPLES,
    }
}

/// The value a GHS curve gives the background median.
fn ghs_at_median(params: GhsParams, median: f64) -> Result<f64> {
    let plan = config(StretchModel::Ghs(params)).resolve_explicit(1)?;
    let out = plan.apply_f32(&[median as f32], 1)?;
    Ok(f64::from(out.first().copied().unwrap_or(0.0)))
}

/// A generalized hyperbolic stretch whose symmetry point is the background
/// median and whose strength is the weakest that brings the median to the
/// target, found by bisection (the curve rises with the stretch factor).
fn ghs_model(levels: &Levels) -> Result<StretchModel> {
    let black = nina_levels(levels).map_or(0.0, |(shadows, _, _)| shadows);
    let white = 1.0;
    let symmetry_point = ((levels.median - black) / (white - black)).clamp(0.0, 1.0);
    let with = |stretch_factor: f64| GhsParams {
        stretch_factor,
        local_intensity: 0.0,
        symmetry_point,
        protect_shadows: 0.0,
        protect_highlights: 1.0,
        black,
        white,
        headroom_start: None,
        headroom_strength: 1.0,
    };
    let (mut low, mut high) = (0.0, GHS_MAX_STRETCH_FACTOR);
    if ghs_at_median(with(high), levels.median)? >= TARGET_MEDIAN {
        for _ in 0..GHS_SEARCH_STEPS {
            let middle = (low + high) / 2.0;
            if ghs_at_median(with(middle), levels.median)? < TARGET_MEDIAN {
                low = middle;
            } else {
                high = middle;
            }
        }
    }
    Ok(StretchModel::Ghs(with(high)))
}

/// The model for `method`, with every level it needs taken from `preview`.
/// `None` for [`StretchMethod::Nina`], which is not a `StretchModel`.
pub fn model_for(method: StretchMethod, preview: &Preview) -> Result<Option<StretchModel>> {
    let model = match method {
        StretchMethod::Nina => return Ok(None),
        StretchMethod::Identity => StretchModel::Identity,
        StretchMethod::PercentileAsinh => StretchModel::PercentileAsinh {
            black_percentile: BLACK_PERCENTILE,
            white_percentile: WHITE_PERCENTILE,
            strength: ASINH_STRENGTH,
        },
        StretchMethod::AutoMtf => StretchModel::AutoMtf(StretchParams {
            target_median: TARGET_MEDIAN,
            shadows_clip: SHADOWS_CLIP_SIGMA,
        }),
        StretchMethod::MedianAnchor => StretchModel::MedianAnchor(MedianAnchorParams::default()),
        StretchMethod::Layered => StretchModel::Layered(LayeredParams::default()),
        StretchMethod::LayeredHdr => StretchModel::LayeredHdr(LayeredHdrParams::default()),
        StretchMethod::Linear
        | StretchMethod::Asinh
        | StretchMethod::Mtf
        | StretchMethod::Ht
        | StretchMethod::Ghs => {
            let levels = levels(&preview.samples)?;
            match method {
                StretchMethod::Linear => StretchModel::Linear {
                    black: levels.black,
                    white: levels.white,
                },
                StretchMethod::Asinh => StretchModel::Asinh {
                    black: levels.black,
                    white: levels.white,
                    strength: ASINH_STRENGTH,
                },
                StretchMethod::Mtf => match nina_levels(&levels) {
                    Some((shadows, midtone, highlights)) => StretchModel::Mtf {
                        shadows,
                        midtone,
                        highlights,
                    },
                    None => StretchModel::Identity,
                },
                StretchMethod::Ht => match ht_levels(&levels) {
                    Some((shadows, midtone, highlights)) => StretchModel::Ht {
                        shadows,
                        midtone,
                        highlights,
                    },
                    None => StretchModel::Identity,
                },
                _ => ghs_model(&levels)?,
            }
        }
    };
    Ok(Some(model))
}

/// N.I.N.A.'s auto stretch from the exact 16-bit histogram of the binned
/// samples.
fn nina_stretch(preview: &Preview) -> Vec<u8> {
    let samples: Vec<u16> = preview
        .samples
        .iter()
        .map(|&s| (s.clamp(0.0, 1.0) * f32::from(u16::MAX)).round() as u16)
        .collect();
    let statistics = statistics_u16(&samples);
    stretch_u16_to_u8(&samples, &statistics, &StretchParams::default())
}

/// Stretches `preview` with `method` into 8-bit gray, one byte per pixel.
pub fn render(method: StretchMethod, preview: &Preview) -> Result<Vec<u8>> {
    let pixels = match model_for(method, preview)
        .with_context(|| format!("preparing the {} stretch", method.name()))?
    {
        None => nina_stretch(preview),
        Some(model) => {
            let plan = config(model)
                .resolve_for(&preview.samples, 1)
                .with_context(|| format!("resolving the {} stretch", method.name()))?;
            plan.apply_u8_image(
                &preview.samples,
                ImageShape::new(preview.width, preview.height, 1),
            )
            .with_context(|| format!("applying the {} stretch", method.name()))?
        }
    };
    if pixels.len() != preview.width * preview.height {
        bail!(
            "the {} stretch returned {} pixels for a {} by {} image",
            method.name(),
            pixels.len(),
            preview.width,
            preview.height
        );
    }
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic sky: noisy dark background with a gradient, a faint nebula
    /// blob and a few bright stars, as 16-bit linear samples.
    fn synthetic_sky(width: usize, height: usize) -> Vec<u16> {
        let mut state = 12_345u32;
        let mut noise = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) as f32 / 65_536.0 - 0.5
        };
        (0..width * height)
            .map(|index| {
                let (x, y) = ((index % width) as f32, (index / width) as f32);
                let mut value = 600.0 + 40.0 * y / height as f32 + 60.0 * noise();
                let (dx, dy) = (x - width as f32 * 0.6, y - height as f32 * 0.4);
                value += 900.0 * (-(dx * dx + dy * dy) / (2.0 * 40.0 * 40.0)).exp();
                for (sx, sy, peak) in [
                    (0.2, 0.3, 60_000.0),
                    (0.7, 0.8, 30_000.0),
                    (0.4, 0.6, 9_000.0),
                ] {
                    let (dx, dy) = (x - width as f32 * sx, y - height as f32 * sy);
                    value += peak * (-(dx * dx + dy * dy) / (2.0 * 2.5 * 2.5)).exp();
                }
                value.clamp(0.0, 65_535.0) as u16
            })
            .collect()
    }

    fn sky_preview() -> Preview {
        let (width, height) = (320, 240);
        bin_to_preview(&synthetic_sky(width, height), width, height, 1).unwrap()
    }

    fn median_of(pixels: &[u8]) -> u8 {
        let mut sorted = pixels.to_vec();
        sorted.sort_unstable();
        sorted[sorted.len() / 2]
    }

    #[test]
    fn binning_averages_blocks_and_drops_the_partial_edge() {
        // 5 by 3 binned by 2: a 2 by 1 result.
        let samples: Vec<u16> = vec![
            0, 100, 200, 300, 999, //
            100, 200, 300, 400, 999, //
            7, 7, 7, 7, 7,
        ];
        let preview = bin_to_preview(&samples, 5, 3, 2).unwrap();
        assert_eq!((preview.width, preview.height), (2, 1));
        let scale = f32::from(u16::MAX);
        assert!((preview.samples[0] * scale - 100.0).abs() < 0.01);
        assert!((preview.samples[1] * scale - 300.0).abs() < 0.01);
    }

    #[test]
    fn factor_one_keeps_every_pixel() {
        let samples: Vec<u16> = (0..12).collect();
        let preview = bin_to_preview(&samples, 4, 3, 1).unwrap();
        assert_eq!((preview.width, preview.height), (4, 3));
        assert!((preview.samples[11] * f32::from(u16::MAX) - 11.0).abs() < 0.01);
        assert!((preview.samples[0]).abs() < f32::EPSILON);
    }

    #[test]
    fn frames_up_to_thirty_megapixels_are_halved_and_larger_ones_quartered() {
        // The two test cameras: 25.9 MP and 102 MP.
        assert_eq!(reduction_factor(6_224, 4_168), 2);
        assert_eq!(reduction_factor(11_664, 8_750), 4);
        // The limit itself belongs to the smaller class.
        assert_eq!(reduction_factor(30_000_000, 1), 2);
        assert_eq!(reduction_factor(30_000_001, 1), 4);
        assert_eq!(reduction_factor(5_477, 5_477), 2);
        assert_eq!(reduction_factor(5_478, 5_477), 4);
        assert_eq!(reduction_factor(100, 100), 2);
    }

    #[test]
    fn the_test_frames_get_half_and_quarter_the_width_and_height() {
        let (width, height) = (6_224, 4_168);
        let half = bin_to_preview(
            &vec![1000u16; width * height],
            width,
            height,
            reduction_factor(width, height),
        )
        .unwrap();
        assert_eq!((half.width, half.height), (3_112, 2_084));
        let (width, height) = (11_664, 8_750);
        let quarter = bin_to_preview(
            &vec![1000u16; width * height],
            width,
            height,
            reduction_factor(width, height),
        )
        .unwrap();
        // 8750 / 4 is 2187.5: the odd last rows are dropped.
        assert_eq!((quarter.width, quarter.height), (2_916, 2_187));
    }

    #[test]
    fn binning_rejects_a_wrong_sample_count() {
        assert!(bin_to_preview(&[1, 2, 3], 2, 2, 100).is_err());
        assert!(bin_to_preview(&[], 0, 0, 100).is_err());
    }

    #[test]
    fn every_method_is_offered_once_with_a_unique_name() {
        let names: std::collections::BTreeSet<_> =
            StretchMethod::ALL.iter().map(|m| m.name()).collect();
        assert_eq!(names.len(), StretchMethod::ALL.len());
        assert_eq!(SELECTIONS.len(), StretchMethod::ALL.len() + 1);
        for method in StretchMethod::ALL {
            assert!(
                SELECTIONS.contains(&StretchSelection::One(method)),
                "{}",
                method.name()
            );
        }
        assert_eq!(StretchSelection::All.methods(), StretchMethod::ALL.to_vec());
        assert_eq!(
            StretchSelection::One(StretchMethod::Ghs).methods(),
            vec![StretchMethod::Ghs]
        );
    }

    #[test]
    fn every_method_renders_a_full_size_non_flat_image() {
        let preview = sky_preview();
        for method in StretchMethod::ALL {
            let pixels =
                render(method, &preview).unwrap_or_else(|err| panic!("{}: {err:#}", method.name()));
            assert_eq!(
                pixels.len(),
                preview.width * preview.height,
                "{}",
                method.name()
            );
            let (min, max) = (pixels.iter().min().unwrap(), pixels.iter().max().unwrap());
            assert!(max > min, "{} is flat", method.name());
        }
    }

    #[test]
    fn stars_reach_white_and_the_background_stays_dark_in_the_auto_stretch() {
        let preview = sky_preview();
        let pixels = render(StretchMethod::AutoMtf, &preview).unwrap();
        assert_eq!(*pixels.iter().max().unwrap(), 255);
        // The background median is put near 0.2 of the range (51).
        let median = median_of(&pixels);
        assert!((45..=60).contains(&median), "median {median}");
    }

    #[test]
    fn derived_mtf_equals_the_auto_stretch() {
        let preview = sky_preview();
        assert_eq!(
            render(StretchMethod::Mtf, &preview).unwrap(),
            render(StretchMethod::AutoMtf, &preview).unwrap()
        );
    }

    #[test]
    fn derived_ht_and_ghs_put_the_background_on_the_target() {
        let preview = sky_preview();
        for method in [StretchMethod::Ht, StretchMethod::Ghs] {
            let median = median_of(&render(method, &preview).unwrap());
            assert!(
                (46..=57).contains(&median),
                "{} median {median}",
                method.name()
            );
        }
    }

    #[test]
    fn derived_linear_and_asinh_use_the_percentile_range() {
        let preview = sky_preview();
        let levels = levels(&preview.samples).unwrap();
        assert!(levels.black < levels.median && levels.median < levels.white);
        let linear = render(StretchMethod::Linear, &preview).unwrap();
        assert!(linear.iter().filter(|&&p| p == 0).count() >= preview.samples.len() / 200);
        assert_eq!(*linear.iter().max().unwrap(), 255);
        // The asinh curve lifts the faint parts the linear one leaves dark.
        let asinh = render(StretchMethod::Asinh, &preview).unwrap();
        assert!(median_of(&asinh) > median_of(&linear));
    }

    #[test]
    fn identity_only_clamps() {
        let preview = Preview {
            samples: vec![0.0, 0.5, 1.0, 2.0],
            width: 2,
            height: 2,
        };
        assert_eq!(
            render(StretchMethod::Identity, &preview).unwrap(),
            [0, 128, 255, 255]
        );
    }

    #[test]
    fn a_flat_image_does_not_panic() {
        let preview = Preview {
            samples: vec![0.1; 64 * 64],
            width: 64,
            height: 64,
        };
        for method in StretchMethod::ALL {
            // Either a picture or an error that names the method.
            if let Err(err) = render(method, &preview) {
                assert!(format!("{err:#}").contains(method.name()), "{err:#}");
            }
        }
    }
}
