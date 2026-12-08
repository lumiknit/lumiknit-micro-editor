#[macro_use]
mod internal;
mod app;
mod buffer;
mod bundled;
mod cli;
mod config;
mod diff;
mod edit;
mod editing;
mod keymap;
mod lang_static;
mod layout;
mod lsp;
mod navigation;
mod pane;
mod paths;
mod popup;
mod search;
mod syntax;
mod terminal_progress;
mod text;
mod textobject;
mod textutil;
mod theme;
mod ui;
mod vcs;
mod wake;

use app::App;
use clap::Parser;
use crossterm::{
    cursor::Show,
    event::{
        DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
        EnableFocusChange, EnableMouseCapture, Event, KeyEventKind, KeyboardEnhancementFlags,
        MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    style::{Attribute, SetAttribute},
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::{
    env,
    io::{self, Write},
    process::{Command, ExitCode},
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::Instant,
};

#[derive(Default)]
struct Terminal {
    mouse: bool,
    mouse_unavailable: bool,
    keyboard_enhanced: bool,
}

impl Terminal {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let mut terminal = Self::default();
        execute!(
            io::stdout(),
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableFocusChange
        )?;
        // Only push flags the terminal reports it supports. The query needs raw mode.
        // REPORT_ALTERNATE_KEYS is left off: crossterm 0.29 drops the alternate key
        // data, so enabling it would not change any binding.
        terminal.keyboard_enhanced = terminal::supports_keyboard_enhancement().unwrap_or(false)
            && execute!(
                io::stdout(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )
            .is_ok();
        keymap::set_keyboard_enhanced(terminal.keyboard_enhanced);
        Ok(terminal)
    }

    fn update_mouse(&mut self, out: &mut impl Write, enabled: bool) -> io::Result<()> {
        let enabled = enabled && !self.mouse_unavailable;
        if self.mouse != enabled {
            if enabled {
                match execute!(out, EnableMouseCapture) {
                    Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                        self.mouse_unavailable = true;
                        return Ok(());
                    }
                    result => result?,
                }
            } else {
                execute!(out, DisableMouseCapture)?;
            }
            self.mouse = enabled;
        }
        Ok(())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.update_mouse(&mut io::stdout(), false);
        let _ = terminal_progress::write(&mut io::stdout(), false);
        if self.keyboard_enhanced {
            let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
        }
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            DisableFocusChange,
            SetAttribute(Attribute::Reset),
            Show,
            LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
    }
}

fn main() -> ExitCode {
    match cli::Cli::parse().run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("lu: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Sets the terminal title with an OSC 2 sequence. Control characters are dropped so a file
/// name cannot end the sequence early.
fn set_window_title(out: &mut impl Write, title: &str) -> io::Result<()> {
    let title: String = title.chars().filter(|c| !c.is_control()).collect();
    write!(out, "\x1b]2;{title}\x07")?;
    out.flush()
}

fn run(mut app: App) -> Result<(), cli::Error> {
    let mouse_supported = terminal_supports_mouse();
    let mut terminal = Terminal::enter()?;
    let mut output = io::stdout().lock();
    let mut renderer = ui::Renderer::default();
    let mut needs_draw = true;
    let mut shown_title = String::new();
    let mut progress = terminal_progress::Progress::default();
    let messages = wake::start();
    while !app.quit {
        needs_draw |= poll_background(&mut app);
        let (change, progress_due) = progress.poll(app.background_busy(), Instant::now());
        if let Some(shown) = change {
            terminal_progress::write(&mut output, shown)?;
        }
        terminal.update_mouse(&mut output, app.mouse_enabled(mouse_supported))?;
        if needs_draw {
            renderer.draw(&mut output, &mut app)?;
            let pane = app.active_pane();
            app.drag_autoscroll_settle(|column, row| renderer.captured_hit(pane, column, row));
            let title = app.window_title();
            if title != shown_title {
                set_window_title(&mut output, &title)?;
                shown_title = title;
            }
            needs_draw = false;
        }
        let message = next_message(&app, &renderer, progress_due, &messages)?;
        needs_draw |= handle_message(&mut app, &terminal, &renderer, message);
        // Take everything already queued, then draw once.
        while !app.quit
            && let Ok(message) = messages.try_recv()
        {
            needs_draw |= handle_message(&mut app, &terminal, &renderer, Some(message));
        }
    }
    Ok(())
}

/// Polls the background sources. Returns whether any of them delivered a result.
fn poll_background(app: &mut App) -> bool {
    let lsp = app.poll_lsp();
    let git = app.poll_git();
    let shell = app.poll_shell();
    let grep = app.poll_grep();
    lsp | git | shell | grep
}

/// Blocks until a message arrives, or until the next deadline. `None` means a deadline
/// passed with nothing received.
fn next_message(
    app: &App,
    renderer: &ui::Renderer,
    progress_due: Option<Instant>,
    messages: &Receiver<wake::Msg>,
) -> io::Result<Option<wake::Msg>> {
    let deadline = renderer
        .scroll_expiry()
        .into_iter()
        .chain(app.notice_deadline())
        .chain(app.drag_autoscroll_due())
        .chain(progress_due)
        .chain(app.background_deadline())
        .min();
    let disconnected = || io::Error::new(io::ErrorKind::BrokenPipe, "the event channel closed");
    match deadline {
        Some(time) => match messages.recv_timeout(time.saturating_duration_since(Instant::now())) {
            Ok(message) => Ok(Some(message)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(disconnected()),
        },
        None => messages.recv().map(Some).map_err(|_| disconnected()),
    }
}

/// Handles one message. `None` is a deadline. Returns whether the screen needs a redraw.
fn handle_message(
    app: &mut App,
    terminal: &Terminal,
    renderer: &ui::Renderer,
    message: Option<wake::Msg>,
) -> bool {
    match message {
        Some(wake::Msg::Input(input)) => handle_event(app, terminal, renderer, input),
        // The results are read at the top of the loop, after this call.
        Some(wake::Msg::Wake) => {
            wake::taken();
            false
        }
        None => {
            app.expire_notices();
            app.drag_autoscroll_tick(Instant::now());
            true
        }
    }
}

/// Applies one terminal event. Returns whether the screen needs a redraw.
fn handle_event(app: &mut App, terminal: &Terminal, renderer: &ui::Renderer, input: Event) -> bool {
    match input {
        Event::Key(key) if key.kind != KeyEventKind::Release => {
            app.key(key);
            true
        }
        Event::Paste(text) => {
            app.paste(&text);
            true
        }
        Event::Mouse(event) if terminal.mouse => {
            // A drag belongs to the pane it started in, even when the pointer leaves it.
            let captured = app.dragging()
                && matches!(event.kind, MouseEventKind::Drag(_) | MouseEventKind::Up(_));
            let hit = if captured {
                renderer.captured_hit(app.active_pane(), event.column, event.row)
            } else {
                renderer.hit_at(event.column, event.row)
            };
            app.mouse(event, hit);
            true
        }
        Event::Resize(_, _) => {
            app.redraw = true;
            true
        }
        Event::FocusGained => {
            app.check_external_changes();
            true
        }
        _ => false,
    }
}

fn terminal_supports_mouse() -> bool {
    let term = env::var("TERM").unwrap_or_default();
    if matches!(term.as_str(), "dumb" | "unknown" | "emacs" | "linux") {
        return false;
    }
    if cfg!(windows) {
        return true;
    }
    if term.is_empty() {
        return false;
    }
    let family = term.split('-').next().unwrap_or_default();
    matches!(
        family,
        "xterm"
            | "tmux"
            | "screen"
            | "rxvt"
            | "alacritty"
            | "wezterm"
            | "foot"
            | "ghostty"
            | "st"
            | "vte"
            | "konsole"
            | "rio"
    ) || Command::new("tput")
        .args(["-T", &term, "kmous"])
        .output()
        .is_ok_and(|capability| capability.status.success() && !capability.stdout.is_empty())
}
