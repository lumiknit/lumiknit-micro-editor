//! Text encodings a buffer can be read and saved in. UTF-8 is the default. Other encodings
//! are only used when the user picks one; nothing is detected automatically.

use encoding_rs::{
    BIG5, EUC_KR, Encoding, GB18030, GBK, KOI8_R, SHIFT_JIS, UTF_8, UTF_16BE, UTF_16LE,
    WINDOWS_1252,
};

/// An encoding and whether the text carries a byte order mark (BOM).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextEncoding {
    pub codec: &'static Encoding,
    pub bom: bool,
}

impl TextEncoding {
    pub fn utf8() -> Self {
        Self {
            codec: UTF_8,
            bom: false,
        }
    }

    pub fn is_utf8(self) -> bool {
        is_utf8(self.codec)
    }

    /// Name shown in the status bar, such as `EUC-KR` or `UTF-16LE BOM`.
    pub fn name(self) -> String {
        if self.bom {
            format!("{} BOM", self.codec.name())
        } else {
            self.codec.name().to_owned()
        }
    }
}

/// The encodings offered by the pickers, with the names shown for them.
///
/// encoding_rs maps ISO-8859-1 to windows-1252 (the WHATWG rule), so that row decodes as
/// windows-1252. The EUC-KR codec is CP949 (a superset), as WHATWG defines it.
pub fn choices() -> [(&'static str, TextEncoding); 12] {
    [
        ("UTF-8", TextEncoding::utf8()),
        (
            "UTF-8 with BOM",
            TextEncoding {
                codec: UTF_8,
                bom: true,
            },
        ),
        ("UTF-16LE", plain(UTF_16LE)),
        ("UTF-16BE", plain(UTF_16BE)),
        ("EUC-KR (CP949)", plain(EUC_KR)),
        ("Shift_JIS", plain(SHIFT_JIS)),
        ("GBK", plain(GBK)),
        ("GB18030", plain(GB18030)),
        ("Big5", plain(BIG5)),
        ("ISO-8859-1 (decoded as windows-1252)", plain(WINDOWS_1252)),
        ("Windows-1252", plain(WINDOWS_1252)),
        ("KOI8-R", plain(KOI8_R)),
    ]
}

fn plain(codec: &'static Encoding) -> TextEncoding {
    TextEncoding { codec, bom: false }
}

pub fn is_utf8(codec: &Encoding) -> bool {
    std::ptr::eq(codec, UTF_8)
}

pub fn is_utf16(codec: &Encoding) -> bool {
    std::ptr::eq(codec, UTF_16LE) || std::ptr::eq(codec, UTF_16BE)
}

/// Whether `head` starts with a UTF-16 byte order mark. UTF-16 text has NUL bytes, so such a
/// file is not binary.
pub fn has_utf16_bom(head: &[u8]) -> bool {
    head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF])
}

/// The byte order mark of `codec`, or nothing when it has none.
fn bom_bytes(codec: &Encoding) -> &'static [u8] {
    if is_utf8(codec) {
        &[0xEF, 0xBB, 0xBF]
    } else if std::ptr::eq(codec, UTF_16LE) {
        &[0xFF, 0xFE]
    } else if std::ptr::eq(codec, UTF_16BE) {
        &[0xFE, 0xFF]
    } else {
        &[]
    }
}

/// Decodes `bytes` as `codec`, without replacing invalid sequences. A byte order mark of the
/// codec is removed and reported in `bom`. `None` when the bytes are not valid.
pub fn decode(bytes: &[u8], codec: &'static Encoding) -> Option<(String, TextEncoding)> {
    let mark = bom_bytes(codec);
    let bom = !mark.is_empty() && bytes.starts_with(mark);
    let body = if bom { &bytes[mark.len()..] } else { bytes };
    let text = codec.decode_without_bom_handling_and_without_replacement(body)?;
    Some((text.into_owned(), TextEncoding { codec, bom }))
}

/// Encodes `text`, with its byte order mark first when `encoding.bom` is set. `None` when a
/// character has no form in the encoding. Nothing is replaced silently.
pub fn encode(text: &str, encoding: TextEncoding) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    if encoding.bom {
        out.extend_from_slice(bom_bytes(encoding.codec));
    }
    if is_utf16(encoding.codec) {
        let little = std::ptr::eq(encoding.codec, UTF_16LE);
        for unit in text.encode_utf16() {
            let bytes = if little {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            };
            out.extend_from_slice(&bytes);
        }
        return Some(out);
    }
    // encoding_rs does not encode to UTF-16; it maps that output to UTF-8 instead. Handled above.
    let (bytes, _, had_unmappable) = encoding.codec.encode(text);
    if had_unmappable {
        return None;
    }
    out.extend_from_slice(&bytes);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn euc_kr_round_trips_hangul() {
        let encoding = plain(EUC_KR);
        let bytes = encode("안녕", encoding).unwrap();
        assert_eq!(bytes, [0xBE, 0xC8, 0xB3, 0xE7]);
        assert_eq!(
            decode(&bytes, EUC_KR).unwrap(),
            ("안녕".to_owned(), encoding)
        );
    }

    #[test]
    fn utf16le_keeps_its_bom_on_both_sides() {
        let bytes = [0xFF, 0xFE, b'h', 0, b'i', 0];
        let (text, encoding) = decode(&bytes, UTF_16LE).unwrap();
        assert_eq!(text, "hi");
        assert!(encoding.bom);
        assert_eq!(encode(&text, encoding).unwrap(), bytes);
        assert_eq!(encode("hi", plain(UTF_16BE)).unwrap(), [0, b'h', 0, b'i']);
    }

    #[test]
    fn unmappable_characters_are_an_error_not_a_replacement() {
        assert_eq!(encode("안😀", plain(EUC_KR)), None);
        assert_eq!(encode("é", plain(KOI8_R)), None);
        assert!(encode("é", plain(WINDOWS_1252)).is_some());
    }
}
