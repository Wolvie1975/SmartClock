//! Keep the screen awake while the app runs (Windows).
//!
//! `SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED)` holds
//! for as long as the calling thread lives, so a background thread sets it and waits. Dropping
//! the guard tells the thread to clear the request and exit.

use std::{sync::mpsc, thread, time::Duration};
use windows_sys::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
};

pub struct IdleInhibit {
    stop: Option<mpsc::Sender<()>>,
    done: mpsc::Receiver<()>,
}

impl IdleInhibit {
    /// Blocks until the inhibit is in place (or fails).
    pub fn acquire() -> anyhow::Result<Self> {
        let (ready_tx, ready_rx) = mpsc::channel::<bool>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        thread::Builder::new()
            .name("idle-inhibit".into())
            .spawn(move || {
                // SAFETY: plain Win32 call with constant flags.
                let previous = unsafe {
                    SetThreadExecutionState(
                        ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED,
                    )
                };
                let ok = previous != 0;
                let _ = ready_tx.send(ok);
                if ok {
                    tracing::info!(via = "SetThreadExecutionState", "idle inhibited");
                    // Sender dropped or signalled → release.
                    let _ = stop_rx.recv();
                    // SAFETY: as above.
                    unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
                    tracing::info!("idle inhibit released");
                }
                let _ = done_tx.send(());
            })?;

        if !ready_rx.recv()? {
            anyhow::bail!("SetThreadExecutionState failed");
        }
        Ok(Self {
            stop: Some(stop_tx),
            done: done_rx,
        })
    }
}

impl Drop for IdleInhibit {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let _ = self.done.recv_timeout(Duration::from_secs(1));
    }
}
