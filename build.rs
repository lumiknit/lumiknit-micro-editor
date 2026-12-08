//! Packs the files under `runtime/` into one deflate stream in `OUT_DIR`. Writes
//! `bundled.rs`, the index that `src/bundled.rs` includes: each file's name, offset and length
//! in the inflated stream.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn main() {
    println!("cargo:rerun-if-changed=runtime");
    let root = Path::new("runtime");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let mut files = Vec::new();
    collect(root, root, &mut files);
    files.sort();

    let mut joined = Vec::new();
    let mut index = String::from("pub static INDEX: &[(&str, usize, usize)] = &[\n");
    for (name, path) in &files {
        println!("cargo:rerun-if-changed={}", path.display());
        let data = fs::read(path).expect("read runtime file");
        index.push_str(&format!(
            "    ({name:?}, {}, {}),\n",
            joined.len(),
            data.len()
        ));
        joined.extend_from_slice(&data);
    }
    index.push_str("];\n");

    let packed = miniz_oxide::deflate::compress_to_vec(&joined, 9);
    let packed_path = out.join("runtime.deflate");
    fs::write(&packed_path, packed).expect("write packed runtime");
    index.push_str(&format!(
        "pub static PACKED: &[u8] = include_bytes!({:?});\n",
        packed_path.display().to_string()
    ));
    fs::write(out.join("bundled.rs"), index).expect("write bundled index");
}

/// Collects every file under `dir` as (path relative to `root` with `/`, path).
fn collect(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) {
    for entry in fs::read_dir(dir).expect("read runtime directory") {
        let path = entry.expect("read directory entry").path();
        if path.is_dir() {
            collect(root, &path, files);
        } else {
            let name = path
                .strip_prefix(root)
                .expect("path is under runtime")
                .to_string_lossy()
                .replace('\\', "/");
            files.push((name, path));
        }
    }
}
