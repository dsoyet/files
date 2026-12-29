//! Attach an exported parent to the winit surface with xdg-foreign v2.
use anyhow::Result;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry::WlRegistry, wl_surface::WlSurface},
};
use wayland_protocols::xdg::foreign::zv2::client::{
    zxdg_imported_v2::ZxdgImportedV2, zxdg_importer_v2::ZxdgImporterV2,
};

struct State;
delegate_noop!(State: ZxdgImporterV2);
delegate_noop!(State: ignore ZxdgImportedV2);
impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut State,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
    }
}

pub struct Parent(ZxdgImportedV2, Connection);

pub fn attach(cc: &eframe::CreationContext<'_>, parent: &str) -> Result<Option<Parent>> {
    let (Some(handle), RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) = (
        parent.strip_prefix("wayland:"),
        cc.display_handle()?.as_raw(),
        cc.window_handle()?.as_raw(),
    ) else {
        return Ok(None);
    };
    // winit owns both objects. Borrow its display only until App::on_exit.
    let (backend, id) = unsafe {
        (
            Backend::from_foreign_display(display.display.as_ptr().cast()),
            ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast())?,
        )
    };
    let conn = Connection::from_backend(backend);
    let surface = WlSurface::from_id(&conn, id)?;
    let (globals, queue) = registry_queue_init::<State>(&conn)?;
    let importer: ZxdgImporterV2 = globals.bind(&queue.handle(), 1..=1, ())?;
    let imported = importer.import_toplevel(handle.to_owned(), &queue.handle(), ());
    imported.set_parent_of(&surface);
    importer.destroy();
    globals.destroy();
    conn.flush()?;
    Ok(Some(Parent(imported, conn)))
}

impl Drop for Parent {
    fn drop(&mut self) {
        self.0.destroy();
        let _ = self.1.flush();
    }
}
