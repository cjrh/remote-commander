//! System tray icon (StatusNotifierItem over D-Bus, via `ksni`). No GTK.
//!
//! [`events`] is an iced subscription stream. It reports whether a tray host
//! (panel) is present, and forwards the menu's Open/Quit clicks. It re-registers
//! the icon when the tray host restarts or appears after the app started.
//! See reference/tray.md for the matching `main.rs` wiring.

use iced::futures::{SinkExt, Stream, StreamExt, channel::mpsc as stream_channel};
use ksni::{Tray, TrayMethods, menu::StandardItem};
use tokio::sync::mpsc;
use zbus::fdo::DBusProxy;

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ICON_SIZE: usize = 32;
// packaging/remote-commander.svg rasterized to 32x32, in network-order ARGB for StatusNotifierItem.
const ICON: &[u8; ICON_SIZE * ICON_SIZE * 4] =
    include_bytes!("../packaging/remote-commander-tray.argb");

#[derive(Debug, Clone, Copy)]
pub(crate) enum Event {
    Availability(bool),
    Open,
    Quit,
}

pub(crate) fn events() -> impl Stream<Item = Event> {
    iced::stream::channel(8, async |mut output| {
        let _ = watch(&mut output).await;
        let _ = output.send(Event::Availability(false)).await;
    })
}

async fn watch(output: &mut stream_channel::Sender<Event>) -> zbus::Result<()> {
    let connection = zbus::Connection::session().await?;
    let bus = DBusProxy::new(&connection).await?;
    let mut owner_changes = bus
        .receive_name_owner_changed_with_args(&[(0, WATCHER)])
        .await?;
    let (actions, mut incoming) = mpsc::channel(8);

    // Subscribe first so enabling the desktop tray during startup is also detected.
    let mut service = TrayItem(actions.clone()).spawn().await.ok();
    let mut event = Event::Availability(service.is_some());
    while output.send(event).await.is_ok() {
        event = tokio::select! {
            Some(action) = incoming.recv() => action,
            change = owner_changes.next() => {
                if let Some(handle) = service.take() {
                    handle.shutdown().await;
                }
                let Some(change) = change else { break };
                if change.args()?.new_owner().is_some() {
                    service = TrayItem(actions.clone()).spawn().await.ok();
                }
                Event::Availability(service.is_some())
            }
        };
    }

    if let Some(handle) = service {
        handle.shutdown().await;
    }
    Ok(())
}

struct TrayItem(mpsc::Sender<Event>);

impl Tray for TrayItem {
    fn id(&self) -> String {
        "remote-commander".into()
    }

    fn title(&self) -> String {
        "Remote Commander".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![ksni::Icon {
            width: ICON_SIZE as i32,
            height: ICON_SIZE as i32,
            data: ICON.to_vec(),
        }]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.0.try_send(Event::Open);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Open Remote Commander".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.0.try_send(Event::Open);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.0.try_send(Event::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}
