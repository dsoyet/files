use anyhow::{Result, ensure};
use futures_lite::{future, io::AsyncWriteExt};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::PathBuf, process::Stdio};
use zbus::{
    Connection, fdo, interface,
    message::Header,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

const ROOT: &str = "/org/freedesktop/portal/desktop";
type Options = HashMap<String, OwnedValue>;
pub type Filter = (String, Vec<(u32, String)>);
pub type Selection = (Vec<String>, Option<Filter>);

#[derive(Serialize, Deserialize, Clone, Copy, Default, PartialEq)]
pub enum Mode {
    #[default]
    Manage,
    Open,
    Directory,
    Save,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Dialog {
    pub mode: Mode,
    pub parent: String,
    pub title: String,
    pub folder: PathBuf,
    pub name: String,
    pub multiple: bool,
    pub filters: Vec<Filter>,
    pub filter: usize,
}

impl Dialog {
    pub fn current_filter(&self) -> Option<&Filter> {
        self.filters.get(self.filter)
    }
    pub fn matches(&self, name: &str) -> bool {
        self.current_filter().is_none_or(|(_, patterns)| {
            patterns.iter().any(|(kind, pattern)| match kind {
                0 => pattern == "*.*" || glob::Pattern::new(pattern).is_ok_and(|p| p.matches(name)),
                1 => mime_guess::from_path(name).iter_raw().any(|mime| {
                    mime == pattern
                        || pattern
                            .strip_suffix('*')
                            .is_some_and(|s| mime.starts_with(s))
                }),
                _ => false,
            })
        })
    }
}

struct Portal;
struct Request {
    sender: String,
    stop: async_channel::Sender<()>,
}

#[interface(name = "org.freedesktop.portal.Request")]
impl Request {
    fn close(&self, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        if header.sender().map(|s| s.as_str()) != Some(&self.sender) {
            return Err(fdo::Error::AccessDenied("Not your request".into()));
        }
        let _ = self.stop.try_send(());
        Ok(())
    }
}

#[interface(name = "org.freedesktop.portal.FileChooser")]
impl Portal {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        3
    }

    async fn open_file(
        &self,
        parent_window: String,
        title: String,
        options: Options,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> fdo::Result<OwnedObjectPath> {
        request(bus, header, parent_window, title, options, false).await
    }

    async fn save_file(
        &self,
        parent_window: String,
        title: String,
        options: Options,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] bus: &Connection,
    ) -> fdo::Result<OwnedObjectPath> {
        request(bus, header, parent_window, title, options, true).await
    }
}

fn take<T: TryFrom<OwnedValue>>(options: &mut Options, key: &str) -> fdo::Result<Option<T>> {
    options
        .remove(key)
        .map(|v| T::try_from(v).map_err(|_| fdo::Error::InvalidArgs(key.into())))
        .transpose()
}

async fn request(
    bus: &Connection,
    header: Header<'_>,
    parent: String,
    title: String,
    mut options: Options,
    save: bool,
) -> fdo::Result<OwnedObjectPath> {
    let caller = header
        .sender()
        .ok_or_else(|| fdo::Error::AccessDenied("Missing sender".into()))?;
    let uid = fdo::DBusProxy::new(bus)
        .await?
        .get_connection_unix_user(caller.clone().into())
        .await?;
    if uid == 0 || uid != rustix::process::geteuid().as_raw() {
        return Err(fdo::Error::AccessDenied("Requires the desktop user".into()));
    }
    let sender = caller.to_string();
    let id = sender.trim_start_matches(':').replace('.', "_");
    let token = take::<String>(&mut options, "handle_token")?
        .unwrap_or_else(|| header.primary().serial_num().to_string());
    if token.is_empty()
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(fdo::Error::InvalidArgs("Invalid handle token".into()));
    }
    let path = OwnedObjectPath::try_from(format!("{ROOT}/request/{id}/{token}"))
        .map_err(|_| fdo::Error::InvalidArgs("Invalid request path".into()))?;
    let filters = take::<Vec<Filter>>(&mut options, "filters")?.unwrap_or_default();
    let current = take::<Filter>(&mut options, "current_filter")?;
    let filter = filters
        .iter()
        .position(|v| Some(v) == current.as_ref())
        .unwrap_or(0);
    let folder = take::<Vec<u8>>(&mut options, "current_folder")?
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|s| PathBuf::from(s.trim_end_matches('\0')))
        .unwrap_or_default();
    let mode = if save {
        Mode::Save
    } else if take(&mut options, "directory")?.unwrap_or(false) {
        Mode::Directory
    } else {
        Mode::Open
    };
    let dialog = Dialog {
        parent,
        title,
        folder,
        mode,
        filters,
        filter,
        multiple: !save && take(&mut options, "multiple")?.unwrap_or(false),
        name: take(&mut options, "current_name")?.unwrap_or_default(),
    };
    let (stop, cancel) = async_channel::bounded(1);
    let request = Request {
        sender: sender.clone(),
        stop,
    };
    if !bus.object_server().at(path.clone(), request).await? {
        return Err(fdo::Error::InvalidArgs("Request already active".into()));
    }

    // Run each native event loop in its own process. Close drops and reaps it.
    let handle = path.clone();
    let conn = bus.clone();
    bus.executor()
        .spawn(
            async move {
                let response = future::race(async { Some(pick(dialog).await) }, async {
                    let _ = cancel.recv().await;
                    None
                })
                .await;
                if let Some(response) = response {
                    let mut results = HashMap::new();
                    let code = match response {
                        Ok(Some((uris, filter))) => {
                            results.insert("uris", Value::from(uris));
                            if let Some(filter) = filter {
                                results.insert("current_filter", Value::from(filter));
                            }
                            0u32
                        }
                        Ok(None) => 1,
                        Err(error) => {
                            eprintln!("Picker failed: {error:#}");
                            2
                        }
                    };
                    // A broadcast here would disclose the selected paths.
                    if let Err(error) = conn
                        .emit_signal(
                            Some(sender.as_str()),
                            handle.as_str(),
                            "org.freedesktop.portal.Request",
                            "Response",
                            &(code, results),
                        )
                        .await
                    {
                        eprintln!("Response failed: {error}");
                    }
                }
                let _ = conn.object_server().remove::<Request, _>(handle).await;
            },
            "file picker",
        )
        .detach();
    Ok(path)
}

async fn pick(dialog: Dialog) -> Result<Option<Selection>> {
    let mut child = async_process::Command::new(std::env::current_exe()?)
        .arg("--picker")
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&dialog)?)
        .await?;
    let output = child.output().await?;
    ensure!(output.status.success(), "{}", output.status);
    Ok(serde_json::from_slice(&output.stdout)?)
}

pub fn run() -> Result<()> {
    future::block_on(async {
        let bus = Connection::session().await?;
        bus.object_server().at(ROOT, Portal).await?;
        bus.request_name("org.freedesktop.portal.Desktop").await?;
        future::pending::<()>().await;
        Ok(())
    })
}
