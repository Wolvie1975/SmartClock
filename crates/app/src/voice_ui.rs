//! Voice input and spoken replies.
//!
//! Push-to-talk: hold MIC (or SPACE while the box is empty) and speak. A quick tap starts
//! a recording that the next tap finishes. Whisper turns the audio into text on this
//! device, on a worker thread, and the text lands in the box for review. ENTER sends it
//! like typed text, so it follows the conversation's LOCAL / CLOUD switch.
//!
//! Replies to a spoken request are read aloud with the system voice, except during
//! night-dimming hours. MIC or ESC stops the voice.

use crate::{AppWindow, Chat, Dash, Screen, Voice};
use clock_core::Store;
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::mpsc,
    time::{Duration, Instant},
};
use voice::{
    capture::{Audio, Recorder, MAX_SECONDS},
    models::{self, Model, ModelSize},
    speak::Speaker,
    transcribe::Transcriber,
};

/// A press shorter than this is a tap: recording goes on until the next press.
const TAP: Duration = Duration::from_millis(350);
/// How long an error or notice stays in the strip.
const MESSAGE_FOR: Duration = Duration::from_secs(4);
/// A transcript sent within this time counts as a spoken request.
const ARMED_FOR: Duration = Duration::from_secs(120);
/// Level meter and result polling.
const POLL: Duration = Duration::from_millis(50);
const DEFAULT_MODEL: &str = "base";
const DEFAULT_LANGUAGE: &str = "en";

/// The text box a recording fills.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VoiceBox {
    /// The dashboard command bar.
    Dash,
    /// The Assistant screen's input.
    Chat,
}

impl VoiceBox {
    fn id(self) -> &'static str {
        match self {
            VoiceBox::Dash => "dash",
            VoiceBox::Chat => "chat",
        }
    }
}

enum Mode {
    Idle,
    Recording {
        rec: Box<Recorder>,
        target: VoiceBox,
        pressed_at: Instant,
        /// Started with a tap: the next press finishes it.
        tap: bool,
        /// Started with SPACE rather than MIC (for the hint).
        key: bool,
    },
    /// Whisper is working on the recording.
    Transcribing {
        target: VoiceBox,
        id: u64,
    },
}

/// Jobs for the Whisper thread.
enum Work {
    /// Load the model while the user is still speaking.
    Warm {
        model: Model,
        language: String,
    },
    Transcribe {
        id: u64,
        audio: Audio,
        model: Model,
        language: String,
    },
    Download(Model),
}

/// Results from the Whisper thread.
enum Done {
    Text(u64, Result<String, String>),
    Progress(u8),
    Downloaded(Result<(), String>),
}

pub struct VoiceController {
    store: Rc<Store>,
    mode: RefCell<Mode>,
    work: mpsc::Sender<Work>,
    done: mpsc::Receiver<Done>,
    /// The speech model is downloading; this box shows the progress.
    downloading: Cell<Option<VoiceBox>>,
    message_until: Cell<Option<Instant>>,
    next_id: Cell<u64>,
    /// A transcript is waiting in this box: its reply is read aloud.
    armed: Cell<Option<(VoiceBox, Instant)>>,
    /// Created on first use; `None` after a failure too, so check `speaker_failed`.
    speaker: RefCell<Option<Speaker>>,
    speaker_failed: Cell<bool>,
    poll: Timer,
}

impl VoiceController {
    pub fn install(ui: &AppWindow, store: Rc<Store>) -> anyhow::Result<Rc<Self>> {
        let (work_tx, work_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("whisper".into())
            .spawn(move || worker(work_rx, done_tx))?;

        let this = Rc::new(Self {
            store,
            mode: RefCell::new(Mode::Idle),
            work: work_tx,
            done: done_rx,
            downloading: Cell::new(None),
            message_until: Cell::new(None),
            next_id: Cell::new(1),
            armed: Cell::new(None),
            speaker: RefCell::new(None),
            speaker_failed: Cell::new(false),
            poll: Timer::default(),
        });

        let v = ui.global::<Voice>();
        v.set_push_to_talk(this.setting("voice_push_to_talk", "true") != "false");
        let (c, weak) = (Rc::downgrade(&this), ui.as_weak());
        v.on_press(move |source| with(&c, &weak, |c, ui| c.press(ui, &source)));
        let (c, weak) = (Rc::downgrade(&this), ui.as_weak());
        v.on_release(move || with(&c, &weak, |c, ui| c.release(ui)));
        let (c, weak) = (Rc::downgrade(&this), ui.as_weak());
        v.on_escape(move || {
            let mut did = false;
            with(&c, &weak, |c, ui| did = c.escape(ui));
            did
        });
        let (c, weak) = (Rc::downgrade(&this), ui.as_weak());
        this.poll.start(TimerMode::Repeated, POLL, move || {
            with(&c, &weak, |c, ui| c.tick(ui))
        });
        Ok(this)
    }

    fn setting(&self, key: &str, default: &str) -> String {
        self.store
            .get_setting(key)
            .ok()
            .flatten()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| default.to_string())
    }

    /// The Whisper model and language from Settings.
    fn model(&self) -> (Model, String) {
        let language = self.setting("voice_language", DEFAULT_LANGUAGE);
        let size = ModelSize::parse(&self.setting("voice_model", DEFAULT_MODEL));
        (Model::for_language(size, &language), language)
    }

    // -----------------------------------------------------------------------
    // Push-to-talk

    fn press(&self, ui: &AppWindow, source: &str) {
        self.stop_speaking();
        let key = source == "key";
        let target = match source {
            "dash" => VoiceBox::Dash,
            "chat" => VoiceBox::Chat,
            _ => match ui.get_screen() {
                Screen::Assistant => VoiceBox::Chat,
                Screen::Dashboard => VoiceBox::Dash,
                Screen::Idle => {
                    ui.invoke_activity(); // wakes to the dashboard
                    VoiceBox::Dash
                }
                Screen::Settings => return,
            },
        };
        // A tap started this recording: this press finishes it.
        if matches!(&*self.mode.borrow(), Mode::Recording { tap: true, .. }) {
            return self.finish(ui);
        }
        if !matches!(&*self.mode.borrow(), Mode::Idle) || self.downloading.get().is_some() {
            return;
        }
        let (model, language) = self.model();
        if !model.is_downloaded() {
            self.downloading.set(Some(target));
            let _ = self.work.send(Work::Download(model));
            self.show(
                ui,
                target,
                "working",
                &format!(
                    "DOWNLOADING THE SPEECH MODEL · {} MB, ONCE",
                    model.size.approx_mb()
                ),
            );
            return;
        }
        let mic = self.setting("voice_mic", "");
        match Recorder::start((!mic.is_empty()).then_some(mic.as_str())) {
            Ok(rec) => {
                let _ = self.work.send(Work::Warm { model, language });
                *self.mode.borrow_mut() = Mode::Recording {
                    rec: Box::new(rec),
                    target,
                    pressed_at: Instant::now(),
                    tap: false,
                    key,
                };
                self.show(
                    ui,
                    target,
                    "recording",
                    "WHISPER · LOCAL · RELEASE TO REVIEW",
                );
            }
            Err(e) => {
                tracing::warn!("starting the microphone failed: {e:#}");
                self.message(ui, target, &e.to_string());
            }
        }
    }

    fn release(&self, ui: &AppWindow) {
        let hint = match &mut *self.mode.borrow_mut() {
            Mode::Recording {
                pressed_at,
                tap,
                key,
                target,
                ..
            } if !*tap => {
                if pressed_at.elapsed() >= TAP {
                    None
                } else {
                    *tap = true;
                    let how = if *key { "PRESS SPACE" } else { "TAP MIC" };
                    Some((*target, format!("WHISPER · LOCAL · {how} TO FINISH")))
                }
            }
            _ => return,
        };
        match hint {
            Some((target, hint)) => self.show(ui, target, "recording", &hint),
            None => self.finish(ui),
        }
    }

    /// Stop recording and hand the audio to Whisper.
    fn finish(&self, ui: &AppWindow) {
        let Mode::Recording { rec, target, .. } =
            std::mem::replace(&mut *self.mode.borrow_mut(), Mode::Idle)
        else {
            return;
        };
        let audio = rec.finish();
        let (model, language) = self.model();
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        *self.mode.borrow_mut() = Mode::Transcribing { target, id };
        self.show(ui, target, "working", "TRANSCRIBING ON THIS DEVICE …");
        let _ = self.work.send(Work::Transcribe {
            id,
            audio,
            model,
            language,
        });
    }

    /// ESC: stop speaking, cancel a recording or transcription, clear a message.
    fn escape(&self, ui: &AppWindow) -> bool {
        let mut did = self.stop_speaking();
        let mode = std::mem::replace(&mut *self.mode.borrow_mut(), Mode::Idle);
        // A recording is dropped unheard; a transcription's result is ignored when it lands.
        if !matches!(mode, Mode::Idle) {
            did = true;
        }
        if self.downloading.get().is_none() && ui.global::<Voice>().get_phase() != "idle" {
            self.hide(ui);
            did = true;
        }
        did
    }

    fn tick(&self, ui: &AppWindow) {
        // Level meter, and the recording cap.
        let over = match &mut *self.mode.borrow_mut() {
            Mode::Recording { rec, .. } => {
                ui.global::<Voice>().set_level(rec.level());
                rec.elapsed() >= Duration::from_secs(MAX_SECONDS.into())
            }
            _ => false,
        };
        if over {
            self.finish(ui);
        }

        while let Ok(done) = self.done.try_recv() {
            match done {
                Done::Progress(pct) => {
                    if let Some(target) = self.downloading.get() {
                        let text = format!("DOWNLOADING THE SPEECH MODEL · {pct}%");
                        self.show(ui, target, "working", &text);
                    }
                }
                Done::Downloaded(res) => {
                    let target = self.downloading.take().unwrap_or(VoiceBox::Dash);
                    match res {
                        Ok(()) => {
                            self.message(ui, target, "SPEECH MODEL READY · HOLD MIC AND SPEAK")
                        }
                        Err(e) => {
                            tracing::warn!("downloading the speech model failed: {e}");
                            self.message(
                                ui,
                                target,
                                "COULDN'T DOWNLOAD THE SPEECH MODEL · CHECK THE CONNECTION",
                            );
                        }
                    }
                }
                Done::Text(id, res) => {
                    let target = match &*self.mode.borrow() {
                        Mode::Transcribing { target, id: want } if *want == id => *target,
                        _ => continue, // cancelled with ESC
                    };
                    *self.mode.borrow_mut() = Mode::Idle;
                    match res {
                        Ok(text) => {
                            self.hide(ui);
                            self.place(ui, target, &text);
                        }
                        Err(e) => self.message(ui, target, &e),
                    }
                }
            }
        }

        if self
            .message_until
            .get()
            .is_some_and(|t| Instant::now() >= t)
        {
            self.hide(ui);
        }
    }

    /// Put a transcript in its box for review, and focus the box so ENTER sends it.
    fn place(&self, ui: &AppWindow, target: VoiceBox, text: &str) {
        let v = ui.global::<Voice>();
        match target {
            VoiceBox::Dash => {
                let d = ui.global::<Dash>();
                d.set_command(append(&d.get_command(), text).into());
                v.set_focus_dash(v.get_focus_dash().wrapping_add(1));
            }
            VoiceBox::Chat => {
                let c = ui.global::<Chat>();
                c.set_input(append(&c.get_input(), text).into());
                v.set_focus_chat(v.get_focus_chat().wrapping_add(1));
            }
        }
        self.armed.set(Some((target, Instant::now())));
    }

    // -----------------------------------------------------------------------
    // Strip

    fn show(&self, ui: &AppWindow, target: VoiceBox, phase: &str, status: &str) {
        let v = ui.global::<Voice>();
        v.set_target(target.id().into());
        v.set_phase(phase.into());
        v.set_status(status.into());
        if phase != "recording" {
            v.set_level(0.0);
        }
        self.message_until.set(None);
    }

    /// A notice or error in the strip for a few seconds.
    fn message(&self, ui: &AppWindow, target: VoiceBox, text: &str) {
        let text = text.replace(": ", " · ").to_uppercase();
        self.show(ui, target, "message", &text);
        self.message_until.set(Some(Instant::now() + MESSAGE_FOR));
    }

    fn hide(&self, ui: &AppWindow) {
        let v = ui.global::<Voice>();
        v.set_phase("idle".into());
        v.set_status("".into());
        v.set_level(0.0);
        self.message_until.set(None);
    }

    // -----------------------------------------------------------------------
    // Spoken replies

    /// A request was just sent from `from`. True if its reply should be read aloud:
    /// it was spoken (or Settings asks for every reply), and replies aren't switched off.
    pub fn request_started(&self, from: VoiceBox) -> bool {
        let spoken =
            matches!(self.armed.take(), Some((b, at)) if b == from && at.elapsed() < ARMED_FOR);
        match self.setting("voice_speak_replies", "voice").as_str() {
            "off" => false,
            "all" => true,
            _ => spoken,
        }
    }

    /// Read a reply aloud with the system voice. Quiet during night-dimming hours.
    pub fn say(&self, ui: &AppWindow, text: &str) {
        if ui.get_night_mode() {
            tracing::info!("night hours: reply not read aloud");
            return;
        }
        if self.speaker_failed.get() {
            return;
        }
        let mut slot = self.speaker.borrow_mut();
        if slot.is_none() {
            match Speaker::new() {
                Ok(s) => *slot = Some(s),
                Err(e) => {
                    tracing::warn!("the system voice isn't available: {e:#}");
                    self.speaker_failed.set(true);
                    return;
                }
            }
        }
        let speaker = slot.as_mut().expect("speaker");
        let voice = self.setting("voice_voice", "");
        if !voice.is_empty() {
            speaker.set_voice(&voice);
        }
        let speed = self
            .setting("voice_speed", "1.0")
            .parse::<f32>()
            .unwrap_or(1.0);
        speaker.set_speed(speed);
        if let Err(e) = speaker.speak(text) {
            tracing::warn!("reading the reply aloud failed: {e:#}");
        }
    }

    /// Stop the voice. True if it was (probably) speaking.
    fn stop_speaking(&self) -> bool {
        match self.speaker.borrow_mut().as_mut() {
            Some(s) => {
                let was = s.is_speaking();
                s.stop();
                was
            }
            None => false,
        }
    }
}

/// Clock summaries are uppercase labels ("ALARM · 7:00 AM · WEEKDAYS"), and voices spell
/// out some uppercase words, so read them in lowercase, keeping AM and PM.
pub fn speakable(label: &str) -> String {
    label
        .split(' ')
        .map(|w| match w {
            "AM" | "PM" => w.to_string(),
            _ => w.to_lowercase(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn append(existing: &str, text: &str) -> String {
    let existing = existing.trim_end();
    if existing.is_empty() {
        text.trim().to_string()
    } else {
        format!("{existing} {}", text.trim())
    }
}

/// Run `f` if both the controller and the window still exist.
fn with(
    c: &Weak<VoiceController>,
    ui: &slint::Weak<AppWindow>,
    f: impl FnOnce(&VoiceController, &AppWindow),
) {
    if let (Some(c), Some(ui)) = (c.upgrade(), ui.upgrade()) {
        f(&c, &ui);
    }
}

/// The Whisper thread: keeps the loaded model, transcribes, downloads.
fn worker(rx: mpsc::Receiver<Work>, tx: mpsc::Sender<Done>) {
    let mut loaded: Option<(Model, String, Transcriber)> = None;
    for work in rx {
        match work {
            Work::Warm { model, language } => {
                if let Err(e) = ensure(&mut loaded, model, &language) {
                    tracing::warn!("loading the speech model failed: {e}");
                }
            }
            Work::Transcribe {
                id,
                audio,
                model,
                language,
            } => {
                let res = ensure(&mut loaded, model, &language)
                    .and_then(|t| t.transcribe(&audio).map_err(|e| e.to_string()));
                if tx.send(Done::Text(id, res)).is_err() {
                    return;
                }
            }
            Work::Download(model) => {
                let mut last = u8::MAX;
                let res = models::download(model, |done, total| {
                    let pct = (done * 100).checked_div(total).unwrap_or(0).min(100) as u8;
                    if pct != last {
                        last = pct;
                        let _ = tx.send(Done::Progress(pct));
                    }
                })
                .map(|_| ())
                .map_err(|e| format!("{e:#}"));
                if tx.send(Done::Downloaded(res)).is_err() {
                    return;
                }
            }
        }
    }
}

/// The loaded model, loading (or reloading) it if Settings changed.
fn ensure<'a>(
    slot: &'a mut Option<(Model, String, Transcriber)>,
    model: Model,
    language: &str,
) -> Result<&'a Transcriber, String> {
    let current = matches!(slot, Some((m, l, _)) if *m == model && l == language);
    if !current {
        *slot = None;
        let t = Transcriber::load(model, language).map_err(|e| e.to_string())?;
        *slot = Some((model, language.to_string(), t));
    }
    Ok(&slot.as_ref().expect("loaded").2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_read_in_lowercase() {
        assert_eq!(
            speakable("ALARM · 7:00 AM · WEEKDAYS"),
            "alarm · 7:00 AM · weekdays"
        );
    }

    #[test]
    fn transcripts_append_to_typed_text() {
        assert_eq!(append("", " set a timer "), "set a timer");
        assert_eq!(append("timer ", "five minutes"), "timer five minutes");
    }
}
