<h1 align="center">filemanager</h1>

<p align="center">
  A file manager for Windows that never overwrites your files.<br>
  Native Rust, with a WinUI 3 window.
</p>

<p align="center">
  <img alt="License: GPL-3.0" src="https://img.shields.io/badge/license-GPL--3.0-blue">
  <img alt="Status: early" src="https://img.shields.io/badge/status-early-orange">
  <img alt="Platform: Windows" src="https://img.shields.io/badge/platform-windows-lightgrey">
</p>

filemanager brings tabs, several views, a command palette, archives, search,
folder comparison and remote folders into one native binary.

> [!NOTE]
> **Early.** Some backends do not have a complete view in the window yet. What is
> missing is on the [roadmap](#roadmap).

## Quick start

With Rust (stable, 2024 edition) and the Visual Studio C++ build tools in place:

```powershell
git clone https://github.com/seagullhq/filemanager
cd filemanager

cargo run --release
```

To start in a given folder:

```powershell
cargo run --release -- C:\Users
```

## Features

- **Browsing.** Tabs, details, list, grid and Miller column views, a sidebar
  with pinned folders and drives, a details pane with previews.
- **File operations.** Copy, move, rename and batch rename on a job queue with
  pause, cancel, conflict questions, undo and redo.
- **Archives.** Compress to zip; extract zip, tar, tar.gz, 7z and RAR.
- **Search.** Recursive and cancellable, with quoted phrases, date and tag
  filters, and saved searches.
- **Compare and sync.** Compare two folders and sync them. Deletions go to the
  trash.
- **Library.** Tags, comments and bookmarks.
- **Remote.** SFTP, FTP, FTPS and SMB, plus the local sync folders of installed
  cloud clients.
- **Windows integration.** Open with, drive eject, Recycle Bin, permissions,
  drag and drop with other applications.

## Shortcuts

| Keys | Command |
|---|---|
| `Ctrl+Shift+P` | command palette |
| `Ctrl+T`, `Ctrl+W`, `Ctrl+Shift+T` | new, close, reopen tab |
| `Ctrl+L` | edit the address |
| `Ctrl+F`, `Ctrl+Shift+F` | filter by name, search subfolders |
| `F2` | rename |
| `Delete`, `Shift+Delete` | move to trash, delete permanently |
| `Ctrl+Z`, `Ctrl+Y` | undo, redo |
| `Ctrl+H`, `Ctrl+I` | hidden files, details pane |
| `Ctrl+Alt+T` | open a terminal here |

Extra shortcuts go in `custom_shortcuts` in the settings file.

## Data

| File | Contents |
|---|---|
| `%APPDATA%\filemanager-rust\settings.json` | preferences |
| `%APPDATA%\filemanager-rust\library.json` | tags, comments, bookmarks |
| `%LOCALAPPDATA%\filemanager-rust\app.log` | log |

## Layout

| | |
|---|---|
| `src/winui/` | WinUI 3 window |
| `src/ops/` | file jobs and archives |
| `src/remote/` | SFTP, FTP/FTPS, SMB, cloud folders |
| `src/shell/` | Windows shell features |
| `src/preview/` | syntax, PDF and media previews |
| `src/system/` | permissions, elevation, secure delete, logging, localized text |
| `src/*.rs` | file access, search, comparison, settings, undo and more |
| `assets/icons/` | [Lucide](https://lucide.dev) icons |

## Commands

| | |
|---|---|
| `cargo build --release` | build |
| `cargo run --release` | build, then run |
| `cargo test` | run the tests |
| `cargo fmt` | format |
| `cargo clippy` | lint |

Tests that need a server, a sound device or the system trash are ignored by
default.

## Roadmap

- **Complete views** for the backends that are not fully wired to the window.
- **Localized interface.** English and Italian text exists in `src/system/`, but
  the window does not use it yet.

## Security

- Plain FTP sends the user name, the password and the data unencrypted. Prefer
  SFTP or FTPS.
- SFTP checks the server key against the known hosts file before it sends the
  password. A changed key is refused.
- Remote passwords are stored in the Windows Credential Manager, only when you
  ask.
- Secure delete is **no guarantee**. SSDs, snapshots, shadow copies and backups
  can keep the old data.

Found a problem? Open an issue.

## License

[GPL-3.0](LICENSE).

Icon licenses are in [`assets/icons/LICENSE`](assets/icons/LICENSE).
