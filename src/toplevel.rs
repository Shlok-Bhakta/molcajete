//! Taking a window out of full screen, which `wlrctl` cannot do: straight
//! through the wlr foreign-toplevel protocol, on a Wayland connection of its
//! own. Like `wlrctl`, it only reaches the compositor this copy runs in.

use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

/// The windows the compositor listed, with their app ids once known.
#[derive(Default)]
struct Toplevels {
    found: Vec<(ZwlrForeignToplevelHandleV1, Option<String>)>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Toplevels {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for Toplevels {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
            state.found.push((toplevel, None));
        }
    }

    event_created_child!(Toplevels, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for Toplevels {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } = event
            && let Some(found) = state.found.iter_mut().find(|(known, _)| known.id() == handle.id())
        {
            found.1 = Some(app_id);
        }
    }
}

/// Puts the windows of `app_id` in full screen (`true`), or out of it and
/// filling the screen instead (`false`). On a thread of its own: it waits
/// for the compositor twice.
pub fn set_fullscreen(app_id: &'static str, fullscreen: bool) {
    std::thread::spawn(move || {
        if let Err(error) = apply(app_id, fullscreen) {
            eprintln!("molcajete: could not change {app_id}'s window: {error}");
        }
    });
}

fn apply(app_id: &str, fullscreen: bool) -> Result<(), String> {
    let connection = Connection::connect_to_env().map_err(|error| error.to_string())?;
    let (globals, mut queue) = registry_queue_init::<Toplevels>(&connection).map_err(|error| error.to_string())?;
    let handle = queue.handle();
    // Full screen on and off came with version 2.
    let manager: ZwlrForeignToplevelManagerV1 =
        globals.bind(&handle, 2..=3, ()).map_err(|_| "the compositor does not list windows".to_string())?;
    let mut state = Toplevels::default();
    // Once for the windows, once more for their names.
    for _ in 0..2 {
        queue.roundtrip(&mut state).map_err(|error| error.to_string())?;
    }
    for (window, _) in state.found.iter().filter(|(_, id)| id.as_deref() == Some(app_id)) {
        if fullscreen {
            window.set_fullscreen(None);
        } else {
            window.unset_fullscreen();
            window.set_maximized();
        }
    }
    manager.stop();
    queue.roundtrip(&mut state).map_err(|error| error.to_string())?;
    Ok(())
}
