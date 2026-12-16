//! Voice input and spoken replies.
//!
//! Push-to-talk: hold MIC (or SPACE while the box is empty) and speak. A quick tap starts
//! a recording that the next tap finishes. Whisper turns the audio into text on this
//! device, on a worker thread, and the text lands in the box for review. ENTER sends it
//! like typed text, so it follows the conversation's LOCAL / CLOUD switch.
//!
//! Replies to a spoken request are read aloud with the system voice, except during
//! night-dimming hours. MIC or ESC stops the voice.

use crate::{AppWindow, Chat, Dash, Screen, Voice, VoiceOption};
use clock_core::Store;
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::mpsc,
    time::{Duration, Instant},
};
use voice::{
    capture::{input_devices, Audio, Recorder, MAX_SECONDS},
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
/// Length of Settings → TEST MIC.
const MIC_TEST: Duration = Duration::from_secs(3);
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
    /// Settings → TEST MIC: a few seconds on the meter, then a verdict.
    MicTest {
        rec: Box<Recorder>,
        until: Instant,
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
    /// The speech model being downloaded, and the box showing the progress (none when
    /// Settings started it).
    downloading: Cell<Option<(Model, Option<VoiceBox>)>>,
    message_until: Cell<Option<Instant>>,
    next_id: Cell<u64>,
    /// A transcript is waiting in this box: its reply is read aloud.
    armed: Cell<Option<(VoiceBox, Instant)>>,
    /// The system voice; `None` if it isn't available (`speaker_failed`).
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
        this.load_picks(ui);
        v.set_push_to_talk(v.get_pick_ptt());
        // The system voice, for spoken replies and the Settings voice list.
        match Speaker::new() {
            Ok(s) => {
                let voices: Vec<VoiceOption> = s
                    .voices()
                    .into_iter()
                    .map(|i| VoiceOption {
                        id: i.id.into(),
                        name: i.name.to_uppercase().into(),
                    })
                    .collect();
                v.set_voices(ModelRc::new(VecModel::from(voices)));
                *this.speaker.borrow_mut() = Some(s);
            }
            Err(e) => {
                tracing::warn!("the system voice isn't available: {e:#}");
                this.speaker_failed.set(true);
                v.set_voice_status(
                    if cfg!(target_os = "linux") {
                        "NO SYSTEM VOICE · INSTALL SPEECH-DISPATCHER TO HEAR REPLIES"
                    } else {
                        "NO SYSTEM VOICE · REPLIES CAN'T BE READ ALOUD"
                    }
                    .into(),
                );
            }
        }

        macro_rules! on {
            ($cb:ident, |$c:ident, $ui:ident| $body:expr) => {{
                let (c, weak) = (Rc::downgrade(&this), ui.as_weak());
                v.$cb(move || with(&c, &weak, |$c, $ui| $body));
            }};
        }
        on!(on_refresh, |c, ui| c.refresh(ui));
        on!(on_download, |c, ui| c.download_picked(ui));
        on!(on_test_mic, |c, ui| c.test_mic(ui));
        on!(on_test_voice, |c, ui| c.test_voice(ui));
        on!(on_save_settings, |c, ui| c.save_picks(ui));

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
        if !matches!(&*self.mode.borrow(), Mode::Idle) {
            return;
        }
        if let Some((_, shown_in)) = self.downloading.get() {
            if shown_in != Some(target) {
                self.message(ui, target, "THE SPEECH MODEL IS STILL DOWNLOADING");
            }
            return;
        }
        let (model, language) = self.model();
        if !model.is_downloaded() {
            self.start_download(ui, model, Some(target));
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
        match mode {
            Mode::Idle => {}
            Mode::MicTest { .. } => {
                ui.global::<Voice>().set_test_level(0.0);
                ui.global::<Voice>().set_mic_status("".into());
                did = true;
            }
            _ => did = true,
        }
        if self.downloading.get().is_none() && ui.global::<Voice>().get_phase() != "idle" {
            self.hide(ui);
            did = true;
        }
        did
    }

    fn tick(&self, ui: &AppWindow) {
        // Level meter, and the recording cap.
        let (over, test_over) = match &mut *self.mode.borrow_mut() {
            Mode::Recording { rec, .. } => {
                ui.global::<Voice>().set_level(rec.level());
                (
                    rec.elapsed() >= Duration::from_secs(MAX_SECONDS.into()),
                    false,
                )
            }
            Mode::MicTest { rec, until } => {
                ui.global::<Voice>().set_test_level(rec.level());
                (false, Instant::now() >= *until)
            }
            _ => (false, false),
        };
        if over {
            self.finish(ui);
        }
        if test_over {
            self.finish_mic_test(ui);
        }

        while let Ok(done) = self.done.try_recv() {
            match done {
                Done::Progress(pct) => {
                    let Some((model, shown_in)) = self.downloading.get() else {
                        continue;
                    };
                    let text = format!("DOWNLOADING THE SPEECH MODEL · {pct}%");
                    if let Some(target) = shown_in {
                        self.show(ui, target, "working", &text);
                    }
                    if self.picked_model(ui).0 == model {
                        ui.global::<Voice>()
                            .set_model_status(format!("DOWNLOADING · {pct}%").into());
                    }
                }
                Done::Downloaded(res) => {
                    let shown_in = self.downloading.take().and_then(|(_, b)| b);
                    let ok = res.is_ok();
                    if let Err(e) = res {
                        tracing::warn!("downloading the speech model failed: {e}");
                    }
                    if let Some(target) = shown_in {
                        let text = if ok {
                            "SPEECH MODEL READY · HOLD MIC AND SPEAK"
                        } else {
                            "COULDN'T DOWNLOAD THE SPEECH MODEL · CHECK THE CONNECTION"
                        };
                        self.message(ui, target, text);
                    }
                    self.refresh_model(ui);
                    if !ok {
                        ui.global::<Voice>().set_model_status(
                            "DOWNLOAD FAILED · CHECK THE CONNECTION AND TRY AGAIN".into(),
                        );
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
    // Settings → VOICE & MIC

    /// Fill the Settings picks from the saved settings.
    fn load_picks(&self, ui: &AppWindow) {
        let v = ui.global::<Voice>();
        v.set_pick_ptt(self.setting("voice_push_to_talk", "true") != "false");
        v.set_pick_mic(self.setting("voice_mic", "").into());
        v.set_pick_model(
            ModelSize::parse(&self.setting("voice_model", DEFAULT_MODEL))
                .id()
                .into(),
        );
        v.set_pick_language(self.setting("voice_language", DEFAULT_LANGUAGE).into());
        v.set_pick_speak(self.setting("voice_speak_replies", "voice").into());
        v.set_pick_voice(self.setting("voice_voice", "").into());
        v.set_pick_speed(self.setting("voice_speed", "1.0").into());
    }

    /// The model and language picked in Settings (maybe not saved yet).
    fn picked_model(&self, ui: &AppWindow) -> (Model, String) {
        let v = ui.global::<Voice>();
        let language = v.get_pick_language().to_string();
        let size = ModelSize::parse(&v.get_pick_model());
        (Model::for_language(size, &language), language)
    }

    /// Settings opened: list the microphones again and show the model's state.
    fn refresh(&self, ui: &AppWindow) {
        let v = ui.global::<Voice>();
        let mut mics: Vec<VoiceOption> = input_devices()
            .into_iter()
            .map(|name| VoiceOption {
                name: name.to_uppercase().into(),
                id: name.into(),
            })
            .collect();
        // A saved microphone that's unplugged stays listed, so the pick still shows.
        let picked = v.get_pick_mic();
        if !picked.is_empty() && !mics.iter().any(|m| m.id == picked) {
            mics.push(VoiceOption {
                name: format!("{} · NOT CONNECTED", picked.to_uppercase()).into(),
                id: picked,
            });
        }
        v.set_mics(ModelRc::new(VecModel::from(mics)));
        self.refresh_model(ui);
    }

    fn refresh_model(&self, ui: &AppWindow) {
        let v = ui.global::<Voice>();
        let (model, _) = self.picked_model(ui);
        let busy = self.downloading.get().is_some();
        let ready = model.is_downloaded();
        let kind = if model.english_only {
            "ENGLISH"
        } else {
            "MULTILINGUAL"
        };
        let size = model.size.id().to_uppercase();
        let status = if ready {
            format!("{size} · {kind} · DOWNLOADED · RUNS ON THIS DEVICE")
        } else if self.downloading.get().is_some_and(|(m, _)| m == model) {
            "DOWNLOADING …".to_string()
        } else {
            format!(
                "{size} · {kind} · NOT DOWNLOADED · {} MB",
                model.size.approx_mb()
            )
        };
        v.set_model_ready(ready);
        v.set_model_busy(busy);
        v.set_model_status(status.into());
    }

    fn start_download(&self, ui: &AppWindow, model: Model, shown_in: Option<VoiceBox>) {
        self.downloading.set(Some((model, shown_in)));
        let _ = self.work.send(Work::Download(model));
        if let Some(target) = shown_in {
            self.show(
                ui,
                target,
                "working",
                &format!(
                    "DOWNLOADING THE SPEECH MODEL · {} MB, ONCE",
                    model.size.approx_mb()
                ),
            );
        }
        self.refresh_model(ui);
    }

    fn download_picked(&self, ui: &AppWindow) {
        let (model, _) = self.picked_model(ui);
        if self.downloading.get().is_none() && !model.is_downloaded() {
            self.start_download(ui, model, None);
        }
    }

    /// Record a few seconds from the picked microphone and say whether it heard anything.
    fn test_mic(&self, ui: &AppWindow) {
        if !matches!(&*self.mode.borrow(), Mode::Idle) {
            return;
        }
        let v = ui.global::<Voice>();
        let mic = v.get_pick_mic();
        match Recorder::start((!mic.is_empty()).then_some(mic.as_str())) {
            Ok(rec) => {
                v.set_mic_status("SAY SOMETHING …".into());
                *self.mode.borrow_mut() = Mode::MicTest {
                    rec: Box::new(rec),
                    until: Instant::now() + MIC_TEST,
                };
            }
            Err(e) => {
                tracing::warn!("starting the microphone failed: {e:#}");
                v.set_mic_status(e.to_string().to_uppercase().into());
            }
        }
    }

    fn finish_mic_test(&self, ui: &AppWindow) {
        let Mode::MicTest { rec, .. } = std::mem::replace(&mut *self.mode.borrow_mut(), Mode::Idle)
        else {
            return;
        };
        let device = rec.device.to_uppercase();
        let audio = rec.finish();
        let v = ui.global::<Voice>();
        v.set_test_level(0.0);
        tracing::info!(peak = audio.peak_level, %device, "mic test");
        v.set_mic_status(mic_verdict(audio.peak_level, &device).into());
    }

    /// Read a sample with the picked voice and speed.
    fn test_voice(&self, ui: &AppWindow) {
        let v = ui.global::<Voice>();
        let mut slot = self.speaker.borrow_mut();
        let Some(speaker) = slot.as_mut() else {
            return;
        };
        speaker.set_voice(&v.get_pick_voice());
        speaker.set_speed(v.get_pick_speed().parse().unwrap_or(1.0));
        let now = chrono::Local::now().format("%-I:%M %p");
        if let Err(e) = speaker.speak(&format!(
            "It's {now}. This is how the clock will read its replies."
        )) {
            tracing::warn!("testing the voice failed: {e:#}");
            v.set_voice_status("THE SYSTEM VOICE DIDN'T SPEAK · SEE THE LOG".into());
        }
    }

    /// SAVE SETTINGS: store the picks.
    fn save_picks(&self, ui: &AppWindow) {
        let v = ui.global::<Voice>();
        let ptt = v.get_pick_ptt();
        let pairs = [
            ("voice_push_to_talk", ptt.to_string()),
            ("voice_mic", v.get_pick_mic().to_string()),
            ("voice_model", v.get_pick_model().to_string()),
            ("voice_language", v.get_pick_language().to_string()),
            ("voice_speak_replies", v.get_pick_speak().to_string()),
            ("voice_voice", v.get_pick_voice().to_string()),
            ("voice_speed", v.get_pick_speed().to_string()),
        ];
        let mut ok = true;
        for (key, value) in pairs {
            if let Err(e) = self.store.set_setting(key, &value) {
                tracing::warn!(setting = key, "saving voice setting failed: {e}");
                ok = false;
            }
        }
        if !ok {
            ui.set_settings_save_status("SAVE FAILED".into());
        }
        v.set_push_to_talk(ptt);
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
        speaker.set_voice(&self.setting("voice_voice", ""));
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

/// TEST MIC's result. Speech peaks well above the quiet threshold Whisper needs.
fn mic_verdict(peak: f32, device: &str) -> String {
    if peak < 0.003 {
        format!("NOTHING HEARD · {device} · CHECK ITS INPUT VOLUME, OR PICK ANOTHER")
    } else if peak < 0.02 {
        format!("VERY QUIET · {device} · TRY RAISING ITS INPUT VOLUME")
    } else {
        format!("HEARD YOU · {device}")
    }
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
    fn mic_test_verdicts() {
        assert!(mic_verdict(0.001, "MIC").starts_with("NOTHING HEARD"));
        assert!(mic_verdict(0.01, "MIC").starts_with("VERY QUIET"));
        assert_eq!(mic_verdict(0.2, "MIC"), "HEARD YOU · MIC");
    }

    #[test]
    fn transcripts_append_to_typed_text() {
        assert_eq!(append("", " set a timer "), "set a timer");
        assert_eq!(append("timer ", "five minutes"), "timer five minutes");
    }
}
