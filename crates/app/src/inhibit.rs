//! Keep the screen awake while the app runs.
//!
//! Tries org.gnome.SessionManager (GNOME), org.cinnamon.SessionManager (Cinnamon), then the
//! freedesktop org.freedesktop.ScreenSaver interface (KDE Plasma and others).
//!
//! The inhibit lasts as long as the D-Bus connection stays open, so a background
//! thread owns the connection for the app's lifetime. Dropping the guard tells the
//! thread to call Uninhibit and exit.

use std::{sync::mpsc, thread, time::Duration};
use tokio::sync::oneshot;
use zbus::{Connection, Proxy};

const INHIBIT_IDLE: u32 = 8;

pub struct IdleInhibit {
    stop: Option<oneshot::Sender<()>>,
    done: mpsc::Receiver<()>,
}

impl IdleInhibit {
    /// Blocks until the inhibit is in place (or fails).
    pub fn acquire() -> anyhow::Result<Self> {
        let (ready_tx, ready_rx) = mpsc::channel::<anyhow::Result<()>>();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        thread::Builder::new()
            .name("idle-inhibit".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => return drop(ready_tx.send(Err(e.into()))),
                };
                rt.block_on(async move {
                    let held = async {
                        let conn = Connection::session().await?;
                        let mut errors = Vec::new();
                        for backend in [Backend::Gnome, Backend::Cinnamon, Backend::ScreenSaver] {
                            match backend.inhibit(&conn).await {
                                Ok(cookie) => return anyhow::Ok((conn, backend, cookie)),
                                Err(e) => errors.push(format!("{}: {e}", backend.name())),
                            }
                        }
                        anyhow::bail!("no idle inhibit service ({})", errors.join("; "))
                    }
                    .await;

                    let (conn, backend, cookie) = match held {
                        Ok(v) => v,
                        Err(e) => return drop(ready_tx.send(Err(e))),
                    };
                    tracing::info!(cookie, via = backend.name(), "idle inhibited");
                    let _ = ready_tx.send(Ok(()));

                    let _ = stop_rx.await; // sender dropped or signalled → release
                    match backend.uninhibit(&conn, cookie).await {
                        Ok(()) => tracing::info!("idle inhibit released"),
                        Err(e) => tracing::warn!("uninhibit failed: {e}"),
                    }
                });
                let _ = done_tx.send(());
            })?;

        ready_rx.recv()??;
        Ok(Self {
            stop: Some(stop_tx),
            done: done_rx,
        })
    }
}

#[derive(Clone, Copy)]
enum Backend {
    /// org.gnome.SessionManager (GNOME).
    Gnome,
    /// org.cinnamon.SessionManager (Cinnamon; same API as GNOME's).
    Cinnamon,
    /// org.freedesktop.ScreenSaver (KDE Plasma and most other desktops).
    ScreenSaver,
}

impl Backend {
    fn name(self) -> &'static str {
        match self {
            Backend::Gnome => "gnome-session",
            Backend::Cinnamon => "cinnamon-session",
            Backend::ScreenSaver => "freedesktop-screensaver",
        }
    }

    async fn proxy(self, conn: &Connection) -> zbus::Result<Proxy<'static>> {
        let (dest, path, iface) = match self {
            Backend::Gnome => (
                "org.gnome.SessionManager",
                "/org/gnome/SessionManager",
                "org.gnome.SessionManager",
            ),
            Backend::Cinnamon => (
                "org.cinnamon.SessionManager",
                "/org/cinnamon/SessionManager",
                "org.cinnamon.SessionManager",
            ),
            Backend::ScreenSaver => (
                "org.freedesktop.ScreenSaver",
                "/org/freedesktop/ScreenSaver",
                "org.freedesktop.ScreenSaver",
            ),
        };
        Proxy::new(conn, dest, path, iface).await
    }

    async fn inhibit(self, conn: &Connection) -> zbus::Result<u32> {
        let proxy = self.proxy(conn).await?;
        match self {
            Backend::Gnome | Backend::Cinnamon => {
                proxy
                    .call(
                        "Inhibit",
                        &("smart-clock", 0u32, "Clock display", INHIBIT_IDLE),
                    )
                    .await
            }
            Backend::ScreenSaver => {
                proxy
                    .call("Inhibit", &("smart-clock", "Clock display"))
                    .await
            }
        }
    }

    async fn uninhibit(self, conn: &Connection, cookie: u32) -> zbus::Result<()> {
        let method = match self {
            Backend::Gnome | Backend::Cinnamon => "Uninhibit",
            Backend::ScreenSaver => "UnInhibit",
        };
        self.proxy(conn).await?.call(method, &(cookie,)).await
    }
}

impl Drop for IdleInhibit {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        // Give Uninhibit a moment; the session manager also drops it when we disconnect.
        let _ = self.done.recv_timeout(Duration::from_secs(1));
    }
}
