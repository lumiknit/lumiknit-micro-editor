use super::{
    App, PromptKind,
    save::Formatting,
    worker::{LazyWorker, Ticket},
};
use crate::buffer::{Buffer, Selection};
use ropey::Rope;
use std::{
    io::{Read, Write},
    ops::Range,
    path::{Path, PathBuf},
    process::{Child, Command as Process, Stdio},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum StdinSource {
    #[default]
    None,
    /// The primary selection, or the whole buffer when nothing is selected.
    Selection,
    Buffer,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum OutputMode {
    #[default]
    Ignore,
    /// Replaces the stdin source range (for `stdin = "none"`, the primary selection).
    Replace,
    /// Inserts after the stdin source range (for `stdin = "none"`, after the primary selection).
    Append,
}

/// How a shell job uses the buffer. The commands in `builtin` pick one of these modes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ShellOptions {
    pub stdin: StdinSource,
    pub output: OutputMode,
    /// Apply output only when the command exits with status 0. A non-zero exit is an
    /// error notice when set, and a warning otherwise.
    pub check_exit: bool,
    /// Insert stderr after stdout too. Used when the selection is run as a script.
    pub include_stderr: bool,
}

impl ShellOptions {
    /// `shell:run_selection`: the selection is the script, read by `sh` from stdin. Stdout
    /// and stderr are inserted after the selection, whatever the exit status.
    pub(crate) fn run_selection() -> Self {
        Self {
            stdin: StdinSource::Selection,
            output: OutputMode::Append,
            check_exit: false,
            include_stderr: true,
        }
    }

    /// `shell:run`: no stdin, output ignored.
    pub(crate) fn run() -> Self {
        Self {
            check_exit: true,
            ..Self::default()
        }
    }

    /// `shell:pipe`: the selection (or the whole buffer) is stdin and is replaced by stdout.
    pub(crate) fn pipe() -> Self {
        Self {
            stdin: StdinSource::Selection,
            output: OutputMode::Replace,
            check_exit: true,
            include_stderr: false,
        }
    }

    /// `shell:pipe_append`: like `pipe`, but stdout is inserted after the range.
    pub(crate) fn pipe_append() -> Self {
        Self {
            output: OutputMode::Append,
            ..Self::pipe()
        }
    }
}

/// Result of a finished child process.
#[derive(Default)]
pub(super) struct Output {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// Failure to start or wait for the process.
    pub error: Option<String>,
}

/// Stdout and stderr of the last finished job, for `shell:last_stdout` and friends.
pub(super) struct LastOutput {
    command: String,
    status: String,
    stdout: String,
    stderr: String,
}

/// Which part of the last job `shell:last-*` opens.
#[derive(Clone, Copy)]
pub(super) enum LastPart {
    Stdout,
    Stderr,
    Exit,
}

/// What a run executes. A typed command line goes through the shell. A formatter runs its
/// program directly, so its file name and arguments are never parsed by a shell.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Program {
    /// Passed to `sh -c`, or to `pwsh` on Windows.
    Shell(String),
    Direct {
        program: PathBuf,
        args: Vec<String>,
    },
}

impl Program {
    /// The text shown for the run, such as `$ tr a-z A-Z` in `shell:last_*`.
    fn display(&self) -> String {
        match self {
            Self::Shell(command) => command.clone(),
            Self::Direct { program, args } => std::iter::once(program.display().to_string())
                .chain(args.iter().cloned())
                .collect::<Vec<_>>()
                .join(" "),
        }
    }
}

pub(super) struct Job {
    id: u64,
    /// Name shown in notices.
    label: String,
    /// What each run executes. Kept so the next run can start with the same program.
    program: Program,
    /// `program.display()`, kept for `shell:last_*`.
    command: String,
    options: ShellOptions,
    /// Buffer identity and version captured when the job started.
    ticket: Ticket,
    /// Buffer text when the job started. Each run's stdin is a slice of it.
    text: Rope,
    /// One run per selection. Runs go one after another, and the next starts when the
    /// previous one exits. Most jobs have a single run.
    runs: Vec<Range<usize>>,
    /// Finished runs, in order. Stops at the first failure.
    done: Vec<Output>,
    directory: PathBuf,
    /// The child of the run in progress.
    pid: u32,
    child: Arc<Mutex<Child>>,
}

impl Job {
    /// Stdin for run `index`: the buffer text and the range to write. `None` when the
    /// command takes no stdin.
    fn stdin(&self, index: usize) -> Option<(Rope, Range<usize>)> {
        stdin_for(&self.options, &self.text, self.runs[index].clone())
    }

    fn kill(&self) {
        kill_child(self.pid, &self.child);
    }
}

/// One started run, for the worker to collect.
struct Request {
    job: u64,
    child: Arc<Mutex<Child>>,
    /// Stdin text and range. A helper thread writes it, so a large input does not block.
    input: Option<(Rope, Range<usize>)>,
}

pub(super) struct ShellState {
    running: Option<Job>,
    last: Option<LastOutput>,
    next_id: u64,
    /// Collects the output of each started run, one at a time. Starts on the first command.
    /// Results are `(job, output)`; results of cancelled jobs are skipped by job id.
    worker: LazyWorker<Request, (u64, Output)>,
}

impl Default for ShellState {
    fn default() -> Self {
        Self {
            running: None,
            last: None,
            next_id: 0,
            worker: LazyWorker::new("shell", collect_worker),
        }
    }
}

impl Drop for ShellState {
    /// Leaving the editor with a command still running stops it and its children, so they
    /// are not left orphaned. Finished jobs are already taken out of `running`.
    fn drop(&mut self) {
        if let Some(job) = self.running.take() {
            job.kill();
        }
    }
}

impl ShellState {
    pub(super) fn running_job_id(&self) -> Option<u64> {
        self.running.as_ref().map(|job| job.id)
    }
}

impl App {
    pub fn shell_active(&self) -> bool {
        self.shell.running.is_some()
    }

    /// Starts `cmd` in the background through the shell. `label` is shown in the running notice.
    pub(super) fn start_shell(
        &mut self,
        label: String,
        cmd: String,
        options: ShellOptions,
    ) -> Result<(), String> {
        self.start_program(label, Program::Shell(cmd), options)
    }

    /// Starts `program` in the background. `label` is shown in the running notice.
    pub(super) fn start_program(
        &mut self,
        label: String,
        program: Program,
        options: ShellOptions,
    ) -> Result<(), String> {
        if self.shell.running.is_some() {
            return Err("A shell command is already running".into());
        }
        if options.output != OutputMode::Ignore && self.pane_read_only(self.active_pane()) {
            return Err("Buffer is read-only".into());
        }
        let index = self.active_document();
        let ticket = self.ticket();
        let buffer = &self.documents[index].buffer;
        let text = buffer.text().clone();
        let whole = 0..text.len_chars();
        let primary = buffer.selections()[0].range();
        // Pipes (checked commands) with several non-empty selections run once per selection.
        let selected = Selection::ranges(buffer.selections());
        let ranges = match options.stdin {
            StdinSource::Buffer => vec![whole],
            StdinSource::Selection if selected.len() > 1 && options.check_exit => selected,
            StdinSource::Selection if primary.is_empty() => vec![whole],
            StdinSource::Selection | StdinSource::None => vec![primary],
        };
        let directory = buffer
            .path
            .as_deref()
            .and_then(Path::parent)
            .filter(|parent| parent.is_dir())
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));

        let id = self.shell.next_id;
        let stdin = stdin_for(&options, &text, ranges[0].clone());
        let (pid, child) = self.launch(id, &program, &directory, stdin)?;
        self.shell.next_id += 1;
        self.job_notice(id, format!("running: {label}"));
        self.shell.running = Some(Job {
            id,
            label,
            command: program.display(),
            program,
            options,
            ticket,
            text,
            runs: ranges,
            done: Vec::new(),
            directory,
            pid,
            child,
        });
        Ok(())
    }

    /// Stops the running job, if any. Returns whether a job was running.
    pub(super) fn cancel_shell(&mut self) -> bool {
        let Some(job) = self.shell.running.take() else {
            return false;
        };
        job.kill();
        self.remove_job_notice(job.id);
        self.info("Shell command cancelled");
        self.settle_save(Formatting::Shell(job.id), true);
        true
    }

    pub(super) fn show_shell_output(&mut self, part: LastPart) -> Result<(), String> {
        let Some(last) = &self.shell.last else {
            return Err("No shell command has finished yet".into());
        };
        let (kind, text) = match part {
            LastPart::Stdout => ("stdout", last.stdout.clone()),
            LastPart::Stderr => ("stderr", last.stderr.clone()),
            LastPart::Exit => ("exit", format!("$ {}\n{}\n", last.command, last.status)),
        };
        let title = format!("{kind} · {}", last.command);
        self.add_document(Buffer::report(title, format!("{kind}.txt"), text));
        Ok(())
    }

    pub fn poll_shell(&mut self) -> bool {
        let Some(id) = self.shell.running_job_id() else {
            return false;
        };
        // Results of cancelled jobs can be queued ahead of this one. They are dropped here.
        let Some((_, output)) = self
            .shell
            .worker
            .results
            .try_iter()
            .find(|(job, _)| *job == id)
        else {
            return false;
        };
        let Some(mut job) = self.shell.running.take() else {
            return false;
        };
        let failed = !run_ok(&output, job.options.check_exit);
        job.done.push(output);
        // The next selection runs only when every run so far succeeded.
        if !failed && job.done.len() < job.runs.len() {
            let stdin = job.stdin(job.done.len());
            match self.launch(job.id, &job.program, &job.directory, stdin) {
                Ok((pid, child)) => {
                    job.pid = pid;
                    job.child = child;
                    self.shell.running = Some(job);
                    return true;
                }
                Err(error) => job.done.push(Output {
                    error: Some(error),
                    ..Output::default()
                }),
            }
        }
        self.remove_job_notice(job.id);
        self.finish_shell(job);
        true
    }

    /// Starts one run of a job: spawns the child here, so a spawn error is returned at once,
    /// and hands the child to the worker that collects its output.
    fn launch(
        &mut self,
        job: u64,
        program: &Program,
        directory: &Path,
        input: Option<(Rope, Range<usize>)>,
    ) -> Result<(u32, Arc<Mutex<Child>>), String> {
        let (pid, child) = spawn(program, directory)?;
        let request = Request {
            job,
            child: Arc::clone(&child),
            input,
        };
        if self.shell.worker.submit(request).is_err() {
            kill_child(pid, &child);
            return Err("shell: worker unavailable".into());
        }
        Ok((pid, child))
    }

    fn finish_shell(&mut self, job: Job) {
        let total = job.runs.len();
        // The first run that failed. A non-zero exit counts here even when it is not checked.
        let failure = job
            .done
            .iter()
            .enumerate()
            .find(|(_, output)| !run_ok(output, true));
        if let Some((index, output)) = failure {
            self.report_failure(&job, index, output);
        }
        let status = if total > 1 {
            job.done
                .iter()
                .enumerate()
                .map(|(index, output)| {
                    format!("selection {}/{total}: {}", index + 1, run_status(output))
                })
                .collect::<Vec<_>>()
                .join("; ")
        } else {
            job.done.iter().map(run_status).collect()
        };
        // Every run must succeed. Otherwise nothing is applied.
        let all_ok = job.done.len() == total
            && job
                .done
                .iter()
                .all(|output| run_ok(output, job.options.check_exit));
        let apply = job.options.output != OutputMode::Ignore && all_ok;
        let ignored_success = job.options.output == OutputMode::Ignore
            && job.done.len() == total
            && job.done.iter().all(|output| run_ok(output, true));
        self.record_last(&job, &status);
        if apply {
            let stdouts: Vec<String> = job
                .done
                .iter()
                .map(|output| {
                    if job.options.include_stderr {
                        format!("{}{}", output.stdout, output.stderr)
                    } else {
                        output.stdout.clone()
                    }
                })
                .collect();
            self.apply_shell_output(&job, &stdouts);
        } else if ignored_success {
            self.info(format!("{} finished: {status}", job.label));
        }
        self.settle_save(Formatting::Shell(job.id), false);
    }

    /// Reports the first failed run. An error, or a non-zero exit when it is checked, is an
    /// error notice. An unchecked non-zero exit is only a warning.
    fn report_failure(&mut self, job: &Job, index: usize, output: &Output) {
        let total = job.runs.len();
        let detail = match &output.error {
            Some(error) => error.clone(),
            None => first_line(&output.stderr).unwrap_or_else(|| exit_detail(output.code)),
        };
        let text = if total > 1 {
            format!(
                "{}: selection {} of {total} failed: {detail}. Nothing was applied.",
                job.label,
                index + 1
            )
        } else {
            format!("{}: {detail}", job.label)
        };
        if output.error.is_some() || job.options.check_exit {
            self.error(text);
        } else {
            self.warning(text);
        }
    }

    /// Keeps the output of a finished job for `shell:last_*`.
    fn record_last(&mut self, job: &Job, status: &str) {
        let total = job.runs.len();
        self.shell.last = Some(LastOutput {
            command: job.command.clone(),
            status: status.to_owned(),
            stdout: joined_parts(&job.done, total, |output| output.stdout.as_str()),
            stderr: joined_parts(&job.done, total, |output| output.stderr.as_str()),
        });
    }

    /// Applies the output of every run, one output per run in order, as one undo step.
    fn apply_shell_output(&mut self, job: &Job, stdouts: &[String]) {
        let saving = self.saving_after_format(Formatting::Shell(job.id));
        let index = if saving {
            self.documents.iter().position(|doc| {
                doc.id == job.ticket.doc && doc.buffer.version() == job.ticket.version
            })
        } else if self.is_current(job.ticket) && !self.pane_read_only(self.active_pane()) {
            Some(self.active_document())
        } else {
            None
        };
        let Some(index) = index else {
            self.warning("output discarded: buffer changed");
            return;
        };
        let buffer = &self.documents[index].buffer;
        let whole = job.runs.len() == 1 && job.runs[0] == (0..buffer.text().len_chars());
        let edits: Vec<(Range<usize>, String)> = match job.options.output {
            OutputMode::Replace if whole => super::formatter::external_edit(buffer, &stdouts[0]),
            OutputMode::Replace | OutputMode::Append => job
                .runs
                .iter()
                .zip(stdouts)
                .map(|(run, stdout)| {
                    let text = buffer.normalize_newlines(stdout);
                    if job.options.output == OutputMode::Replace {
                        (run.clone(), text)
                    } else {
                        (run.end..run.end, text)
                    }
                })
                .collect(),
            OutputMode::Ignore => return,
        };
        let edits = match super::formatter::prepare_external_edits(buffer, edits) {
            Ok(edits) => edits,
            Err(error) => {
                self.error(error);
                return;
            }
        };
        let notify = !saving;
        if edits.is_empty() {
            if notify {
                self.info(format!("{} made no changes", job.label));
            }
            return;
        }
        self.focus_external_edit(index);
        self.commit_external_edits(index, edits);
        if notify {
            self.info(format!("Applied output of {}", job.label));
        }
    }

    pub(super) fn shell_prompt(&mut self, options: ShellOptions) {
        self.prompt(PromptKind::Shell(options));
    }
}

/// Whether a finished run succeeded. With `check_exit`, a non-zero exit fails it.
fn run_ok(output: &Output, check_exit: bool) -> bool {
    output.error.is_none() && (output.success || !check_exit)
}

/// The exit status of a run, as shown in `shell:last_exit` and the job notice.
fn run_status(output: &Output) -> String {
    match &output.error {
        Some(error) => format!("error: {error}"),
        None => exit_detail(output.code),
    }
}

/// Stdin for a run that reads `range` of `text`. `None` when the command takes no stdin.
fn stdin_for(
    options: &ShellOptions,
    text: &Rope,
    range: Range<usize>,
) -> Option<(Rope, Range<usize>)> {
    (options.stdin != StdinSource::None).then(|| (text.clone(), range))
}

/// Starts `program` in its own process group. Returns its pid and the child.
fn spawn(program: &Program, directory: &Path) -> Result<(u32, Arc<Mutex<Child>>), String> {
    let mut command = match program {
        Program::Shell(cmd) => shell_command(cmd),
        Program::Direct { program, args } => {
            let mut command = Process::new(program);
            command.args(args);
            command
        }
    };
    command
        .current_dir(directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let child = command.spawn().map_err(|error| format!("shell: {error}"))?;
    let pid = child.id();
    Ok((pid, Arc::new(Mutex::new(child))))
}

/// The shell for a typed command line: `sh -c` on Unix, and PowerShell 7 (`pwsh`) on Windows.
/// `-Command` makes the command's stdin available as `$input`, so filters still work.
fn shell_command(cmd: &str) -> Process {
    if cfg!(windows) {
        let mut command = Process::new("pwsh.exe");
        command
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
            .arg(cmd);
        command
    } else {
        let mut command = Process::new("sh");
        command.arg("-c").arg(cmd);
        command
    }
}

/// Stops a run: its process group (the shell and its children), then the child itself.
fn kill_child(pid: u32, child: &Mutex<Child>) {
    #[cfg(unix)]
    {
        let _ = Process::new("kill")
            .args(["-KILL", "--"])
            .arg(format!("-{pid}"))
            .status();
    }
    if let Ok(mut child) = child.lock() {
        let _ = child.kill();
    }
}

/// Worker body: collects the output of each run, in the order the runs were started.
fn collect_worker(requests: mpsc::Receiver<Request>, results: mpsc::Sender<(u64, Output)>) {
    for request in requests {
        let job = request.job;
        if results.send((job, collect(request))).is_err() {
            return;
        }
    }
}

/// Waits for a started run and returns its output. A killed run returns what it wrote.
fn collect(request: Request) -> Output {
    let Request { child, input, .. } = request;
    let (stdin, stdout, stderr) = child.lock().map_or((None, None, None), |mut child| {
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    });
    let writer = std::thread::spawn(move || {
        if let (Some(mut stdin), Some((text, range))) = (stdin, input) {
            for chunk in text.slice(range).chunks() {
                if stdin.write_all(chunk.as_bytes()).is_err() {
                    break;
                }
            }
        }
    });
    let errors = std::thread::spawn(move || read_all(stderr));
    let stdout = read_all(stdout);
    let stderr = errors.join().unwrap_or_default();
    let _ = writer.join();
    let status = loop {
        let polled = match child.lock() {
            Ok(mut child) => child.try_wait(),
            Err(_) => break Err("shell child lock poisoned".to_owned()),
        };
        match polled {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => break Err(error.to_string()),
        }
    };
    match status {
        Ok(status) => Output {
            success: status.success(),
            code: status.code(),
            stdout,
            stderr,
            error: None,
        },
        Err(error) => Output {
            error: Some(error),
            stdout,
            stderr,
            ..Output::default()
        },
    }
}

fn read_all(source: Option<impl Read>) -> String {
    let mut bytes = Vec::new();
    if let Some(mut source) = source {
        let _ = source.read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The text of each run joined for `shell:last_stdout` and friends. A run with several
/// selections gets a header line, so the parts can be told apart.
fn joined_parts(done: &[Output], total: usize, part: impl Fn(&Output) -> &str) -> String {
    if total <= 1 {
        return done
            .first()
            .map_or_else(String::new, |output| part(output).to_owned());
    }
    done.iter()
        .enumerate()
        .map(|(index, output)| {
            let text = part(output);
            let newline = if text.is_empty() || text.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            format!("--- selection {}/{total} ---\n{text}{newline}", index + 1)
        })
        .collect()
}

fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

fn exit_detail(code: Option<i32>) -> String {
    match code {
        Some(code) => format!("exit status {code}"),
        None => "terminated by a signal".into(),
    }
}

#[cfg(test)]
mod tests {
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
}
