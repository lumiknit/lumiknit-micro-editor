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
