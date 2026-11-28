mod app;
mod buffer;
mod cli;
mod config;
mod diff;
mod edit;
mod editing;
mod keymap;
mod layout;
mod lsp;
mod navigation;
mod pane;
mod paths;
mod popup;
mod search;
mod syntax;
mod text;
mod textobject;
mod textutil;
mod theme;
mod ui;

use app::App;
use clap::Parser;
use crossterm::{
    cursor::Show,
    event::{
        self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
        EnableFocusChange, EnableMouseCapture,
        Event, KeyEventKind, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    style::{Attribute, SetAttribute},
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::{
    env,
    io::{self, Write},
    process::{Command, ExitCode},
    time::Duration,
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

fn run(mut app: App) -> Result<(), cli::Error> {
    let mouse_supported = terminal_supports_mouse();
    let mut terminal = Terminal::enter()?;
    let mut output = io::stdout().lock();
    let mut renderer = ui::Renderer::default();
    'editor: while !app.quit {
        app.poll_lsp();
        app.poll_git();
        app.poll_shell();
        app.poll_grep();
        terminal.update_mouse(&mut output, app.mouse_enabled(mouse_supported))?;
        renderer.draw(&mut output, &mut app)?;
        loop {
            let expiry = renderer
                .scroll_expiry()
                .into_iter()
                .chain(app.notice_deadline())
                .min()
                .map(|time| time.saturating_duration_since(std::time::Instant::now()));
            // Git, shell and grep results, and LSP responses that are awaited, are polled
            // at a short tick. Other LSP traffic (mainly diagnostics) is only checked at a
            // moderate tick: the reader thread cannot wake crossterm's poll, and a live
            // server stays alive for the whole session, so a short tick would wake the
            // editor needlessly while idle.
            let spinning = app.lsp_progress_title().is_some();
            let background = if app.git_active()
                || app.shell_active()
                || app.grep_active()
                || app.lsp_busy()
            {
                Some(Duration::from_millis(25))
            } else if spinning {
                // The status line spinner animates only while a server is busy.
                Some(Duration::from_millis(100))
            } else if app.lsp_active() {
                Some(Duration::from_millis(150))
            } else {
                None
            };
            let Some(wait) = expiry.into_iter().chain(background).min() else {
                break;
            };
            if event::poll(wait)? {
                break;
            }
            let lsp = app.poll_lsp();
            let git = app.poll_git();
            let shell = app.poll_shell();
            let grep = app.poll_grep();
            let expired = app.expire_notices();
            if lsp
                || git
                || shell
                || grep
                || expired
                || spinning
                || renderer
                    .scroll_expiry()
                    .is_some_and(|time| time <= std::time::Instant::now())
            {
                continue 'editor;
            }
        }
        match event::read()? {
            Event::Key(key) if key.kind != KeyEventKind::Release => app.key(key),
            Event::Paste(text) => app.paste(&text),
            Event::Mouse(event) if terminal.mouse => {
                app.mouse(event, renderer.hit_at(event.column, event.row))
            }
            Event::Resize(_, _) => app.redraw = true,
            Event::FocusGained => app.check_external_changes(),
            _ => {}
        }
    }
    Ok(())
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
