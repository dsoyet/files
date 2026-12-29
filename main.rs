mod ops;
mod parent;
mod portal;
mod view;

use anyhow::{Context, Result, bail, ensure};
use eframe::egui::{self, Key, Modifiers};
use ops::Entry;
use portal::{Dialog, Mode, Selection};
use std::{
    collections::BTreeSet,
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
};

fn main() -> Result<()> {
    ensure!(
        !rustix::process::geteuid().is_root(),
        "Start Files as the desktop user"
    );
    let args = env::args().skip(1).collect::<Vec<_>>();
    let dialog: Dialog = match args.as_slice() {
        [option] if option == "--portal" => return portal::run(),
        [option] if option == "--picker" => serde_json::from_reader(io::stdin())?,
        [] => Dialog::default(),
        [folder] => Dialog {
            folder: folder.into(),
            ..Dialog::default()
        },
        _ => bail!("Usage: files [DIRECTORY]"),
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("files")
            .with_inner_size([800., 570.])
            .with_min_inner_size([440., 320.]),
        clipboard_shortcuts: false,
        ..Default::default()
    };
    let picker = dialog.mode != Mode::Manage;
    let (send, recv) = std::sync::mpsc::channel();
    eframe::run_native(
        if picker { "Choose files" } else { "Files" },
        options,
        Box::new(move |cc| Ok(Box::new(Files::new(cc, dialog, send)?))),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    if picker {
        serde_json::to_writer(io::stdout(), &recv.try_recv().ok())?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Edit {
    Path,
    File,
    Folder,
    Rename,
    Save,
}
enum Confirm {
    Delete(Vec<Entry>),
    Replace(Entry),
}

struct Files {
    dialog: Dialog,
    parent: Option<parent::Parent>,
    send: std::sync::mpsc::Sender<Selection>,
    folder: PathBuf,
    rows: Vec<Entry>,
    cursor: usize,
    marks: BTreeSet<usize>,
    hidden: bool,
    config: Option<PathBuf>,
    clipboard: Option<(bool, Vec<Entry>)>,
    edit: Option<Edit>,
    text: String,
    focus: bool,
    reveal: bool,
    confirm: Option<Confirm>,
    status: String,
}

impl Files {
    fn new(
        cc: &eframe::CreationContext<'_>,
        dialog: Dialog,
        send: std::sync::mpsc::Sender<Selection>,
    ) -> Result<Self> {
        view::configure(cc)?;
        let parent = parent::attach(cc, &dialog.parent).unwrap_or_else(|e| {
            eprintln!("Cannot attach dialog: {e}");
            None
        });
        let home = PathBuf::from(env::var_os("HOME").context("Missing HOME")?);
        let initial = if dialog.folder.as_os_str().is_empty() {
            &home
        } else {
            &dialog.folder
        };
        let folder = ops::resolve(initial).or_else(|e| {
            if dialog.mode == Mode::Manage {
                Err(e)
            } else {
                ops::resolve(&home)
            }
        })?;
        let config = (dialog.mode == Mode::Manage).then(|| {
            env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| home.join(".config"))
        });
        let hidden = config.as_deref().is_some_and(ops::show_hidden);
        let rows = ops::list(&folder, &dialog, hidden)?;
        let mut files = Self {
            dialog,
            parent,
            send,
            folder,
            rows,
            cursor: 0,
            marks: BTreeSet::new(),
            hidden,
            config,
            clipboard: None,
            edit: None,
            text: String::new(),
            focus: false,
            reveal: false,
            confirm: None,
            status: String::new(),
        };
        if files.dialog.mode == Mode::Save {
            files.begin(Edit::Save)?;
        }
        Ok(files)
    }

    fn current(&self) -> Result<&Entry> {
        self.rows.get(self.cursor).context("No selection")
    }

    fn selection(&self) -> Result<Vec<Entry>> {
        if self.marks.is_empty() {
            return Ok(vec![self.current()?.clone()]);
        }
        Ok(self.marks.iter().map(|i| self.rows[*i].clone()).collect())
    }

    fn navigate(&mut self, folder: &Path, selected: Option<&str>) -> Result<()> {
        let folder = ops::resolve(folder)?;
        let rows = ops::list(&folder, &self.dialog, self.hidden)?;
        self.cursor = selected
            .and_then(|name| rows.iter().position(|item| item.name() == name))
            .unwrap_or_default();
        self.marks.clear();
        self.rows = rows;
        self.folder = folder;
        self.reveal = true;
        Ok(())
    }

    fn reload(&mut self, name: Option<&str>) -> Result<()> {
        self.navigate(&self.folder.clone(), name)
    }

    fn begin(&mut self, edit: Edit) -> Result<()> {
        self.text = match edit {
            Edit::Path => self.folder.display().to_string(),
            Edit::Rename => self.current()?.name().to_owned(),
            Edit::Save => self.dialog.name.clone(),
            _ => String::new(),
        };
        self.edit = Some(edit);
        self.focus = true;
        Ok(())
    }

    fn submit(&mut self, ctx: &egui::Context, edit: Edit) -> Result<()> {
        let value = self.text.clone();
        match edit {
            Edit::Path => {
                let path = self.folder.join(&value);
                if path.is_dir() {
                    return self.navigate(&path, None);
                }
                let name = ops::leaf(
                    path.file_name()
                        .and_then(|s| s.to_str())
                        .context("Invalid name")?,
                )?;
                if name.starts_with('.') {
                    self.hidden = true;
                }
                self.navigate(path.parent().unwrap(), Some(name))?;
                if self.dialog.mode == Mode::Save {
                    self.dialog.name = name.to_owned();
                    return self.save(ctx);
                }
                ensure!(
                    self.current()?.name() == name,
                    "File missing or excluded by filter"
                );
                if self.dialog.mode == Mode::Open {
                    self.accept(ctx, self.selection()?)?;
                }
                Ok(())
            }
            Edit::Save => {
                self.dialog.name = value;
                self.save(ctx)
            }
            Edit::Rename => {
                self.current()?.transfer(&self.folder, &value, true)?;
                self.reload(Some(&value))
            }
            Edit::File | Edit::Folder => {
                ops::create(&self.folder, &value, edit == Edit::Folder)?;
                self.reload(Some(&value))
            }
        }
    }

    fn uri(path: &Path) -> Result<String> {
        Ok(url::Url::from_file_path(path)
            .map_err(|_| anyhow::anyhow!("Invalid path"))?
            .into())
    }

    fn finish(&self, ctx: &egui::Context, uris: Vec<String>) -> Result<()> {
        self.send
            .send((uris, self.dialog.current_filter().cloned()))?;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        Ok(())
    }

    fn accept(&self, ctx: &egui::Context, entries: Vec<Entry>) -> Result<()> {
        ensure!(
            self.dialog.multiple || entries.len() == 1,
            "Choose one item"
        );
        let mut uris = Vec::new();
        for entry in entries {
            ensure!(
                entry.meta.is_dir() == (self.dialog.mode == Mode::Directory),
                "Selection does not match the request"
            );
            entry.validate(false)?;
            uris.push(Self::uri(&entry.path)?);
        }
        self.finish(ctx, uris)
    }

    fn save(&mut self, ctx: &egui::Context) -> Result<()> {
        let name = ops::leaf(&self.dialog.name)?;
        ensure!(
            self.dialog.matches(name),
            "Name does not match filter. Tab changes type"
        );
        let path = self.folder.join(name);
        ensure!(ops::resolve(&self.folder)? == self.folder, "Folder changed");
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                let entry = Entry::load(path)?;
                ensure!(entry.meta.is_file(), "Cannot replace this item");
                entry.validate(true)?;
                self.confirm = Some(Confirm::Replace(entry));
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                use rustix::fs::{Access, access};
                access(&self.folder, Access::WRITE_OK | Access::EXEC_OK)?;
                self.finish(ctx, vec![Self::uri(&path)?])
            }
            Err(e) => Err(e.into()),
        }
    }

    fn launch(&self, browser: bool, path: &Path) -> Result<()> {
        if browser {
            ensure!(html(path), "Select an HTML file");
        }
        Self::spawn(Command::new(if browser {
            "/usr/bin/chromium"
        } else {
            "/usr/bin/zed"
        })
        .arg(Self::uri(path)?))
    }

    fn spawn(command: &mut Command) -> Result<()> {
        let mut child = command.spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    fn enter(&mut self, ctx: &egui::Context, ctrl: bool) -> Result<()> {
        if self.dialog.mode == Mode::Directory && ctrl {
            if self.marks.is_empty() {
                return self.finish(ctx, vec![Self::uri(&ops::resolve(&self.folder)?)?]);
            }
            return self.accept(ctx, self.selection()?);
        }
        if self.dialog.mode == Mode::Open && (!self.marks.is_empty() || ctrl) {
            return self.accept(ctx, self.selection()?);
        }
        if self.dialog.mode == Mode::Save && (ctrl || self.rows.is_empty()) {
            return self.begin(Edit::Save);
        }
        let item = self.current()?.clone();
        item.validate(false)?;
        if item.meta.is_dir() {
            return self.navigate(&item.path, None);
        }
        match self.dialog.mode {
            Mode::Manage if item.path.extension().is_some_and(|ext| {
                ["mp4", "mkv", "webm"].iter().any(|s| ext.eq_ignore_ascii_case(std::ffi::OsStr::new(s)))
            }) => {
                ensure!(item.meta.is_file(), "Select a video file");
                Self::spawn(Command::new("/usr/bin/player").arg(&item.path))
            }
            Mode::Manage => self.launch(html(&item.path), &item.path),
            Mode::Open => self.accept(ctx, vec![item]),
            Mode::Save => {
                self.dialog.name = item.name().to_owned();
                self.begin(Edit::Save)
            }
            Mode::Directory => bail!("Choose a folder"),
        }
    }

    fn key(&mut self, ctx: &egui::Context, key: Key, m: Modifiers) -> Result<()> {
        self.status.clear();
        if self.confirm.is_some() {
            match key {
                Key::Y if !m.ctrl && !m.alt => match self.confirm.take().unwrap() {
                    Confirm::Delete(items) => {
                        for item in items {
                            item.remove()?;
                        }
                        self.reload(None)?;
                    }
                    Confirm::Replace(entry) => {
                        entry.validate(true)?;
                        self.finish(ctx, vec![Self::uri(&entry.path)?])?;
                    }
                },
                Key::Escape | Key::N => self.confirm = None,
                _ => (),
            }
            return Ok(());
        }
        let manager = self.dialog.mode == Mode::Manage;
        match (m.ctrl, key) {
            (_, Key::Escape) | (true, Key::Q) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close)
            }
            (_, Key::ArrowUp) => self.cursor = self.cursor.saturating_sub(1),
            (_, Key::ArrowDown) => {
                self.cursor = (self.cursor + 1).min(self.rows.len().saturating_sub(1))
            }
            (_, Key::Home) => self.cursor = 0,
            (_, Key::End) => self.cursor = self.rows.len().saturating_sub(1),
            (_, Key::Space) if manager || self.dialog.multiple => {
                self.current()?;
                if !self.marks.insert(self.cursor) {
                    self.marks.remove(&self.cursor);
                }
            }
            (_, Key::Enter) => self.enter(ctx, m.ctrl)?,
            (_, Key::Backspace) => {
                let old = self.folder.clone();
                if let Some(parent) = old.parent() {
                    self.navigate(parent, old.file_name().and_then(|s| s.to_str()))?;
                }
            }
            (_, Key::F5) => self.reload(None)?,
            (true, Key::L) => self.begin(Edit::Path)?,
            (true, Key::H) => {
                self.hidden = !self.hidden;
                self.reload(None)?;
                if let Some(config) = &self.config {
                    ops::set_hidden(config, self.hidden)
                        .context("Cannot save visibility setting")?;
                }
            }
            (_, Key::Tab) if !self.dialog.filters.is_empty() => {
                self.dialog.filter = (self.dialog.filter + 1) % self.dialog.filters.len();
                self.reload(None)?;
            }
            (true, Key::S) if self.dialog.mode == Mode::Save => self.begin(Edit::Save)?,
            (true, Key::N) if manager => {
                self.begin(if m.shift { Edit::Folder } else { Edit::File })?
            }
            (_, Key::F2) if manager => self.begin(Edit::Rename)?,
            (true, Key::C | Key::X) if manager => {
                let selected = self.selection()?;
                self.status = format!(
                    "{} items ready to {} with Ctrl+V",
                    selected.len(),
                    if key == Key::X { "move" } else { "copy" }
                );
                self.clipboard = Some((key == Key::X, selected));
            }
            (true, Key::V) if manager => {
                let (cut, items) = self.clipboard.as_ref().context("No files to paste")?;
                for item in items {
                    item.transfer(&self.folder, item.name(), *cut)?;
                }
                let name = items[0].name().to_owned();
                if *cut {
                    self.clipboard = None;
                }
                self.reload(Some(&name))?;
            }
            (_, Key::Delete) if manager => self.confirm = Some(Confirm::Delete(self.selection()?)),
            (true, Key::E | Key::B) if manager => {
                let item = self.current()?;
                item.validate(false)?;
                self.launch(key == Key::B, &item.path)?;
            }
            (true, Key::T) if manager => {
                Self::spawn(Command::new("/usr/bin/terminal").arg(ops::resolve(&self.folder)?))?
            }
            _ => (),
        }
        self.reveal = true;
        Ok(())
    }
}

fn html(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}
