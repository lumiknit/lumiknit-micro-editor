use super::*;

#[test]
fn modes_match_their_commands() {
    assert_eq!(ShellOptions::run().stdin, StdinSource::None);
    assert_eq!(ShellOptions::run().output, OutputMode::Ignore);
    assert_eq!(ShellOptions::pipe().stdin, StdinSource::Selection);
    assert_eq!(ShellOptions::pipe().output, OutputMode::Replace);
    assert_eq!(ShellOptions::pipe_append().output, OutputMode::Append);
    assert!(ShellOptions::pipe().check_exit && ShellOptions::pipe_append().check_exit);
}

#[cfg(unix)]
fn wait_for_job(app: &mut App) {
    for _ in 0..500 {
        if app.poll_shell() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("shell job did not finish");
}

#[cfg(unix)]
#[test]
fn replace_applies_formatted_buffer_output() {
    let mut app = App::for_tests(Vec::new());
    app.paste("hello\n");
    app.start_shell("tr".into(), "tr a-z A-Z".into(), ShellOptions::pipe())
        .unwrap();
    assert!(
        app.start_shell("true".into(), "true".into(), ShellOptions::run())
            .is_err()
    );
    wait_for_job(&mut app);
    assert_eq!(app.buffer().text().to_string(), "HELLO\n");
}

#[cfg(unix)]
#[test]
fn format_on_save_writes_formatted_output_without_a_success_notice() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        "[languages.toml]\nformat_on_save = true\n\
         formatter = { command = 'tr', args = ['a-z', 'A-Z'] }\n",
    )
    .unwrap();
    let path = dir.path().join("notes.toml");
    std::fs::write(&path, "").unwrap();
    let config = crate::config::Config::load(&config).unwrap();
    let mut app = App::with_config(vec![path], None, config, None).unwrap();
    app.clear_notices();
    let path = app.buffer().path.clone().unwrap();
    app.paste("name = 'value'\n");

    app.save_current(path.clone()).unwrap();
    wait_for_job(&mut app);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "NAME = 'VALUE'\n");
    assert!(app.notices().is_empty());
}

#[cfg(unix)]
#[test]
fn save_and_close_waits_for_its_formatter_after_switching_buffers() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        "[languages.toml]\nformat_on_save = true\n\
         formatter = { command = 'tr', args = ['a-z', 'A-Z'] }\n",
    )
    .unwrap();
    let path = dir.path().join("notes.toml");
    let other = dir.path().join("other.txt");
    std::fs::write(&path, "").unwrap();
    std::fs::write(&other, "other").unwrap();
    let config = crate::config::Config::load(&config).unwrap();
    let mut app = App::with_config(vec![path.clone(), other], None, config, None).unwrap();
    app.select_document(0);
    app.paste("hello\n");

    app.save_and_close().unwrap();
    assert_eq!(app.documents.len(), 2);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
    app.select_document(1);
    wait_for_job(&mut app);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "HELLO\n");
    assert_eq!(app.documents.len(), 1);
    assert_eq!(app.buffer().text().to_string(), "other");
}

#[cfg(unix)]
#[test]
fn output_is_discarded_when_buffer_changed_and_failures_skip_check_exit_apply() {
    let mut app = App::for_tests(Vec::new());
    app.paste("abc");
    let options = ShellOptions {
        stdin: StdinSource::Buffer,
        output: OutputMode::Replace,
        check_exit: false,
        include_stderr: false,
    };
    app.start_shell("slow".into(), "sleep 0.2; tr a-z A-Z".into(), options)
        .unwrap();
    app.paste("d");
    wait_for_job(&mut app);
    assert_eq!(app.buffer().text().to_string(), "abcd");
    assert!(
        app.notices()
            .iter()
            .any(|notice| notice.text.contains("output discarded"))
    );

    app.start_shell(
        "bad".into(),
        "echo bad >&2; exit 3".into(),
        ShellOptions::pipe(),
    )
    .unwrap();
    wait_for_job(&mut app);
    assert_eq!(app.buffer().text().to_string(), "abcd");
    assert!(
        app.notices()
            .iter()
            .any(|notice| notice.text.contains("bad: bad"))
    );
}

/// Runs jobs until none is left. A job with several selections polls more than once.
#[cfg(unix)]
fn wait_for_all_jobs(app: &mut App) {
    for _ in 0..1000 {
        app.poll_shell();
        if !app.shell_active() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("shell jobs did not finish");
}

#[cfg(unix)]
#[test]
fn pipe_runs_once_per_selection_and_applies_all_outputs_in_one_step() {
    let mut app = App::for_tests(Vec::new());
    app.paste("xab ycd");
    app.buffer_mut().set_selections(vec![
        Selection { anchor: 1, head: 3 },
        Selection { anchor: 5, head: 7 },
    ]);
    app.start_shell("tr".into(), "tr a-z A-Z".into(), ShellOptions::pipe())
        .unwrap();
    wait_for_all_jobs(&mut app);
    assert_eq!(app.buffer().text().to_string(), "xAB yCD");
    let last = app.shell.last.as_ref().unwrap();
    assert_eq!(
        last.stdout,
        "--- selection 1/2 ---\nAB\n--- selection 2/2 ---\nCD\n"
    );
    app.buffer_mut().history(false).unwrap();
    assert_eq!(app.buffer().text().to_string(), "xab ycd");
}

#[cfg(unix)]
#[test]
fn a_failing_selection_applies_nothing_and_names_the_selection() {
    let mut app = App::for_tests(Vec::new());
    app.paste("xab ycd");
    app.buffer_mut().set_selections(vec![
        Selection { anchor: 1, head: 3 },
        Selection { anchor: 5, head: 7 },
    ]);
    let script =
        "read x; if [ \"$x\" = cd ]; then echo nope >&2; exit 2; fi; echo \"$x\" | tr a-z A-Z";
    app.start_shell("pick".into(), script.into(), ShellOptions::pipe())
        .unwrap();
    wait_for_all_jobs(&mut app);
    assert_eq!(app.buffer().text().to_string(), "xab ycd");
    assert!(app.notices().iter().any(|notice| {
        notice.text.contains("selection 2 of 2") && notice.text.contains("nope")
    }));
}

#[cfg(unix)]
#[test]
fn cancelling_a_multi_selection_job_applies_nothing() {
    let mut app = App::for_tests(Vec::new());
    app.paste("xab ycd");
    app.buffer_mut().set_selections(vec![
        Selection { anchor: 1, head: 3 },
        Selection { anchor: 5, head: 7 },
    ]);
    app.start_shell("sleep".into(), "sleep 5".into(), ShellOptions::pipe())
        .unwrap();
    assert!(app.cancel_shell());
    assert!(!app.shell_active());
    assert_eq!(app.buffer().text().to_string(), "xab ycd");
}
