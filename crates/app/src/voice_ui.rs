//! Voice input and spoken replies.
//!
//! Push-to-talk: hold MIC (or SPACE while the box is empty) and speak. A quick tap starts
//! a recording that the next tap finishes. Whisper turns the audio into text on this
//! device, on a worker thread, and the text lands in the box for review. ENTER sends it
//! like typed text, so it follows the conversation's LOCAL / CLOUD switch.
//!
//! Replies to a spoken request are read aloud with the system voice, except during
//! night-dimming hours. MIC or ESC stops the voice.
//!
//! The wake word opens a conversation panel instead: the request is transcribed, shown
//! for a short countdown (tap to edit, ESC to cancel) and sent like a typed command.
//! The panel shows the exchange and closes on its own a while after the last reply.

use crate::sound::{Pattern, Sound};
use crate::{AppWindow, Chat, Dash, Overlay, Screen, Talk, TalkTurn, Voice, VoiceOption};
use clock_core::Store;
use slint::{ComponentHandle, Model as _, ModelRc, Timer, TimerMode, VecModel};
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
    wake::{self, Listener, Sensitivity, WakeEvent},
};

/// A press shorter than this is a tap: recording goes on until the next press.
const TAP: Duration = Duration::from_millis(350);
/// How long an error or notice stays in the strip.
const MESSAGE_FOR: Duration = Duration::from_secs(4);
/// A transcript sent within this time counts as a spoken request.
const ARMED_FOR: Duration = Duration::from_secs(120);
/// Level meter and result polling.
const POLL: Duration = Duration::from_millis(50);
/// A wake-word request is sent this long after it is shown, unless stopped.
const COUNTDOWN: Duration = Duration::from_secs(3);
/// How long the "listening" chime plays.
const CHIME_FOR: Duration = Duration::from_millis(600);
/// The listener records at most 10 s of request; past this, something went wrong.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(15);
/// The conversation closes this long after the last reply, unless touched.
const TALK_CLOSE_AFTER: Duration = Duration::from_secs(20);
/// Or this long after a notice, when nothing was asked.
const TALK_NOTICE_FOR: Duration = Duration::from_secs(6);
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

/// What a conversation turn was, for UNDO.
#[derive(Clone, Copy)]
enum TurnKind {
    /// Answered by the assistant (the dashboard answer card).
    Assistant,
    /// A built-in clock command.
    Clock,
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
    /// Settings: recording one sample of the wake phrase.
    WakeSample {
        rec: Box<Recorder>,
        until: Instant,
    },
    /// The wake word was heard; the listener is recording the request.
    WakeCapture {
        /// Give up if the listener never reports back.
        until: Instant,
    },
    /// Whisper is working on the recording.
    Transcribing {
        target: VoiceBox,
        id: u64,
        /// Started by the wake word: the result goes to the conversation.
        wake: bool,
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
    /// Listening for the wake word (Settings → WAKE WORD, saved).
    listener: RefCell<Option<Listener>>,
    wake_tx: mpsc::Sender<WakeEvent>,
    wake_rx: mpsc::Receiver<WakeEvent>,
    /// Settings: checked recordings of the phrase so far.
    wake_samples: RefCell<Vec<Vec<f32>>>,
    /// The wake-word conversation: its turns, and what each one was.
    talk_turns: Rc<VecModel<TalkTurn>>,
    talk_kinds: RefCell<Vec<TurnKind>>,
    /// The latest turn is an assistant reply still arriving (mirrored from the card).
    talk_pending: Cell<bool>,
    /// The request under review is sent at this time.
    send_at: Cell<Option<Instant>>,
    /// The conversation closes at this time.
    close_at: Cell<Option<Instant>>,
    sound: RefCell<Sound>,
    chime_until: Cell<Option<Instant>>,
    poll: Timer,
}

impl VoiceController {
    pub fn install(ui: &AppWindow, store: Rc<Store>) -> anyhow::Result<Rc<Self>> {
        let (work_tx, work_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let (wake_tx, wake_rx) = mpsc::channel();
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
            listener: RefCell::new(None),
            wake_tx,
            wake_rx,
            wake_samples: RefCell::new(Vec::new()),
            talk_turns: Rc::new(VecModel::default()),
            talk_kinds: RefCell::new(Vec::new()),
            talk_pending: Cell::new(false),
            send_at: Cell::new(None),
            close_at: Cell::new(None),
            sound: RefCell::new(Sound::new()),
            chime_until: Cell::new(None),
            poll: Timer::default(),
        });

        let v = ui.global::<Voice>();
        this.load_picks(ui);
        v.set_push_to_talk(v.get_pick_ptt());
        // The system voice, for spoken replies and the Settings voice list.
        match Speaker::new() {
            Ok(s) => {
                let picked = v.get_pick_voice();
                let voices = curate_voices(s.voices(), picked.as_str());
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
        on!(on_wake_record, |c, ui| c.wake_record(ui));
        on!(on_wake_reset, |c, ui| c.wake_reset(ui));
        this.refresh_wake(ui);
        this.apply_wake(ui);

        let t = ui.global::<Talk>();
        t.set_turns(ModelRc::from(this.talk_turns.clone()));
        macro_rules! talk {
            ($cb:ident, |$c:ident, $ui:ident| $body:expr) => {{
                let (c, weak) = (Rc::downgrade(&this), ui.as_weak());
                t.$cb(move || with(&c, &weak, |$c, $ui| $body));
            }};
        }
        talk!(on_close, |c, ui| c.talk_close(ui));
        talk!(on_touched, |c, _ui| c.talk_touched());
        talk!(on_edit, |c, ui| c.talk_edit(ui));
        talk!(on_undo, |c, ui| c.talk_undo(ui));
        let (c, weak) = (Rc::downgrade(&this), ui.as_weak());
        t.on_send(move |text| with(&c, &weak, |c, ui| c.talk_send(ui, &text)));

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
        *self.mode.borrow_mut() = Mode::Transcribing {
            target,
            id,
            wake: false,
        };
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
        if ui.global::<Talk>().get_open() {
            self.talk_escape(ui);
            return true;
        }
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
            Mode::WakeSample { .. } => {
                ui.global::<Voice>().set_test_level(0.0);
                ui.global::<Voice>().set_wake_recording(false);
                self.refresh_wake(ui);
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
            Mode::MicTest { rec, until } | Mode::WakeSample { rec, until } => {
                ui.global::<Voice>().set_test_level(rec.level());
                (false, Instant::now() >= *until)
            }
            _ => (false, false),
        };
        if over {
            self.finish(ui);
        }
        if test_over {
            if matches!(&*self.mode.borrow(), Mode::WakeSample { .. }) {
                self.finish_wake_sample(ui);
            } else {
                self.finish_mic_test(ui);
            }
        }
        if self.chime_until.get().is_some_and(|t| Instant::now() >= t) {
            self.chime_until.set(None);
            self.sound.borrow_mut().stop();
            ui.global::<Voice>().set_flash(false);
        }
        // Safety net: never leave the conversation on LISTENING.
        let stuck =
            matches!(&*self.mode.borrow(), Mode::WakeCapture { until } if Instant::now() >= *until);
        if stuck {
            *self.mode.borrow_mut() = Mode::Idle;
            self.talk_settle(ui, "DIDN'T HEAR A REQUEST");
        }
        self.talk_tick(ui);
        while let Ok(event) = self.wake_rx.try_recv() {
            self.on_wake_event(ui, event);
        }
        // The listener ignores the microphone while anything else is using it or
        // a request is under way.
        if let Some(l) = self.listener.borrow().as_ref() {
            // Not while it records a request after the wake word: that's its own job.
            let busy = !matches!(&*self.mode.borrow(), Mode::Idle | Mode::WakeCapture { .. })
                || self.send_at.get().is_some()
                || ui.get_overlay() != Overlay::None;
            l.pause(busy);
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
                    let (target, wake) = match &*self.mode.borrow() {
                        Mode::Transcribing {
                            target,
                            id: want,
                            wake,
                        } if *want == id => (*target, *wake),
                        _ => continue, // cancelled with ESC
                    };
                    *self.mode.borrow_mut() = Mode::Idle;
                    if wake {
                        self.talk_transcribed(ui, res);
                        continue;
                    }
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
        v.set_pick_wake(self.setting("voice_wake", "false") == "true");
        v.set_pick_sensitivity(
            Sensitivity::parse(&self.setting("voice_wake_sensitivity", "normal"))
                .id()
                .into(),
        );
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
            ("voice_wake", v.get_pick_wake().to_string()),
            (
                "voice_wake_sensitivity",
                v.get_pick_sensitivity().to_string(),
            ),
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
        // The microphone or sensitivity may have changed: start listening afresh.
        self.apply_wake(ui);
        self.refresh_wake(ui);
    }

    // -----------------------------------------------------------------------
    // Wake word

    /// Start (or stop) listening to match the saved settings.
    fn apply_wake(&self, ui: &AppWindow) {
        let v = ui.global::<Voice>();
        // Dropping the old listener closes its microphone.
        *self.listener.borrow_mut() = None;
        v.set_listening(false);
        if self.setting("voice_wake", "false") != "true" || !wake::is_trained() {
            return;
        }
        let mic = self.setting("voice_mic", "");
        let sensitivity = Sensitivity::parse(&self.setting("voice_wake_sensitivity", "normal"));
        match Listener::start(
            (!mic.is_empty()).then_some(mic),
            sensitivity,
            self.wake_tx.clone(),
        ) {
            Ok(l) => {
                *self.listener.borrow_mut() = Some(l);
                v.set_listening(true);
            }
            Err(e) => {
                tracing::warn!("listening for the wake word failed: {e:#}");
                v.set_wake_status(
                    format!("COULDN'T LISTEN · {}", e.to_string().to_uppercase()).into(),
                );
            }
        }
    }

    /// The PHRASE row in Settings.
    fn refresh_wake(&self, ui: &AppWindow) {
        let v = ui.global::<Voice>();
        let trained = wake::is_trained();
        let done = self.wake_samples.borrow().len();
        v.set_wake_trained(trained);
        v.set_wake_samples(done as i32);
        let status = if trained {
            if v.get_listening() {
                "READY · SAY IT TO WAKE THE CLOCK".to_string()
            } else {
                "RECORDED · TURN ON WAKE WORD AND SAVE".to_string()
            }
        } else if done == 0 {
            "NOT RECORDED · SAY THE SAME PHRASE 3 TIMES".to_string()
        } else {
            format!(
                "{done} OF {} RECORDED · RECORD THE NEXT",
                wake::SAMPLES_NEEDED
            )
        };
        v.set_wake_status(status.into());
    }

    /// Record the next sample of the phrase.
    fn wake_record(&self, ui: &AppWindow) {
        if !matches!(&*self.mode.borrow(), Mode::Idle) || wake::is_trained() {
            return;
        }
        let v = ui.global::<Voice>();
        let mic = v.get_pick_mic();
        match Recorder::start((!mic.is_empty()).then_some(mic.as_str())) {
            Ok(rec) => {
                *self.mode.borrow_mut() = Mode::WakeSample {
                    rec: Box::new(rec),
                    until: Instant::now() + Duration::from_secs_f32(wake::SAMPLE_SECONDS),
                };
                v.set_wake_recording(true);
                v.set_wake_status("SAY YOUR PHRASE NOW".into());
            }
            Err(e) => {
                tracing::warn!("starting the microphone failed: {e:#}");
                v.set_wake_status(e.to_string().to_uppercase().into());
            }
        }
    }

    fn finish_wake_sample(&self, ui: &AppWindow) {
        let Mode::WakeSample { rec, .. } =
            std::mem::replace(&mut *self.mode.borrow_mut(), Mode::Idle)
        else {
            return;
        };
        let audio = rec.finish();
        let v = ui.global::<Voice>();
        v.set_test_level(0.0);
        v.set_wake_recording(false);
        let trimmed = match wake::check_sample(&audio) {
            Ok(t) => t,
            Err(e) => {
                self.refresh_wake(ui);
                v.set_wake_status(
                    format!("{} · TRY AGAIN", e.replace(": ", " · ").to_uppercase()).into(),
                );
                return;
            }
        };
        self.wake_samples.borrow_mut().push(trimmed);
        if self.wake_samples.borrow().len() < wake::SAMPLES_NEEDED {
            return self.refresh_wake(ui);
        }
        let samples = std::mem::take(&mut *self.wake_samples.borrow_mut());
        let built = wake::build_reference(&samples);
        // Listen with the new phrase if the wake word is on.
        self.apply_wake(ui);
        self.refresh_wake(ui);
        if let Err(e) = built {
            tracing::warn!("building the wake word failed: {e:#}");
            v.set_wake_status(
                format!(
                    "{} · RECORD AGAIN",
                    e.to_string().replace(": ", " · ").to_uppercase()
                )
                .into(),
            );
        }
    }

    /// RECORD AGAIN: forget the phrase and start over.
    fn wake_reset(&self, ui: &AppWindow) {
        if let Err(e) = wake::forget() {
            tracing::warn!("deleting the wake word failed: {e}");
        }
        self.wake_samples.borrow_mut().clear();
        *self.listener.borrow_mut() = None;
        ui.global::<Voice>().set_listening(false);
        ui.global::<Voice>().set_wake_heard("".into());
        self.refresh_wake(ui);
    }

    fn on_wake_event(&self, ui: &AppWindow, event: WakeEvent) {
        match event {
            WakeEvent::Heard { score } => {
                let v = ui.global::<Voice>();
                v.set_wake_heard(
                    format!(
                        "LAST HEARD {} · MATCH {score:.2}",
                        chrono::Local::now().format("%-I:%M %p")
                    )
                    .into(),
                );
                if !matches!(&*self.mode.borrow(), Mode::Idle) || ui.get_overlay() != Overlay::None
                {
                    return;
                }
                // Don't throw away a request that is being reviewed or edited.
                let t = ui.global::<Talk>();
                if t.get_open() && matches!(t.get_phase().as_str(), "countdown" | "editing") {
                    return;
                }
                self.stop_speaking();
                // Load the model while the request is spoken, not after it.
                let (model, language) = self.model();
                if model.is_downloaded() {
                    let _ = self.work.send(Work::Warm { model, language });
                }
                if ui.get_screen() == Screen::Idle {
                    ui.invoke_activity(); // wakes the screen
                }
                self.sound.borrow_mut().play(Pattern::Listen, 0.7);
                v.set_flash(true);
                self.chime_until.set(Some(Instant::now() + CHIME_FOR));
                *self.mode.borrow_mut() = Mode::WakeCapture {
                    until: Instant::now() + CAPTURE_TIMEOUT,
                };
                self.talk_open(ui);
                self.talk_phase(ui, "listening", "");
            }
            WakeEvent::Request(audio) => {
                if !matches!(&*self.mode.borrow(), Mode::WakeCapture { .. }) {
                    return; // cancelled
                }
                let (model, language) = self.model();
                if !model.is_downloaded() {
                    *self.mode.borrow_mut() = Mode::Idle;
                    if self.downloading.get().is_none() {
                        self.start_download(ui, model, None);
                    }
                    return self.talk_settle(
                        ui,
                        "THE SPEECH MODEL IS DOWNLOADING · TRY AGAIN IN A MINUTE",
                    );
                }
                let id = self.next_id.get();
                self.next_id.set(id + 1);
                *self.mode.borrow_mut() = Mode::Transcribing {
                    target: VoiceBox::Dash,
                    id,
                    wake: true,
                };
                self.talk_phase(ui, "transcribing", "");
                let _ = self.work.send(Work::Transcribe {
                    id,
                    audio,
                    model,
                    language,
                });
            }
            WakeEvent::NothingSaid => {
                if !matches!(&*self.mode.borrow(), Mode::WakeCapture { .. }) {
                    return;
                }
                *self.mode.borrow_mut() = Mode::Idle;
                self.talk_settle(ui, "DIDN'T HEAR A REQUEST");
            }
            WakeEvent::Failed(e) => {
                tracing::warn!("the wake-word listener stopped: {e}");
                *self.listener.borrow_mut() = None;
                let v = ui.global::<Voice>();
                v.set_listening(false);
                v.set_wake_status(format!("STOPPED LISTENING · {}", e.to_uppercase()).into());
                if matches!(&*self.mode.borrow(), Mode::WakeCapture { .. }) {
                    *self.mode.borrow_mut() = Mode::Idle;
                    self.talk_settle(ui, "STOPPED LISTENING");
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // The wake-word conversation

    fn talk_open(&self, ui: &AppWindow) {
        let t = ui.global::<Talk>();
        if !t.get_open() {
            self.talk_turns.set_vec(Vec::new());
            self.talk_kinds.borrow_mut().clear();
            self.talk_pending.set(false);
            t.set_draft("".into());
            t.set_open(true);
        }
        self.close_at.set(None);
    }

    fn talk_phase(&self, ui: &AppWindow, phase: &str, status: &str) {
        let t = ui.global::<Talk>();
        t.set_phase(phase.into());
        t.set_status(status.into());
    }

    /// Nothing is under way any more: show `status`, and close after a pause.
    fn talk_settle(&self, ui: &AppWindow, status: &str) {
        self.send_at.set(None);
        self.talk_phase(ui, "done", status);
        if !self.talk_pending.get() {
            let wait = if self.talk_turns.row_count() == 0 {
                TALK_NOTICE_FOR
            } else {
                TALK_CLOSE_AFTER
            };
            self.close_at.set(Some(Instant::now() + wait));
        }
    }

    /// Whisper is done with a wake-word request: show it for review, then send it.
    fn talk_transcribed(&self, ui: &AppWindow, res: Result<String, String>) {
        match res {
            Ok(text) if !text.trim().is_empty() => {
                ui.global::<Talk>().set_draft(text.trim().into());
                self.send_at.set(Some(Instant::now() + COUNTDOWN));
                self.talk_phase(ui, "countdown", "");
                self.talk_tick(ui);
            }
            Ok(_) => self.talk_settle(ui, "DIDN'T CATCH THAT"),
            Err(e) => self.talk_settle(ui, &e.replace(": ", " · ").to_uppercase()),
        }
    }

    /// Count down to sending, follow a reply as it arrives, and close when it's time.
    fn talk_tick(&self, ui: &AppWindow) {
        let t = ui.global::<Talk>();
        if !t.get_open() {
            return;
        }
        if let Some(at) = self.send_at.get() {
            let left = at.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.send_at.set(None);
                self.talk_send(ui, &t.get_draft());
            } else {
                let status = format!("SENDING IN {}", left.as_secs() + 1);
                if t.get_status() != status.as_str() {
                    t.set_status(status.into());
                }
            }
        }
        // The reply goes to the dashboard's answer card; show it here as well.
        if self.talk_pending.get() {
            let last = self.talk_turns.row_count().saturating_sub(1);
            if let Some(row) = self.talk_turns.row_data(last) {
                let d = ui.global::<Dash>();
                let done = !d.get_answer_busy() || !d.get_answer_visible();
                let now = TalkTurn {
                    reply: d.get_answer_text(),
                    actions: d.get_answer_actions(),
                    route: d.get_answer_route(),
                    busy: !done,
                    can_undo: d.get_answer_can_undo(),
                    ..row.clone()
                };
                if now != row {
                    self.talk_turns.set_row_data(last, now);
                }
                if done {
                    self.talk_pending.set(false);
                    if t.get_phase() == "done" {
                        self.close_at.set(Some(Instant::now() + TALK_CLOSE_AFTER));
                    }
                }
            }
        }
        if self.close_at.get().is_some_and(|at| Instant::now() >= at) {
            // Let it finish reading the reply aloud.
            let speaking = self
                .speaker
                .borrow()
                .as_ref()
                .is_some_and(|s| s.is_speaking());
            if speaking {
                self.close_at
                    .set(Some(Instant::now() + Duration::from_secs(2)));
            } else {
                self.talk_close(ui);
            }
        }
    }

    /// Send a request from the conversation, as if it were typed in the command bar.
    fn talk_send(&self, ui: &AppWindow, text: &str) {
        let text = text.trim().to_string();
        let t = ui.global::<Talk>();
        if text.is_empty() || !t.get_open() {
            return;
        }
        self.send_at.set(None);
        // Only the newest turn can be undone from here.
        for i in 0..self.talk_turns.row_count() {
            if let Some(mut row) = self.talk_turns.row_data(i) {
                if row.can_undo {
                    row.can_undo = false;
                    self.talk_turns.set_row_data(i, row);
                }
            }
        }
        self.talk_turns.push(TalkTurn {
            question: text.as_str().into(),
            busy: true,
            ..Default::default()
        });
        t.set_draft("".into());
        self.talk_phase(ui, "done", "");
        self.close_at.set(None);

        // Spoken, so the reply is read aloud (unless Settings says otherwise).
        self.armed.set(Some((VoiceBox::Dash, Instant::now())));
        let d = ui.global::<Dash>();
        d.set_result("".into());
        d.invoke_submit(text.into());
        self.armed.set(None);

        let last = self.talk_turns.row_count() - 1;
        let result = d.get_result();
        if result.is_empty() {
            // Went to the assistant: follow the answer card.
            self.talk_kinds.borrow_mut().push(TurnKind::Assistant);
            self.talk_pending.set(true);
            self.talk_tick(ui);
        } else {
            // A clock command (or a notice): done already.
            self.talk_kinds.borrow_mut().push(TurnKind::Clock);
            let mut row = self.talk_turns.row_data(last).unwrap_or_default();
            row.actions = result;
            row.busy = false;
            row.can_undo = d.get_can_undo();
            self.talk_turns.set_row_data(last, row);
            self.close_at.set(Some(Instant::now() + TALK_CLOSE_AFTER));
        }
    }

    fn talk_undo(&self, ui: &AppWindow) {
        let last = self.talk_turns.row_count().saturating_sub(1);
        let (Some(mut row), Some(kind)) = (
            self.talk_turns.row_data(last),
            self.talk_kinds.borrow().last().copied(),
        ) else {
            return;
        };
        let d = ui.global::<Dash>();
        match kind {
            TurnKind::Assistant => {
                d.invoke_answer_undo();
                row.actions = d.get_answer_actions();
                row.can_undo = d.get_answer_can_undo();
            }
            TurnKind::Clock => {
                d.invoke_undo();
                row.actions = d.get_result();
                row.can_undo = false;
            }
        }
        self.talk_turns.set_row_data(last, row);
        self.talk_touched();
    }

    /// A tap keeps the conversation open a while longer.
    fn talk_touched(&self) {
        if self.close_at.get().is_some() {
            self.close_at.set(Some(Instant::now() + TALK_CLOSE_AFTER));
        }
    }

    /// The request was tapped during the countdown: stop it and edit the text.
    fn talk_edit(&self, ui: &AppWindow) {
        if self.send_at.take().is_some() {
            self.talk_phase(ui, "editing", "");
            let t = ui.global::<Talk>();
            t.set_focus_draft(t.get_focus_draft().wrapping_add(1));
        }
    }

    /// ESC: stop the voice; else cancel the request under way; else close.
    fn talk_escape(&self, ui: &AppWindow) {
        if self.stop_speaking() {
            self.talk_touched();
            return;
        }
        let t = ui.global::<Talk>();
        let phase = t.get_phase();
        if phase == "done" || self.talk_turns.row_count() == 0 {
            return self.talk_close(ui);
        }
        if matches!(phase.as_str(), "listening" | "transcribing") {
            // A late transcript is ignored once the mode moves on.
            *self.mode.borrow_mut() = Mode::Idle;
        }
        t.set_draft("".into());
        self.talk_settle(ui, "CANCELLED");
    }

    fn talk_close(&self, ui: &AppWindow) {
        let t = ui.global::<Talk>();
        if !t.get_open() {
            return;
        }
        let hearing = matches!(
            &*self.mode.borrow(),
            Mode::WakeCapture { .. } | Mode::Transcribing { wake: true, .. }
        );
        if hearing {
            *self.mode.borrow_mut() = Mode::Idle;
        }
        self.stop_speaking();
        self.send_at.set(None);
        self.close_at.set(None);
        self.talk_pending.set(false);
        self.talk_turns.set_vec(Vec::new());
        self.talk_kinds.borrow_mut().clear();
        t.set_open(false);
        t.set_draft("".into());
        self.talk_phase(ui, "done", "");
        // Nothing is kept: this also stops a reply still arriving.
        ui.global::<Dash>().invoke_answer_close();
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

/// Clock summaries are uppercase labels ("REMINDER · CALL MOM · TODAY 5:00 PM"), and voices spell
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

const MAX_DISPLAY_VOICES: usize = 8;

/// Keep the Settings voice row fast and readable when speech-dispatcher exposes thousands of
/// espeak-ng language+variant entries.
fn curate_voices(all: Vec<voice::speak::VoiceInfo>, picked_id: &str) -> Vec<VoiceOption> {
    let to_opt = |v: &voice::speak::VoiceInfo| VoiceOption {
        id: v.id.clone().into(),
        name: v.name.to_uppercase().into(),
    };
    if all.len() <= MAX_DISPLAY_VOICES {
        return all.iter().map(to_opt).collect();
    }

    let picked = (!picked_id.is_empty())
        .then(|| all.iter().find(|v| v.id == picked_id))
        .flatten();

    let english: Vec<_> = all
        .iter()
        .filter(|v| v.language.to_ascii_lowercase().starts_with("en"))
        .collect();
    let lang_pool: Vec<_> = if english.is_empty() {
        all.iter().collect()
    } else {
        english
    };

    let base: Vec<_> = lang_pool
        .iter()
        .copied()
        .filter(|v| !v.id.contains('+') && !v.name.contains('+'))
        .collect();
    let pool = if base.is_empty() { lang_pool } else { base };

    let mut out = Vec::with_capacity(MAX_DISPLAY_VOICES);
    let mut seen = std::collections::HashSet::new();
    if let Some(p) = picked {
        seen.insert(p.name.to_uppercase());
        out.push(to_opt(p));
    }
    for v in pool {
        if out.len() >= MAX_DISPLAY_VOICES {
            break;
        }
        let upper = v.name.to_uppercase();
        if seen.insert(upper) {
            out.push(to_opt(v));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curates_large_voice_lists() {
        let mut all = Vec::new();
        for i in 0..50 {
            all.push(voice::speak::VoiceInfo {
                id: format!("af+{i}"),
                name: format!("Afrikaans+{i}"),
                language: "af".into(),
            });
        }
        for (id, name) in [
            ("en-us", "English (America)"),
            ("en-us+Alex", "English (America)+Alex"),
            ("en-gb", "English (Great Britain)"),
        ] {
            all.push(voice::speak::VoiceInfo {
                id: id.into(),
                name: name.into(),
                language: "en".into(),
            });
        }
        let curated = curate_voices(all, "en-us+Alex");
        assert!(curated.len() <= MAX_DISPLAY_VOICES);
        assert_eq!(curated[0].id.as_str(), "en-us+Alex");
        assert!(curated.iter().any(|v| v.id.as_str() == "en-us"));
        assert!(curated.iter().any(|v| v.id.as_str() == "en-gb"));
    }

    #[test]
    fn summaries_read_in_lowercase() {
        assert_eq!(
            speakable("REMINDER · CALL MOM · TODAY 5:00 PM"),
            "reminder · call mom · today 5:00 PM"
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
