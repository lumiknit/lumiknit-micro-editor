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
