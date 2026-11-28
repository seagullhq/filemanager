//! Opens the terminal of the system in a folder.
//!
//! The folder is always given as the working directory and never as an argument,
//! so that no folder name can be read as part of a command.

use std::path::Path;
use std::process::Command;

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

/// The terminal to open on Windows. Other systems use their own.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum TerminalChoice {
    #[default]
    Automatic,
    PowerShell,
    CommandPrompt,
}

#[cfg(windows)]
pub fn open(folder: &Path, choice: TerminalChoice) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x10;

    // Automatic means Windows Terminal if installed, else PowerShell.
    if choice == TerminalChoice::Automatic {
        let terminal = Command::new("wt.exe")
            .args(["-d", "."])
            .current_dir(folder)
            .spawn();
        if terminal.is_ok() {
            return Ok(());
        }
    }
    // A shell in a window of its own.
    let mut shell = if choice == TerminalChoice::CommandPrompt {
        Command::new("cmd.exe")
    } else {
        let mut shell = Command::new("powershell.exe");
        shell.arg("-NoExit");
        shell
    };
    shell
        .current_dir(folder)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .context("Cannot open a terminal")?;
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn open(folder: &Path, _: TerminalChoice) -> Result<()> {
    Command::new("open")
        .args(["-a", "Terminal", "."])
        .current_dir(folder)
        .spawn()
        .context("Cannot open a terminal")?;
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn open(folder: &Path, _: TerminalChoice) -> Result<()> {
    // The system default first, then the terminals of the common desktops.
    let terminals: [(&str, &[&str]); 7] = [
        ("x-terminal-emulator", &[]),
        ("ptyxis", &["--new-window", "-d", "."]),
        ("kgx", &[]),
        ("gnome-terminal", &[]),
        ("konsole", &[]),
        ("xfce4-terminal", &[]),
        ("xterm", &[]),
    ];
    terminals
        .into_iter()
        .find_map(|(name, args)| {
            Command::new(name)
                .args(args)
                .current_dir(folder)
                .spawn()
                .ok()
        })
        .context("Cannot find a terminal")?;
    Ok(())
}
