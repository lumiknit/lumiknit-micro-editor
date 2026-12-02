/// The message for a broken internal invariant. It names the file and line that detected it,
/// so a report of the message points straight at the code. Use it in place of `unwrap` or
/// `expect` where a failure should reach the user as an error rather than a crash.
macro_rules! internal_error {
    ($($arg:tt)*) => {
        format!("{} (internal error at {}:{})", format_args!($($arg)*), file!(), line!())
    };
}
