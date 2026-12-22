//! Whether anyone is at the keyboard or mouse, as the compositor tells it
//! (the ext-idle-notify protocol). It counts as someone there while an app
//! says its video is playing, and the mouse the controller becomes counts
//! too. Controllers themselves do not: input.rs knows those.

use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_seat::WlSeat},
};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};

struct Told(UnboundedSender<bool>);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Told {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlSeat, ()> for Told {
    fn event(_: &mut Self, _: &WlSeat, _: <WlSeat as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtIdleNotifierV1, ()> for Told {
    fn event(_: &mut Self, _: &ExtIdleNotifierV1, _: <ExtIdleNotifierV1 as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtIdleNotificationV1, ()> for Told {
    fn event(told: &mut Self, _: &ExtIdleNotificationV1, event: ext_idle_notification_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let _ = match event {
            ext_idle_notification_v1::Event::Idled => told.0.unbounded_send(true),
            ext_idle_notification_v1::Event::Resumed => told.0.unbounded_send(false),
            _ => return,
        };
    }
}

/// Says `true` once nobody has touched a keyboard or a mouse for `after`,
/// and `false` as soon as someone does again. Never anything where the
/// compositor cannot tell: someone is taken to be there.
pub fn watch(after: Duration) -> UnboundedReceiver<bool> {
    let (send, receive) = unbounded();
    let spawned = std::thread::Builder::new().name("seat".into()).spawn(move || {
        let last = send.clone();
        if let Err(error) = follow(after, send) {
            eprintln!("molcajete: cannot tell whether anyone is at the keyboard or mouse: {error}");
        }
        let _ = last.unbounded_send(false);
    });
    if let Err(error) = spawned {
        eprintln!("molcajete: could not start the seat thread: {error}");
    }
    receive
}

fn follow(after: Duration, send: UnboundedSender<bool>) -> Result<(), String> {
    let connection = Connection::connect_to_env().map_err(|error| error.to_string())?;
    let (globals, mut queue) = registry_queue_init::<Told>(&connection).map_err(|error| error.to_string())?;
    let handle = queue.handle();
    let notifier: ExtIdleNotifierV1 = globals.bind(&handle, 1..=1, ()).map_err(|_| "the compositor does not say".to_string())?;
    let seat: WlSeat = globals.bind(&handle, 1..=1, ()).map_err(|_| "no seat".to_string())?;
    let _notification = notifier.get_idle_notification(after.as_millis() as u32, &seat, &handle, ());
    let mut told = Told(send);
    while !told.0.is_closed() {
        queue.blocking_dispatch(&mut told).map_err(|error| error.to_string())?;
    }
    Ok(())
}
