use crate::portal::{Dialog, Mode as Action};
use anyhow::{Context, Result, ensure};
use rustix::fs::{self as sys, CWD, Mode, OFlags, RenameFlags, ResolveFlags};
use std::{
    fs::{self, File, Metadata},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

pub fn leaf(name: &str) -> Result<&str> {
    ensure!(
        !name.is_empty()
            && name != "."
            && name != ".."
            && !name.contains('/')
            && !name.chars().any(char::is_control),
        "Enter a single file name"
    );
    Ok(name)
}

// Anchor operations to open directories. Reject symlinks in every component,
// including when an ancestor has been replaced since listing the directory.
fn directory(path: &Path) -> Result<File> {
    Ok(sys::openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .with_context(|| format!("Cannot open {}", path.display()))?
    .into())
}

fn at(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

pub fn resolve(path: &Path) -> Result<PathBuf> {
    let fd = directory(path)?;
    Ok(fs::read_link(at(&fd))?)
}

// An empty marker records the manager preference without touching picker state.
pub fn show_hidden(config: &Path) -> bool {
    fs::symlink_metadata(config.join("files/show-hidden"))
        .is_ok_and(|m| m.is_file() && m.len() == 0)
}

pub fn set_hidden(config: &Path, enabled: bool) -> Result<()> {
    if show_hidden(config) == enabled {
        return Ok(());
    }
    let folder = config.join("files");
    if enabled {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(config)?;
        if !folder.try_exists()? {
            create(config, "files", true)?;
        }
        create(&folder, "show-hidden", false)?;
    } else {
        let dir = directory(&folder)?;
        fs::remove_file(at(&dir).join("show-hidden"))?;
    }
    Ok(())
}

pub fn create(path: &Path, name: &str, folder: bool) -> Result<()> {
    let dir = directory(path)?;
    let dest = at(&dir).join(leaf(name)?);
    if folder {
        fs::DirBuilder::new().mode(0o700).create(dest)?;
    } else {
        File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(dest)?;
    }
    Ok(())
}

#[derive(Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub meta: Metadata,
}

impl Entry {
    pub fn name(&self) -> &str {
        self.path.file_name().and_then(|s| s.to_str()).unwrap()
    }

    pub fn load(path: PathBuf) -> Result<Self> {
        leaf(
            path.file_name()
                .and_then(|s| s.to_str())
                .context("Invalid file name")?,
        )?;
        let meta = fs::symlink_metadata(&path)?;
        Ok(Self { path, meta })
    }

    fn check(&self, meta: &Metadata) -> Result<()> {
        ensure!(
            self.meta.dev() == meta.dev()
                && self.meta.ino() == meta.ino()
                && self.meta.ctime() == meta.ctime()
                && self.meta.ctime_nsec() == meta.ctime_nsec(),
            "Selection changed. Refresh with F5"
        );
        Ok(())
    }

    fn parent(&self) -> Result<File> {
        let parent = directory(self.path.parent().unwrap())?;
        self.check(&fs::symlink_metadata(at(&parent).join(self.name()))?)?;
        Ok(parent)
    }

    fn open(&self, flags: OFlags) -> Result<File> {
        ensure!(self.meta.is_file(), "Select a regular file");
        let file: File = sys::openat2(
            CWD,
            &self.path,
            flags | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?
        .into();
        self.check(&file.metadata()?)?;
        Ok(file)
    }

    pub fn validate(&self, write: bool) -> Result<()> {
        if self.meta.is_dir() {
            self.check(&directory(&self.path)?.metadata()?)
        } else {
            self.open(if write {
                OFlags::WRONLY
            } else {
                OFlags::RDONLY
            })?;
            Ok(())
        }
    }

    pub fn remove(&self) -> Result<()> {
        let parent = self.parent()?;
        let path = at(&parent).join(self.name());
        if self.meta.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    pub fn transfer(&self, folder: &Path, name: &str, cut: bool) -> Result<()> {
        let name = leaf(name)?;
        ensure!(
            !folder.starts_with(&self.path),
            "Cannot put a folder inside itself"
        );
        let dest = directory(folder)?;
        if cut {
            let source = self.parent()?;
            sys::renameat_with(source, self.name(), dest, name, RenameFlags::NOREPLACE)?;
        } else if self.meta.is_dir() {
            let source = directory(&self.path)?;
            self.check(&source.metadata()?)?;
            let target = folder.join(name);
            fs::DirBuilder::new()
                .mode(0o700)
                .create(at(&dest).join(name))?;
            for child in fs::read_dir(at(&source))? {
                let path = self.path.join(child?.file_name());
                let entry = Self::load(path)?;
                entry.transfer(&target, entry.name(), false)?;
            }
        } else {
            let mut source = self.open(OFlags::RDONLY)?;
            let mut target = File::options()
                .create_new(true)
                .write(true)
                .mode(self.meta.mode() & 0o700)
                .open(at(&dest).join(name))?;
            io::copy(&mut source, &mut target)?;
        }
        Ok(())
    }
}

pub fn list(path: &Path, dialog: &Dialog, hidden: bool) -> Result<Vec<Entry>> {
    let dir = directory(path)?;
    let mut entries = Vec::new();
    for item in fs::read_dir(at(&dir))? {
        let Ok(name) = item?.file_name().into_string() else {
            continue;
        };
        if leaf(&name).is_err() || (!hidden && name.starts_with('.')) {
            continue;
        }
        let meta = fs::symlink_metadata(at(&dir).join(&name))?;
        if dialog.mode == Action::Manage
            || meta.is_dir()
            || (dialog.mode != Action::Directory && meta.is_file() && dialog.matches(&name))
        {
            entries.push(Entry {
                path: path.join(name),
                meta,
            });
        }
    }
    entries.sort_unstable_by(|a, b| a.name().cmp(b.name()));
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn file_operations() -> Result<()> {
        for invalid in ["", "..", ".", "/absolute", "a/b"] {
            assert!(leaf(invalid).is_err());
        }
        let base = std::env::temp_dir().join(format!("files-{}", std::process::id()));
        fs::create_dir(&base)?;
        let result = exercise(&base);
        fs::remove_dir_all(&base)?;
        result
    }

    fn exercise(dir: &Path) -> Result<()> {
        create(dir, "项目", true)?;
        let subdir = dir.join("项目");
        create(dir, "文档.Txt", false)?;
        fs::write(dir.join("文档.Txt"), b"original")?;
        let item = Entry::load(dir.join("文档.Txt"))?;
        item.transfer(&subdir, "copy.txt", false)?;
        assert_eq!(fs::read(subdir.join("copy.txt"))?, b"original");
        assert!(item.transfer(&subdir, "copy.txt", true).is_err());
        assert!(item.transfer(&subdir, "copy.txt", false).is_err());
        item.transfer(&subdir, "moved", true)?;
        assert!(item.remove().is_err());
        assert!(!show_hidden(&subdir));
        set_hidden(&subdir, true)?;
        assert!(show_hidden(&subdir));
        set_hidden(&subdir, false)?;
        assert!(!show_hidden(&subdir));
        fs::remove_dir(subdir.join("files"))?;
        let moved = Entry::load(subdir.join("moved"))?;
        moved.transfer(&subdir, "renamed", true)?;
        symlink(&subdir, dir.join("link"))?;
        assert!(create(&dir.join("link"), "unsafe", false).is_err());
        let link = Entry::load(dir.join("link"))?;
        assert!(link.transfer(&subdir, "unsafe", false).is_err());
        link.remove()?;
        assert_eq!(fs::read(subdir.join("renamed"))?, b"original");
        let filter = Dialog {
            mode: Action::Open,
            filters: vec![("Text".into(), vec![(0, "*.[tT][xX][tT]".into())])],
            ..Default::default()
        };
        assert!(filter.matches("文档.Txt"));
        assert_eq!(list(&subdir, &filter, false)?.len(), 1);
        Entry::load(subdir)?.remove()?;
        assert!(list(dir, &Dialog::default(), true)?.is_empty());
        Ok(())
    }
}
