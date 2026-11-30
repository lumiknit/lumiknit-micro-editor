//! Shell commands: run, pipe the selection through a command, and show the last output.

use super::{Def, PLAIN};
use crate::app::{ShellOptions, shell::LastPart};

pub const COMMANDS: &[Def] = &[
    Def {
        id: "shell:run",
        run: |app| {
            app.shell_prompt(ShellOptions::run());
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "shell:run_selection",
        label: Some("Run Selection as Shell Script"),
        run: |app| {
            app.start_shell(
                "Run selection".into(),
                "sh".into(),
                ShellOptions::run_selection(),
            )
        },
        ..PLAIN
    },
    Def {
        id: "shell:pipe",
        run: |app| {
            app.shell_prompt(ShellOptions::pipe());
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "shell:pipe_append",
        run: |app| {
            app.shell_prompt(ShellOptions::pipe_append());
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "shell:last_stdout",
        run: |app| app.show_shell_output(LastPart::Stdout),
        ..PLAIN
    },
    Def {
        id: "shell:last_stderr",
        run: |app| app.show_shell_output(LastPart::Stderr),
        ..PLAIN
    },
    Def {
        id: "shell:last_exit",
        run: |app| app.show_shell_output(LastPart::Exit),
        ..PLAIN
    },
];
