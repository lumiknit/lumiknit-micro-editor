use super::*;

#[test]
fn home_prefers_lu_home_then_home_then_user_profile() {
    let os = |text: &str| Some(OsString::from(text));
    assert_eq!(
        resolve_home(os("/custom"), os("/h"), os("/p")),
        Ok(PathBuf::from("/custom"))
    );
    assert_eq!(
        resolve_home(None, os("/h"), os("/p")),
        Ok(PathBuf::from("/h/.lu"))
    );
    assert_eq!(
        resolve_home(Some(OsString::new()), None, os("/p")),
        Ok(PathBuf::from("/p/.lu"))
    );
    let error = resolve_home(None, None, None).unwrap_err();
    assert!(error.contains("LU_HOME"), "{error}");
}

#[cfg(windows)]
#[test]
fn strip_verbatim_prefix_drops_windows_extended_prefix() {
    assert_eq!(
        strip_verbatim_prefix(PathBuf::from(r"\\?\C:\Users\lumik\file.txt")),
        PathBuf::from(r"C:\Users\lumik\file.txt")
    );
    assert_eq!(
        strip_verbatim_prefix(PathBuf::from(r"\\?\C:\")),
        PathBuf::from(r"C:\")
    );
    assert_eq!(
        strip_verbatim_prefix(PathBuf::from(r"\\?\UNC\server\share\dir\file.txt")),
        PathBuf::from(r"\\server\share\dir\file.txt")
    );
    assert_eq!(
        strip_verbatim_prefix(PathBuf::from(r"C:\Users\lumik\file.txt")),
        PathBuf::from(r"C:\Users\lumik\file.txt")
    );
}
