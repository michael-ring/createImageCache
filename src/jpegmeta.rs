//! The text that rides inside a jpg.
//!
//! JPEG has one marker for free text, the comment (COM, `FF FE`). The tool puts
//! the JSON that describes the image there, so the jpg carries its own metadata
//! wherever it is copied.

use anyhow::{bail, Result};

const MARKER_PREFIX: u8 = 0xFF;
const SOI: [u8; 2] = [MARKER_PREFIX, 0xD8];
const COM: u8 = 0xFE;
const SOS: u8 = 0xDA;
const EOI: u8 = 0xD9;
const APP_FIRST: u8 = 0xE0;
const APP_LAST: u8 = 0xEF;
/// A segment's length field is 16 bits and counts itself.
const LENGTH_FIELD_BYTES: usize = 2;
pub const MAX_COMMENT_BYTES: usize = u16::MAX as usize - LENGTH_FIELD_BYTES;

/// Length of the segment that starts at `at` (its marker), or `None` when the
/// bytes end inside it.
fn segment_end(jpeg: &[u8], at: usize) -> Option<usize> {
    let length = u16::from_be_bytes([*jpeg.get(at + 2)?, *jpeg.get(at + 3)?]) as usize;
    let end = at + 2 + length;
    (length >= LENGTH_FIELD_BYTES && end <= jpeg.len()).then_some(end)
}

/// `jpeg` with `text` added as a comment segment.
///
/// The segment goes after the application segments that follow the start of
/// image (JFIF, and an ICC profile if there is one), so JFIF stays where its
/// specification wants it and the comment comes before the image tables.
pub fn insert_comment(jpeg: &[u8], text: &str) -> Result<Vec<u8>> {
    if !jpeg.starts_with(&SOI) {
        bail!("not a JPEG: it does not start with the start-of-image marker");
    }
    let payload = text.as_bytes();
    if payload.len() > MAX_COMMENT_BYTES {
        bail!(
            "the metadata is {} bytes, but a JPEG comment holds at most {MAX_COMMENT_BYTES}",
            payload.len()
        );
    }
    let mut at = SOI.len();
    while jpeg.get(at) == Some(&MARKER_PREFIX)
        && jpeg
            .get(at + 1)
            .is_some_and(|m| (APP_FIRST..=APP_LAST).contains(m))
    {
        let Some(end) = segment_end(jpeg, at) else {
            bail!("the JPEG ends inside an application segment");
        };
        at = end;
    }
    let mut out = Vec::with_capacity(jpeg.len() + payload.len() + 4);
    out.extend_from_slice(&jpeg[..at]);
    out.extend_from_slice(&[MARKER_PREFIX, COM]);
    out.extend_from_slice(&((payload.len() + LENGTH_FIELD_BYTES) as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(&jpeg[at..]);
    Ok(out)
}

/// `jpeg` with the metadata comment replaced by `text`.
///
/// The metadata comment is a comment segment whose text is a JSON object, which
/// is how [`insert_comment`] is used. Other comments are kept. The image data
/// is copied byte for byte, so a jpg can get new metadata without being
/// encoded again.
pub fn replace_comment(jpeg: &[u8], text: &str) -> Result<Vec<u8>> {
    if !jpeg.starts_with(&SOI) {
        bail!("not a JPEG: it does not start with the start-of-image marker");
    }
    let mut kept = SOI.to_vec();
    let mut at = SOI.len();
    while jpeg.get(at) == Some(&MARKER_PREFIX) {
        let Some(&marker) = jpeg.get(at + 1) else {
            break;
        };
        if marker == SOS || marker == EOI {
            break;
        }
        let Some(end) = segment_end(jpeg, at) else {
            bail!("the JPEG ends inside a segment");
        };
        let is_metadata =
            marker == COM && jpeg[at + 4..end].trim_ascii_start().first() == Some(&b'{');
        if !is_metadata {
            kept.extend_from_slice(&jpeg[at..end]);
        }
        at = end;
    }
    kept.extend_from_slice(&jpeg[at..]);
    insert_comment(&kept, text)
}

/// The comment segments of `jpeg`, in file order. Reading stops at the image
/// data, where no more headers follow.
pub fn read_comments(jpeg: &[u8]) -> Result<Vec<String>> {
    if !jpeg.starts_with(&SOI) {
        bail!("not a JPEG: it does not start with the start-of-image marker");
    }
    let mut comments = Vec::new();
    let mut at = SOI.len();
    while jpeg.get(at) == Some(&MARKER_PREFIX) {
        let Some(&marker) = jpeg.get(at + 1) else {
            break;
        };
        if marker == SOS || marker == EOI {
            break;
        }
        let Some(end) = segment_end(jpeg, at) else {
            bail!("the JPEG ends inside a segment");
        };
        if marker == COM {
            comments.push(String::from_utf8_lossy(&jpeg[at + 4..end]).into_owned());
        }
        at = end;
    }
    Ok(comments)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SOI, a JFIF-like APP0 of 16 bytes, a table segment, SOS, data, EOI.
    fn sample_jpeg() -> Vec<u8> {
        let mut jpeg = vec![0xFF, 0xD8];
        jpeg.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x10]);
        jpeg.extend_from_slice(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        jpeg.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x04, 0x01, 0x02]);
        jpeg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x03, 0x00, 0xAA, 0xBB, 0xFF, 0xD9]);
        jpeg
    }

    #[test]
    fn the_comment_goes_after_the_application_segments() {
        let jpeg = sample_jpeg();
        let out = insert_comment(&jpeg, "{\"a\":1}").unwrap();
        // SOI (2 bytes) and APP0 (marker 2 + length 16) stay first, then
        // FF FE with the length 7 + 2.
        assert_eq!(&out[..20], &jpeg[..20]);
        assert_eq!(&out[20..24], &[0xFF, 0xFE, 0x00, 0x09]);
        assert_eq!(&out[24..31], b"{\"a\":1}");
        assert_eq!(&out[31..], &jpeg[20..]);
        assert_eq!(out.len(), jpeg.len() + 4 + 7);
    }

    #[test]
    fn the_comment_reads_back_including_non_ascii_text() {
        let text = "{\"Object\":\"NGC 2467 \u{2013} \u{b0}C\",\"quote\":\"a\\\"b\"}";
        let out = insert_comment(&sample_jpeg(), text).unwrap();
        assert_eq!(read_comments(&out).unwrap(), [text]);
        assert!(read_comments(&sample_jpeg()).unwrap().is_empty());
    }

    #[test]
    fn replacing_swaps_the_json_comment_and_keeps_everything_else() {
        let plain = sample_jpeg();
        let with_other = insert_comment(&plain, "made by hand").unwrap();
        let tagged = insert_comment(&with_other, "{\"old\":1}").unwrap();
        let replaced = replace_comment(&tagged, "{\"new\":2}").unwrap();
        let comments = read_comments(&replaced).unwrap();
        assert_eq!(comments.len(), 2);
        assert!(comments.contains(&"made by hand".to_string()));
        assert!(comments.contains(&"{\"new\":2}".to_string()));
        // The image data after the headers is untouched.
        assert_eq!(&replaced[replaced.len() - 9..], &plain[plain.len() - 9..]);
    }

    #[test]
    fn replacing_on_a_jpeg_without_metadata_adds_it() {
        let replaced = replace_comment(&sample_jpeg(), "{\"a\":1}").unwrap();
        assert_eq!(read_comments(&replaced).unwrap(), ["{\"a\":1}"]);
        assert!(replace_comment(b"not a jpeg", "{}").is_err());
    }

    #[test]
    fn a_jpeg_without_application_segments_gets_the_comment_first() {
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x02, 0xFF, 0xD9];
        let out = insert_comment(&jpeg, "x").unwrap();
        assert_eq!(&out[..6], &[0xFF, 0xD8, 0xFF, 0xFE, 0x00, 0x03]);
        assert_eq!(read_comments(&out).unwrap(), ["x"]);
    }

    #[test]
    fn the_largest_comment_fits_and_one_more_byte_does_not() {
        let jpeg = sample_jpeg();
        let biggest = "x".repeat(MAX_COMMENT_BYTES);
        let out = insert_comment(&jpeg, &biggest).unwrap();
        assert_eq!(read_comments(&out).unwrap()[0].len(), MAX_COMMENT_BYTES);
        let err = insert_comment(&jpeg, &format!("{biggest}x")).unwrap_err();
        assert!(err.to_string().contains("at most 65533"), "{err}");
    }

    #[test]
    fn data_that_is_not_a_jpeg_or_is_cut_short_is_an_error() {
        assert!(insert_comment(b"GIF89a", "x").is_err());
        assert!(read_comments(b"").is_err());
        let truncated = &sample_jpeg()[..10];
        assert!(insert_comment(truncated, "x").is_err());
        assert!(read_comments(truncated).is_err());
    }
}
