//! Panels of the window for the backends that have no view of their own: the
//! Recycle Bin, permissions, secure delete, folder comparison, previews, tags
//! and remote folders. A result is shown in a dialog; the second button of a
//! dialog runs its action.

use std::fmt::Display;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use windows_reactor::*;

use super::view::Context;
use super::{Confirm, FileManager, Message};
use crate::compare::{self, Direction, PlanOptions, Status};
use crate::preview::highlight::{self, TokenClass};
use crate::preview::{media, pdf};
use crate::remote::browse::Browser;
use crate::remote::{self, CancelToken, ConnectOptions, RemoteError};
use crate::shell::recycle::{self, BinItem};
use crate::system::permissions::{self, Change};
use crate::system::secure_delete;

/// Text previews read at most this many bytes.
const PREVIEW_BYTES: u64 = 1024 * 1024;
/// Width of a PDF page in the preview, in pixels.
const PAGE_WIDTH: u32 = 480;

/// A result or question shown in a dialog. `action` is the second button.
pub struct Panel {
    pub title: String,
    pub body: String,
    /// Styled text, used instead of `body` when present.
    pub styled: Option<Vec<RichTextInline>>,
    /// A picture shown above the text, as a PNG file.
    pub image: Option<PathBuf>,
    pub action: Option<(&'static str, Action)>,
}

impl Panel {
    pub fn text(title: &str, body: String) -> Self {
        Self {
            title: title.to_string(),
            body,
            styled: None,
            image: None,
            action: None,
        }
    }

    pub fn error(title: &str, error: impl Display) -> Self {
        Self::text(title, format!("{error}"))
    }
}

/// What the second button of a panel does.
pub enum Action {
    RestoreBin(Vec<BinItem>),
    /// Runs these file operations as administrator.
    Elevate(Vec<crate::system::job::Op>),
    SyncFolders {
        left: PathBuf,
        right: PathBuf,
        entries: Vec<compare::Entry>,
        both_ways: bool,
    },
    ToggleReadOnly {
        path: PathBuf,
        read_only: bool,
        recursive: bool,
    },
}

/// The text, styling and picture of a preview.
struct Preview {
    text: String,
    styled: Option<Vec<RichTextInline>>,
    image: Option<PathBuf>,
}

/// Writes the first page of a PDF to a PNG file in the temporary folder.
fn pdf_picture(path: &Path) -> Option<PathBuf> {
    let png = pdf::render_page_png(path, 0, PAGE_WIDTH).ok()?;
    let target = std::env::temp_dir().join("filemanager-rust-preview.png");
    std::fs::write(&target, png).ok()?;
    Some(target)
}

/// What a file looks like in a preview: pictures and audio give their size and
/// duration, PDFs their page count and first page, and text files their
/// content with keywords in bold and comments in italics.
fn preview_of(path: &Path) -> Preview {
    let plain = |text: String| Preview {
        text,
        styled: None,
        image: None,
    };
    if path.is_dir() {
        return plain("A folder. Select a file to preview it.".to_string());
    }
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
    {
        let mut text = match pdf::page_count(path) {
            Ok(pages) => format!("PDF, {pages} page(s).\n"),
            Err(error) => format!("PDF: {error}\n"),
        };
        let image = pdf_picture(path);
        if image.is_none() {
            text.push_str("The first page cannot be drawn.\n");
        }
        return Preview {
            text,
            styled: None,
            image,
        };
    }
    if media::kind_for(path).is_some() {
        let mut text = String::new();
        match media::read(path) {
            Ok(info) => {
                if let Some(duration) = info.duration {
                    text.push_str(&format!("Duration: {} s\n", duration.as_secs()));
                }
                if let Some((width, height)) = info.dimensions {
                    text.push_str(&format!("Dimensions: {width} x {height}\n"));
                }
            }
            Err(error) => text.push_str(&format!("Media: {error}\n")),
        }
        return plain(text);
    }
    let mut buffer = Vec::new();
    let read = std::fs::File::open(path)
        .and_then(|file| file.take(PREVIEW_BYTES).read_to_end(&mut buffer));
    match read {
        Err(error) => plain(format!("Cannot read the file: {error}")),
        Ok(_) if buffer.contains(&0) => plain("Binary file: no text preview.".to_string()),
        Ok(_) => {
            let text = String::from_utf8_lossy(&buffer).into_owned();
            let styled = highlight::language_for(path).map(|language| {
                let mut inlines = Vec::new();
                for (index, line) in highlight::highlight(&text, language)
                    .into_iter()
                    .enumerate()
                {
                    if index > 0 {
                        inlines.push(RichTextInline::LineBreak);
                    }
                    for span in line {
                        inlines.push(RichTextInline::Run(RichTextRun {
                            text: span.text,
                            is_bold: matches!(span.class, TokenClass::Keyword | TokenClass::Type),
                            is_italic: span.class == TokenClass::Comment,
                        }));
                    }
                }
                inlines
            });
            Preview {
                text,
                styled,
                image: None,
            }
        }
    }
}

/// The view of a panel inside its dialog.
pub fn panel_view(panel: &Panel) -> View {
    let text: View = match &panel.styled {
        Some(inlines) => RichTextBlock::new()
            .paragraphs(RichText::single_paragraph(inlines.clone()))
            .into(),
        None => TextBlock::new()
            .text(panel.body.clone())
            .text_wrapping(TextWrapping::Wrap)
            .into(),
    };
    let content: View = match &panel.image {
        Some(path) => {
            let picture: View = Image::new()
                .source_file(path)
                .unwrap_or_else(|_| Image::new())
                .into();
            StackPanel::new().spacing(8.0).children((picture, text))
        }
        None => text,
    };
    ScrollViewer::new().max_height(420.0).content(content)
}

impl FileManager {
    /// Runs the action of a panel that was answered with its second button.
    pub(super) fn answer_panel(&mut self, action: Action, context: &ComponentContext<Self>) {
        match action {
            Action::Elevate(ops) => {
                context.spawn_background(move |_| {
                    let path =
                        std::env::temp_dir().join(format!("fm-job-{}.json", std::process::id()));
                    let job = crate::system::job::Job { ops };
                    let body = match crate::system::job::write(&job, &path).and_then(|()| {
                        crate::system::elevation::run_current_exe_elevated_job(&path)
                    }) {
                        Ok(0) => "Done as administrator. Open the folder again to see the result."
                            .to_string(),
                        Ok(code) => format!("The administrator run failed with exit code {code}"),
                        Err(error) => format!("{error:#}"),
                    };
                    std::fs::remove_file(&path).ok();
                    Message::Show(Panel::text("Administrator retry", body))
                });
            }
            Action::RestoreBin(items) => {
                let total = items.len();
                context.spawn_background(move |_| {
                    let body = match recycle::restore(items) {
                        Ok(results) => {
                            let failed: Vec<String> = results
                                .iter()
                                .filter_map(|restored| {
                                    restored.result.as_ref().err().map(|e| {
                                        format!("{}: {e:#}", restored.item.original_path.display())
                                    })
                                })
                                .collect();
                            format!(
                                "Restored {} of {total} item(s).\n{}",
                                total - failed.len(),
                                failed.join("\n")
                            )
                        }
                        Err(error) => format!("{error:#}"),
                    };
                    Message::Show(Panel::text("Recycle Bin", body))
                });
            }
            Action::SyncFolders {
                left,
                right,
                entries,
                both_ways,
            } => {
                let plan = compare::plan_sync(
                    &left,
                    &right,
                    &entries,
                    PlanOptions {
                        direction: if both_ways {
                            Direction::TwoWay
                        } else {
                            Direction::OneWay
                        },
                        delete_extra: false,
                    },
                );
                let skipped = plan.skipped.len();
                for job in plan.jobs {
                    self.submit(job, context);
                }
                if skipped > 0 {
                    self.error = Some(format!(
                        "{skipped} item(s) need a decision and were left alone"
                    ));
                }
            }
            Action::ToggleReadOnly {
                path,
                read_only,
                recursive,
            } => {
                context.spawn_background(move |_| {
                    let body =
                        match permissions::edit(&path, &[Change::ReadOnly(read_only)], recursive) {
                            Ok(report) if report.failed.is_empty() => {
                                format!("Changed {} item(s).", report.changed)
                            }
                            Ok(report) => report
                                .failed
                                .iter()
                                .map(|(p, e)| format!("{}: {e}", p.display()))
                                .collect::<Vec<_>>()
                                .join("\n"),
                            Err(error) => format!("{error:#}"),
                        };
                    Message::Show(Panel::text("Permissions", body))
                });
            }
        }
    }

    /// Lists the Recycle Bin in the background; the list opens in a dialog where
    /// items are filtered by their original path before they are restored.
    pub(super) fn recycle_bin(&self, context: &ComponentContext<Self>) {
        context.spawn_background(move |_| {
            Message::BinLoaded(recycle::list().map_err(|e| format!("{e:#}")))
        });
    }

    /// Items of the Recycle Bin whose original path contains the filter text.
    pub(super) fn bin_matches(&self) -> Vec<BinItem> {
        let filter = self.bin_filter.to_lowercase();
        self.bin_items
            .iter()
            .filter(|item| {
                item.original_path
                    .to_string_lossy()
                    .to_lowercase()
                    .contains(&filter)
            })
            .cloned()
            .collect()
    }

    /// The matching items, one per line, for the Recycle Bin dialog.
    pub(super) fn bin_listing(&self) -> String {
        let matches = self.bin_matches();
        if self.bin_items.is_empty() {
            return "The Recycle Bin is empty.".into();
        }
        let mut text = format!("{} of {} item(s)\n", matches.len(), self.bin_items.len());
        for item in matches {
            let kind = if item.is_dir { "folder" } else { "file" };
            text.push_str(&format!("{} ({kind})\n", item.original_path.display()));
        }
        text
    }

    /// The filter box and the matching items of the Recycle Bin dialog.
    pub(super) fn bin_view(&self, context: &Context) -> View {
        let sender = context.sender();
        let filter = TextBox::new()
            .text(self.bin_filter.clone())
            .placeholder_text("Part of the original path; empty restores everything")
            .on_text_changed(move |text: String| {
                sender.send(Message::BinFilter(text));
            });
        let listing = ScrollViewer::new().max_height(300.0).content(
            TextBlock::new()
                .text(self.bin_listing())
                .text_wrapping(TextWrapping::Wrap),
        );
        StackPanel::new().spacing(8.0).children((filter, listing))
    }

    /// Restores the items shown in the Recycle Bin dialog and reports the result.
    pub(super) fn restore_matching(&mut self, context: &ComponentContext<Self>) {
        let items = self.bin_matches();
        if items.is_empty() {
            self.error = Some("No Recycle Bin item matches the filter".into());
            return;
        }
        self.answer_panel(Action::RestoreBin(items), context);
    }

    pub(super) fn permissions_panel(&self, context: &ComponentContext<Self>) {
        let path = self.target_path();
        context.spawn_background(move |_| {
            let security = match permissions::read_security(&path) {
                Ok(security) => security,
                Err(error) => {
                    return Message::Show(Panel::error("Permissions", format!("{error:#}")));
                }
            };
            let attributes = match permissions::read_attributes(&path) {
                Ok(attributes) => attributes,
                Err(error) => {
                    return Message::Show(Panel::error("Permissions", format!("{error:#}")));
                }
            };
            let mut body = format!(
                "{}\nOwner: {}\nRead-only: {}\nHidden: {}\nAccess list: ",
                path.display(),
                security.owner,
                attributes.read_only,
                attributes.hidden
            );
            if !security.has_access_list {
                body.push_str("none (full access for everyone)\n");
            } else {
                body.push('\n');
                for entry in &security.entries {
                    body.push_str(&format!(
                        "{}: {:?} {}\n",
                        entry.trustee, entry.kind, entry.rights
                    ));
                }
            }
            let recursive = path.is_dir();
            let (label, read_only) = match (attributes.read_only, recursive) {
                (true, false) => ("Clear read-only", false),
                (false, false) => ("Set read-only", true),
                (true, true) => ("Clear read-only, with contents", false),
                (false, true) => ("Set read-only, with contents", true),
            };
            Message::Show(Panel {
                title: "Permissions".into(),
                body,
                styled: None,
                image: None,
                action: Some((
                    label,
                    Action::ToggleReadOnly {
                        path,
                        read_only,
                        recursive,
                    },
                )),
            })
        });
    }

    pub(super) fn ask_secure_delete(&mut self) {
        let paths = self.selected();
        if paths.is_empty() {
            self.error = Some("Select the items to delete securely".into());
        } else {
            self.confirm = Some(Confirm::Secure(paths));
        }
    }

    pub(super) fn run_secure_delete(
        &mut self,
        paths: Vec<PathBuf>,
        context: &ComponentContext<Self>,
    ) {
        context.spawn_background(move |_| {
            let mut errors = Vec::new();
            let mut done = 0;
            for path in &paths {
                match secure_delete::secure_delete(path, 3) {
                    Ok(_) => done += 1,
                    Err(error) => errors.push(format!("{}: {error:#}", path.display())),
                }
            }
            Message::Show(Panel::text(
                "Secure delete",
                format!(
                    "Deleted {done} of {} item(s).\n{}",
                    paths.len(),
                    errors.join("\n")
                ),
            ))
        });
        self.handle(Message::Refresh, context);
    }

    /// Compares the shown folder with the one selected. `both_ways` also copies
    /// the other way round.
    pub(super) fn compare_panel(&mut self, both_ways: bool, context: &ComponentContext<Self>) {
        let left = self.current.clone();
        let right = match (self.selection.len(), self.lead_entry()) {
            (1, Some(entry)) if entry.is_dir => entry.path.clone(),
            _ => {
                self.error = Some("Select one folder to compare with".into());
                return;
            }
        };
        context.spawn_background(move |_| {
            match compare::compare(&left, &right, &compare::Options::default()) {
                Ok(entries) => {
                    let count =
                        |status: Status| entries.iter().filter(|e| e.status == status).count();
                    let (left_only, right_only, differs, same) = (
                        count(Status::LeftOnly),
                        count(Status::RightOnly),
                        count(Status::Differs),
                        count(Status::Same),
                    );
                    let mut body = format!(
                        "Left: {}\nRight: {}\nLeft only: {left_only}, right only: {right_only}, differ: {differs}, same: {same}\n",
                        left.display(),
                        right.display()
                    );
                    for entry in entries.iter().filter(|e| e.status != Status::Same) {
                        let status = match entry.status {
                            Status::LeftOnly => "left only",
                            Status::RightOnly => "right only",
                            Status::Differs => "differs",
                            Status::Same => "same",
                        };
                        body.push_str(&format!("{} ({status})\n", entry.relative.display()));
                    }
                    let changes = left_only + differs + if both_ways { right_only } else { 0 };
                    let action = (changes > 0).then(|| {
                        let label = if both_ways {
                            "Sync both ways"
                        } else {
                            "Copy to the right"
                        };
                        (
                            label,
                            Action::SyncFolders {
                                left: left.clone(),
                                right: right.clone(),
                                entries,
                                both_ways,
                            },
                        )
                    });
                    Message::Show(Panel {
                        title: "Compare folders".into(),
                        body,
                        styled: None,
                        image: None,
                        action,
                    })
                }
                Err(error) => Message::Show(Panel::error("Compare folders", format!("{error:#}"))),
            }
        });
    }

    pub(super) fn preview_panel(&self, context: &ComponentContext<Self>) {
        let path = self.target_path();
        context.spawn_background(move |_| {
            let title = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let preview = preview_of(&path);
            Message::Show(Panel {
                title,
                body: preview.text,
                styled: preview.styled,
                image: preview.image,
                action: None,
            })
        });
    }

    /// Opens the tags and comment of the selected item for editing.
    pub(super) fn library_editor(&mut self) {
        let path = self.target_path();
        self.draft_tags = self.library.tags_of(&path).join(", ");
        self.draft_comment = self.library.comment(&path).unwrap_or("").to_string();
        self.confirm = Some(Confirm::Library(path));
    }

    /// Saves the tags and comment shown in the editor.
    pub(super) fn save_library(&mut self, path: &Path) {
        let tags: Vec<String> = self
            .draft_tags
            .split(',')
            .map(|tag| tag.trim().to_string())
            .filter(|tag| !tag.is_empty())
            .collect();
        let refs: Vec<&str> = tags.iter().map(String::as_str).collect();
        self.library.set_tags(path, &refs);
        self.library.set_comment(path, &self.draft_comment);
        if let Some(file) = &self.library_file
            && let Err(error) = self.library.save(file)
        {
            self.error = Some(format!("{error:#}"));
        }
    }

    /// Adds or removes the shown folder from the bookmarks.
    pub(super) fn toggle_bookmark(&mut self) {
        let path = self.target_path();
        if self.library.bookmarks().contains(&path) {
            self.library.remove_bookmark(&path);
        } else {
            self.library.add_bookmark(&path);
        }
        if let Some(file) = &self.library_file
            && let Err(error) = self.library.save(file)
        {
            self.error = Some(format!("{error:#}"));
        }
    }

    /// The fields of the tag editor.
    pub(super) fn library_fields(&self, context: &Context) -> View {
        let tags_sender = context.sender();
        let comment_sender = context.sender();
        let tags = TextBox::new()
            .text(self.draft_tags.clone())
            .placeholder_text("Tags, separated by commas")
            .on_text_changed(move |text: String| {
                tags_sender.send(Message::Draft(true, text));
            });
        let comment = TextBox::new()
            .text(self.draft_comment.clone())
            .placeholder_text("Comment")
            .on_text_changed(move |text: String| {
                comment_sender.send(Message::Draft(false, text));
            });
        StackPanel::new().spacing(8.0).children((tags, comment))
    }

    pub(super) fn ask_remote(&mut self) {
        self.confirm = Some(Confirm::Remote);
    }

    /// Connects to the address typed in the remote dialog and opens the folder
    /// the address names.
    pub(super) fn connect_remote(&mut self, context: &ComponentContext<Self>) {
        let address = std::mem::take(&mut self.remote_text);
        self.remote = None;
        context.spawn_background(move |_| {
            let connected = (|| -> Result<Browser, String> {
                let parsed = remote::uri::parse(&address).map_err(|e| e.to_string())?;
                let options = ConnectOptions::default_for_user()
                    .ok_or("No user folder to read known hosts from.")?;
                let backend = remote::connect(&parsed, &options).map_err(|e| e.to_string())?;
                let mut browser = Browser::new(backend).map_err(|e| e.to_string())?;
                browser.go_to(&parsed.uri.path).map_err(|e| e.to_string())?;
                Ok(browser)
            })();
            match connected {
                Ok(browser) => Message::RemoteDone(Some(browser), String::new()),
                Err(error) => Message::RemoteDone(None, error),
            }
        });
    }

    /// Runs one job on the open server, off the window thread. The browser is
    /// given back when the job ends.
    pub(super) fn remote_run<F>(&mut self, context: &ComponentContext<Self>, job: F)
    where
        F: FnOnce(&mut Browser, &CancelToken, &mut dyn FnMut(u64)) -> Result<String, RemoteError>
            + Send
            + 'static,
    {
        let Some(mut browser) = self.remote.take() else {
            self.error = Some("Not connected to a server".into());
            return;
        };
        let cancel = CancelToken::new();
        self.remote_cancel = Some(cancel.clone());
        context.spawn_background(move |_| {
            let moved = Arc::new(AtomicU64::new(0));
            let counter = Arc::clone(&moved);
            let mut progress = |bytes: u64| counter.store(bytes, Ordering::Relaxed);
            let message = match job(&mut browser, &cancel, &mut progress) {
                Ok(text) => text,
                Err(error) => error.to_string(),
            };
            let kilobytes = moved.load(Ordering::Relaxed) / 1024;
            let message = if kilobytes > 0 {
                format!("{message} ({kilobytes} KB moved)")
            } else {
                message
            };
            Message::RemoteDone(Some(browser), message)
        });
    }

    /// Takes back the browser after a job and shows its message. The server
    /// dialog opens again so that browsing goes on.
    pub(super) fn remote_done(&mut self, browser: Option<Browser>, message: String) {
        self.remote_listing = browser.as_ref().map(listing).unwrap_or_default();
        self.remote = browser;
        self.remote_cancel = None;
        self.error = (!message.is_empty()).then_some(message);
        if self.remote.is_some() && self.confirm.is_none() {
            self.confirm = Some(Confirm::Remote);
        }
    }

    /// The fields of the server dialog: address, name and the listing.
    pub(super) fn remote_fields(&self, context: &Context) -> View {
        let address_sender = context.sender();
        let name_sender = context.sender();
        let address = TextBox::new()
            .text(self.remote_text.clone())
            .placeholder_text("sftp://user@host/ or ftp://host/ or smb://server/share")
            .on_text_changed(move |text: String| {
                address_sender.send(Message::RemoteText(text));
            });
        let name = TextBox::new()
            .text(self.remote_name.clone())
            .placeholder_text("Name of a folder or file on the server")
            .on_text_changed(move |text: String| {
                name_sender.send(Message::RemoteName(text));
            });
        let listing = ScrollViewer::new().max_height(300.0).content(
            TextBlock::new()
                .text(self.remote_listing.clone())
                .text_wrapping(TextWrapping::Wrap),
        );
        StackPanel::new()
            .spacing(8.0)
            .children((address, name, listing))
    }
}

/// The dialog text of a secure delete question.
pub fn secure_text(count: usize) -> String {
    format!(
        "Overwrite and delete {count} item(s). This cannot be undone. On SSDs and copy-on-write volumes, or where shadow copies exist, old data may remain."
    )
}

/// The open folder of a server and its items, one per line.
fn listing(browser: &Browser) -> String {
    let mut text = format!("{}\n", browser.location());
    for entry in browser.entries() {
        text.push_str(&format!(
            "{}{}\n",
            entry.name,
            if entry.is_dir { "/" } else { "" }
        ));
    }
    text
}

impl FileManager {
    /// The name box of the saved search dialog.
    pub(super) fn saved_search_view(&self, context: &Context) -> View {
        let sender = context.sender();
        let name = TextBox::new()
            .text(self.search_name.clone())
            .placeholder_text("Name of a saved search")
            .on_text_changed(move |text: String| {
                sender.send(Message::SearchName(text));
            });
        name.into()
    }
}

/// The file operations of a job that can run as administrator. Trash and the
/// file creations stay with the window.
pub(super) fn elevated_ops(job: &crate::ops::Job) -> Option<Vec<crate::system::job::Op>> {
    use crate::ops::Job;
    use crate::system::job::Op;
    match job {
        Job::Copy { sources, into } | Job::Move { sources, into } => Some(
            sources
                .iter()
                .filter_map(|source| {
                    let to = into.join(source.file_name()?);
                    Some(if matches!(job, Job::Copy { .. }) {
                        Op::Copy {
                            from: source.clone(),
                            to,
                        }
                    } else {
                        Op::Move {
                            from: source.clone(),
                            to,
                        }
                    })
                })
                .collect(),
        ),
        Job::Delete(paths) => Some(
            paths
                .iter()
                .map(|path| Op::Delete { path: path.clone() })
                .collect(),
        ),
        _ => None,
    }
}

/// Whether the errors of a job say that access was refused.
pub(super) fn access_denied(errors: &[String]) -> bool {
    errors.iter().any(|error| {
        let error = error.to_lowercase();
        error.contains("denied") || error.contains("os error 5")
    })
}
