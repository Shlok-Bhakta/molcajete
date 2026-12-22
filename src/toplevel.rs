//! The compositor's windows, straight through the wlr foreign-toplevel
//! protocol on a Wayland connection of its own: following the list as it
//! changes (`follow`), asking a window to come forward, close, minimize or go
//! full screen (`act`, what `wlrctl toplevel` does), asking the very one of
//! the list (`ask`), and taking a window out of full screen, which `wlrctl`
//! cannot do. It only reaches the compositor this copy runs in.

use std::{
    os::fd::AsRawFd,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, backend::ObjectId, event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_seat::WlSeat},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, State, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

/// The windows the compositor listed, with their app ids and titles once
/// known, and whether they are full screen.
#[derive(Default)]
struct Toplevels {
    found: Vec<(ZwlrForeignToplevelHandleV1, Option<String>, Option<String>, bool)>,
}

impl Dispatch<WlSeat, ()> for Toplevels {
    fn event(_: &mut Self, _: &WlSeat, _: <WlSeat as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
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
            state.found.push((toplevel, None, None, false));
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
        // A window that closed while the list was read is no match.
        if let zwlr_foreign_toplevel_handle_v1::Event::Closed = event {
            state.found.retain(|(known, ..)| known.id() != handle.id());
            handle.destroy();
            return;
        }
        let Some(found) = state.found.iter_mut().find(|(known, ..)| known.id() == handle.id()) else { return };
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => found.1 = Some(app_id),
            zwlr_foreign_toplevel_handle_v1::Event::Title { title } => found.2 = Some(title),
            zwlr_foreign_toplevel_handle_v1::Event::State { state } => found.3 = has(&state, State::Fullscreen),
            _ => {}
        }
    }
}

/// Whether a window of app id `id` is one of `app_id`'s: Steam's go by either
/// of its names.
fn named(id: &str, app_id: &str) -> bool {
    id == app_id || (crate::steam::own_window(id) && crate::steam::own_window(app_id))
}

/// Whether a window's `states`, as the compositor sends them, have `wanted`.
fn has(states: &[u8], wanted: State) -> bool {
    states.as_chunks::<4>().0.iter().any(|bytes| u32::from_ne_bytes(*bytes) == wanted as u32)
}

/// Puts the windows of `app_id` in full screen (`true`), or out of it and
/// filling the screen instead (`false`). On a thread of its own: it waits
/// for the compositor twice.
pub fn set_fullscreen(app_id: &'static str, fullscreen: bool) {
    std::thread::spawn(move || {
        if let Err(error) = apply(|id, _| id == app_id, fullscreen) {
            eprintln!("molcajete: could not change {app_id}'s window: {error}");
        }
    });
}

/// Takes the windows of these apps that are full screen out of it, for the
/// desktop. Waits for the compositor.
pub fn end_fullscreen(app_ids: &[String]) {
    if let Err(error) = apply(|id, full| full && app_ids.iter().any(|app| app == id), false) {
        eprintln!("molcajete: could not take the windows out of full screen: {error}");
    }
}

/// For the windows `which` picks, by app id and whether they are full screen.
fn apply(which: impl Fn(&str, bool) -> bool, fullscreen: bool) -> Result<(), String> {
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
    for (window, ..) in state.found.iter().filter(|(_, id, _, full)| id.as_deref().is_some_and(|id| which(id, *full))) {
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

/// What `act` asks of a window: the requests `wlrctl toplevel` makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Focus,
    Close,
    Minimize,
    Fullscreen,
}

impl Action {
    /// The same request as a `wlrctl toplevel` action.
    pub fn wlrctl(self) -> &'static str {
        match self {
            Action::Focus => "focus",
            Action::Close => "close",
            Action::Minimize => "minimize",
            Action::Fullscreen => "fullscreen",
        }
    }
}

/// Asks the first window of `app_id` (with `title`, when given) to come to
/// the front, close, minimize or go full screen, as `wlrctl toplevel` would.
/// Waits for the
/// compositor, so not on the interface thread, but never longer than
/// `limit`: a compositor that stops answering has its connection shut.
/// `Ok(false)` when no window matches or `go` says no just before the
/// request; an error when the compositor does not list windows, did not
/// answer in time, or cannot be reached by name.
pub fn act(action: Action, app_id: &str, title: Option<&str>, limit: Duration, go: fn() -> bool) -> Result<bool, String> {
    // A connection handed down by the parent belongs to it; a fresh one by
    // name could reach another compositor.
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        return Err("the Wayland connection was handed down".to_string());
    }
    let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
    let socket = match std::path::Path::new(&display) {
        path if path.is_absolute() => path.to_path_buf(),
        name => std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or("no runtime folder")?).join(name),
    };
    act_via(&socket, action, app_id, title, limit, go)
}

fn act_via(socket: &std::path::Path, action: Action, app_id: &str, title: Option<&str>, limit: Duration, go: fn() -> bool) -> Result<bool, String> {
    let stream = connect_now(socket)?;
    // Kept to shut the connection from here if the compositor hangs: the
    // waiting thread then wakes, fails and drops it.
    let shut = stream.try_clone().map_err(|error| error.to_string())?;
    let (app_id, title) = (app_id.to_string(), title.map(str::to_string));
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(act_on(stream, action, &app_id, title.as_deref(), go));
    });
    receive.recv_timeout(limit).unwrap_or_else(|_| {
        let _ = shut.shutdown(std::net::Shutdown::Both);
        Err("the compositor did not answer".to_string())
    })
}

/// Connects without waiting: a compositor too busy to take the connection
/// (its queue full) is an error at once, not a wait with no end.
fn connect_now(socket: &std::path::Path) -> Result<std::os::unix::net::UnixStream, String> {
    use std::os::{fd::FromRawFd, unix::ffi::OsStrExt};
    let path = socket.as_os_str().as_bytes();
    // SAFETY: plain socket calls on a descriptor owned here; the address is
    // zeroed and filled within its bounds.
    unsafe {
        let mut address: libc::sockaddr_un = std::mem::zeroed();
        if path.len() >= address.sun_path.len() {
            return Err("socket path too long".to_string());
        }
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (to, from) in address.sun_path.iter_mut().zip(path) {
            *to = *from as libc::c_char;
        }
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // Owned from here, so every return below closes it.
        let stream = std::os::unix::net::UnixStream::from_raw_fd(fd);
        let size = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
        if libc::connect(fd, (&address as *const libc::sockaddr_un).cast(), size) != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        stream.set_nonblocking(false).map_err(|error| error.to_string())?;
        Ok(stream)
    }
}

fn act_on(stream: std::os::unix::net::UnixStream, action: Action, app_id: &str, title: Option<&str>, go: fn() -> bool) -> Result<bool, String> {
    let connection = Connection::from_socket(stream).map_err(|error| error.to_string())?;
    let (globals, mut queue) = registry_queue_init::<Toplevels>(&connection).map_err(|error| error.to_string())?;
    let handle = queue.handle();
    // Full screen came with version 2.
    let lowest = if action == Action::Fullscreen { 2 } else { 1 };
    let manager: ZwlrForeignToplevelManagerV1 =
        globals.bind(&handle, lowest..=3, ()).map_err(|_| "the compositor does not list windows".to_string())?;
    let seat: WlSeat = globals.bind(&handle, 1..=1, ()).map_err(|_| "no seat".to_string())?;
    let mut state = Toplevels::default();
    // Once for the windows, once more for their names.
    for _ in 0..2 {
        queue.roundtrip(&mut state).map_err(|error| error.to_string())?;
    }
    let mut found = state
        .found
        .iter()
        .filter(|(_, id, name, _)| {
            id.as_deref().is_some_and(|id| named(id, app_id)) && title.is_none_or(|title| name.as_deref() == Some(title))
        })
        .map(|(window, ..)| window)
        .peekable();
    // Asked again just before the request, which may come seconds after the
    // caller decided.
    let activated = found.peek().is_some() && go();
    if activated {
        // As wlrctl does: the first window comes forward; every one closes,
        // minimizes or goes full screen.
        match action {
            Action::Focus => found.next().into_iter().for_each(|window| window.activate(&seat)),
            Action::Close => found.for_each(|window| window.close()),
            Action::Minimize => found.for_each(|window| window.set_minimized()),
            Action::Fullscreen => found.for_each(|window| window.set_fullscreen(None)),
        }
    }
    manager.stop();
    queue.roundtrip(&mut state).map_err(|error| error.to_string())?;
    Ok(activated)
}

/// One window as the compositor describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Toplevel {
    /// This window's own number, never given to another while this
    /// connection lasts (the protocol's object ids are reused).
    pub id: u64,
    pub app_id: String,
    pub title: String,
    pub active: bool,
    pub minimized: bool,
    pub fullscreen: bool,
}

/// What `ask` needs of the windows `follow` lists: each one's number and
/// handle, and the seat that brings one forward.
struct Listed {
    windows: Vec<(u64, ZwlrForeignToplevelHandleV1)>,
    seat: Option<WlSeat>,
}

static LISTED: Mutex<Listed> = Mutex::new(Listed { windows: Vec::new(), seat: None });

fn listed() -> MutexGuard<'static, Listed> {
    LISTED.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Asks the window with this `Toplevel::id`, which another may have the app
/// id and title of too. False when it has closed. Waits for nothing.
pub fn ask(id: u64, action: Action) -> bool {
    let listed = listed();
    let Some((_, window)) = listed.windows.iter().find(|(known, _)| *known == id) else { return false };
    match (action, &listed.seat) {
        (Action::Focus, Some(seat)) => window.activate(seat),
        (Action::Focus, None) => return false,
        (Action::Close, _) => window.close(),
        (Action::Minimize, _) => window.set_minimized(),
        (Action::Fullscreen, _) => window.set_fullscreen(None),
    }
    // Sent now, not when the thread that follows them next writes.
    window.backend().upgrade().is_some_and(|backend| Connection::from_backend(backend).flush().is_ok())
}

/// The windows being followed, oldest first, and whether the list changed
/// since it was last handed on. Each window's changes are gathered in
/// `pending` and only shown once the compositor says the batch is done.
#[derive(Default)]
struct Following {
    windows: Vec<Followed>,
    changed: bool,
    finished: bool,
    /// How many windows have been listed so far: each one's `id`.
    listed: u64,
}

struct Followed {
    id: ObjectId,
    /// As of the last finished batch; `None` before the first.
    shown: Option<Toplevel>,
    pending: Toplevel,
}

impl Dispatch<WlSeat, ()> for Following {
    fn event(_: &mut Self, _: &WlSeat, _: <WlSeat as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Following {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for Following {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                state.listed += 1;
                let pending = Toplevel { id: state.listed, ..Toplevel::default() };
                state.windows.push(Followed { id: toplevel.id(), shown: None, pending });
                listed().windows.push((state.listed, toplevel));
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => state.finished = true,
            _ => {}
        }
    }

    event_created_child!(Following, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for Following {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Event;
        let id = handle.id();
        if let Event::Closed = event {
            state.windows.retain(|followed| followed.id != id);
            state.changed = true;
            listed().windows.retain(|(_, window)| window.id() != id);
            handle.destroy();
            return;
        }
        let Some(followed) = state.windows.iter_mut().find(|followed| followed.id == id) else { return };
        let window = &mut followed.pending;
        match event {
            Event::AppId { app_id } => window.app_id = app_id,
            Event::Title { title } => window.title = title,
            Event::State { state: states } => {
                window.active = has(&states, State::Activated);
                window.minimized = has(&states, State::Minimized);
                window.fullscreen = has(&states, State::Fullscreen);
            }
            // A window's changes come in a batch that ends here.
            Event::Done => {
                followed.shown = Some(followed.pending.clone());
                state.changed = true;
            }
            _ => {}
        }
    }
}

/// Follows the compositor's windows: `each` hears the list (oldest first)
/// as soon as it changes, with `false`, and every `tick` anyway, with
/// `true`. Returns when `each` returns false, or with an error when the
/// compositor does not offer the protocol or the connection fails.
pub fn follow(tick: Duration, mut each: impl FnMut(&[Toplevel], bool) -> bool) -> Result<(), String> {
    let connection = Connection::connect_to_env().map_err(|error| error.to_string())?;
    let (globals, mut queue) = registry_queue_init::<Following>(&connection).map_err(|error| error.to_string())?;
    let handle = queue.handle();
    let _manager: ZwlrForeignToplevelManagerV1 =
        globals.bind(&handle, 1..=3, ()).map_err(|_| "the compositor does not list windows".to_string())?;
    *listed() = Listed { windows: Vec::new(), seat: globals.bind(&handle, 1..=1, ()).ok() };
    let mut state = Following::default();
    // Once for the windows, once more for their names and states.
    for _ in 0..2 {
        queue.roundtrip(&mut state).map_err(|error| error.to_string())?;
    }
    let list = |state: &Following| state.windows.iter().filter_map(|followed| followed.shown.clone()).collect::<Vec<_>>();
    if !each(&list(&state), false) {
        return Ok(());
    }
    state.changed = false;
    let mut next_tick = Instant::now() + tick;
    loop {
        queue.dispatch_pending(&mut state).map_err(|error| error.to_string())?;
        if state.finished {
            return Err("the compositor stopped listing windows".into());
        }
        if std::mem::take(&mut state.changed) && !each(&list(&state), false) {
            return Ok(());
        }
        let now = Instant::now();
        if now >= next_tick {
            next_tick = now + tick;
            if !each(&list(&state), true) {
                return Ok(());
            }
        }
        queue.flush().map_err(|error| error.to_string())?;
        let Some(guard) = queue.prepare_read() else { continue };
        let wait = next_tick.saturating_duration_since(Instant::now());
        let mut poll = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut poll, 1, wait.as_millis().min(i32::MAX as u128) as i32) };
        if ready > 0 {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.to_string()),
            }
        }
    }
}

#[cfg(test)]
mod activate_tests {
    use super::*;

    #[test]
    fn a_compositor_that_never_answers_is_given_up_on_in_time() {
        let dir = std::env::temp_dir().join(format!("molcajete-activate-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let socket = dir.join("wayland-hung");
        let _ = std::fs::remove_file(&socket);
        // Accepts and then says nothing, as a compositor that hangs would.
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let held = std::thread::spawn(move || listener.accept().map(|(stream, _)| stream));
        let started = Instant::now();
        let answer = act_via(&socket, Action::Focus, "mpv", None, Duration::from_millis(300), || true);
        assert!(answer.is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_compositor_too_busy_to_take_the_connection_is_an_error_at_once() {
        let dir = std::env::temp_dir().join(format!("molcajete-busy-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let socket = dir.join("wayland-busy");
        let _ = std::fs::remove_file(&socket);
        // Never accepts: its queue fills, as a hung compositor's would.
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let started = Instant::now();
        let mut held = Vec::new();
        let refused = (0..10_000).find_map(|_| match connect_now(&socket) {
            Ok(stream) => {
                held.push(stream);
                None
            }
            Err(error) => Some(error),
        });
        assert!(refused.is_some(), "the queue never filled");
        assert!(started.elapsed() < Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
