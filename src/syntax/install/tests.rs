use super::*;

#[test]
fn legacy_installations_are_skipped_even_when_the_bundle_exists() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::with_root(root.path().to_owned());
    let grammar = root.path().join("test");
    fs::create_dir_all(grammar.join("gen-old")).unwrap();
    fs::write(grammar.join("gen-old").join(WASM), "invalid parser").unwrap();
    fs::write(grammar.join(MANIFEST), LEGACY_MANIFEST).unwrap();

    assert!(store.load("test", None).unwrap().is_none());
    assert_eq!(store.status("test", None), "reinstall required");
}

const LEGACY_MANIFEST: &str = "generation = 'gen-old'\ncommit = 'commit'\nabi = 15\n\
     [source]\ngit = 'repo'\nrev = 'commit'\n";

#[test]
fn failed_loads_are_cached_until_the_store_is_updated() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::with_root(root.path().to_owned());
    let grammar = root.path().join("test");
    fs::create_dir_all(&grammar).unwrap();
    fs::write(grammar.join(MANIFEST), "not = [").unwrap();
    assert!(store.load("test", None).is_err());

    // The manifest is now readable, but the failure is still cached.
    fs::write(grammar.join(MANIFEST), LEGACY_MANIFEST).unwrap();
    assert!(store.load("test", None).is_err());
    assert!(store.clone().load("test", None).is_err());

    // What `update` does after installing.
    store.forget_loads();
    assert!(store.load("test", None).unwrap().is_none());
}

#[test]
fn missing_grammars_are_cached_as_absent() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::with_root(root.path().to_owned());
    assert!(store.load("test", None).unwrap().is_none());
    // A grammar installed later is not seen until the store is updated.
    let grammar = root.path().join("test");
    fs::create_dir_all(&grammar).unwrap();
    fs::write(grammar.join(MANIFEST), "not = [").unwrap();
    assert!(store.load("test", None).unwrap().is_none());
    store.forget_loads();
    assert!(store.load("test", None).is_err());
}

fn sample_source(wasm: Option<&str>, git: &str) -> GrammarSource {
    GrammarSource {
        wasm: wasm.map(str::to_owned),
        wasm_sha256: None,
        scm: None,
        scm_sha256: None,
        git: git.to_owned(),
        rev: if git.is_empty() {
            String::new()
        } else {
            "deadbeef".to_owned()
        },
        subpath: None,
        symbol: None,
        highlights: None,
        query: None,
    }
}

#[test]
fn predict_tools_distinguishes_prebuilt_fallback_and_source_builds() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::with_root(root.path().to_owned());

    let prebuilt_only = sample_source(Some("https://example.com/a.wasm"), "");
    assert_eq!(
        store.predict_tools(&[("a", &prebuilt_only)]),
        PredictedTools {
            git: ToolNeed::Unused,
            tree_sitter: ToolNeed::Unused,
            curl: ToolNeed::Required,
        }
    );

    let prebuilt_with_fallback = sample_source(
        Some("https://example.com/b.wasm"),
        "https://example.com/b.git",
    );
    assert_eq!(
        store.predict_tools(&[("b", &prebuilt_with_fallback)]),
        PredictedTools {
            git: ToolNeed::Fallback,
            tree_sitter: ToolNeed::Fallback,
            curl: ToolNeed::Required,
        }
    );

    let from_git = sample_source(None, "https://example.com/c.git");
    assert_eq!(
        store.predict_tools(&[("c", &from_git)]),
        PredictedTools {
            git: ToolNeed::Required,
            tree_sitter: ToolNeed::Required,
            curl: ToolNeed::Unused,
        }
    );
}

#[test]
fn sha256_matches_nist_vectors_and_verifies_files() {
    let empty = Sha256::new();
    assert_eq!(
        empty.finish_hex(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );

    let mut abc = Sha256::new();
    abc.update(b"abc");
    assert_eq!(
        abc.finish_hex(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    let mut multi_block = Sha256::new();
    multi_block.update(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
    assert_eq!(
        multi_block.finish_hex(),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sample.bin");
    fs::write(&file, b"abc").unwrap();
    verify_sha256(
        &file,
        "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD",
        "sample.bin",
    )
    .unwrap();
    assert!(
        verify_sha256(
            &file,
            "0000000000000000000000000000000000000000000000000000000000000000",
            "sample.bin",
        )
        .is_err()
    );
}

#[test]
fn download_rejects_non_https_urls() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("parser.wasm");
    let err = download("http://example.com/parser.wasm", &out, 1024, None, None).unwrap_err();
    assert!(err.contains("must use HTTPS"));
}
