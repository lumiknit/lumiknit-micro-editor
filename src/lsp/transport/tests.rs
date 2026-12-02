use super::*;
use serde_json::json;

#[test]
fn reads_consecutive_frames_using_utf8_byte_lengths() {
    let first = json!({ "jsonrpc": "2.0", "id": 1, "result": "한😀" });
    let second = json!({ "jsonrpc": "2.0", "method": "exit" });
    let mut frames = Vec::new();
    write_message(&mut frames, &first).unwrap();
    write_message(&mut frames, &second).unwrap();
    let mut input = frames.as_slice();
    assert_eq!(read_message(&mut input).unwrap(), first);
    assert_eq!(read_message(&mut input).unwrap(), second);
    assert!(input.is_empty());
}
