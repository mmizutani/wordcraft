//! Microphone dictation fills the editable prompt; only Send starts an assistant turn.

use crate::WordApp;
use serde_json::Value;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::json;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};

pub(crate) const YOURS: &str = "Only you can control microphone dictation: click its controls yourself.";

#[derive(Default)]
pub(crate) struct State {
    #[cfg(not(target_arch = "wasm32"))]
    active: Option<Active>,
    #[cfg(not(target_arch = "wasm32"))]
    backend: Backend,
    #[cfg(not(target_arch = "wasm32"))]
    installing: Option<Task<()>>,
    #[cfg(not(target_arch = "wasm32"))]
    repair: bool,
    pub(crate) notice: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Backend {
    #[default]
    Local,
    OpenAi,
}

#[cfg(not(target_arch = "wasm32"))]
struct Active {
    document: u64,
    context: (Option<wordcraft_engine::room::Role>, String, Option<wordcraft_assist::cases::CaseRef>),
    backend: Backend,
    phase: Phase,
}

#[cfg(not(target_arch = "wasm32"))]
enum Phase {
    Recording(super::voice_capture::Recording),
    Stopping(super::voice_capture::Recording),
    Ready(Arc<Vec<u8>>),
    Transcribing { task: Task<String>, wav: Arc<Vec<u8>> },
}

#[cfg(not(target_arch = "wasm32"))]
struct Task<T> {
    result: Receiver<Result<T, String>>,
    cancelled: Arc<AtomicBool>,
}

#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + 'static> Task<T> {
    fn start(
        name: &str,
        ctx: Option<egui::Context>,
        work: impl FnOnce(Arc<AtomicBool>) -> Result<T, String> + Send + 'static,
    ) -> Result<Self, String> {
        let (tx, result) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let answer = work(flag);
                let _ = tx.send(answer);
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            })
            .map_err(|error| format!("Couldn't start {name}: {error}"))?;
        Ok(Self { result, cancelled })
    }

    fn poll(&self) -> Option<Result<T, String>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(tl!("Dictation work stopped unexpectedly. Try again.").into())),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

pub(crate) fn active(app: &WordApp) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    return app.assist.voice.active.is_some();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = app;
        false
    }
}

pub(crate) fn cancel(app: &mut WordApp) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.assist.voice.active = None;
        app.assist.voice.backend = Backend::Local;
    }
    app.assist.voice.notice = None;
}

pub(crate) fn tick(app: &mut WordApp) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(result) = app.assist.voice.installing.as_ref().and_then(Task::poll) {
            app.assist.voice.installing = None;
            app.assist.voice.notice = Some(match result {
                Ok(()) => {
                    app.assist.voice.repair = false;
                    tl!("The local voice model is ready. Audio will stay on this device.").into()
                }
                Err(error) => error,
            });
        }
        poll(app);
        if (active(app) || app.assist.voice.installing.is_some())
            && let Some(ctx) = &app.ctx
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = app;
}

#[cfg(not(target_arch = "wasm32"))]
fn context(app: &WordApp) -> (Option<wordcraft_engine::room::Role>, String, Option<wordcraft_assist::cases::CaseRef>) {
    (app.assist.role, app.ui.assistant.clone(), super::cases::bound_for(app))
}

#[cfg(not(target_arch = "wasm32"))]
fn available(app: &WordApp, backend: Backend) -> Result<(), String> {
    match backend {
        Backend::Local if !app.services.settings_dir.as_deref().is_some_and(wordcraft_assist::voice_model::installed) => {
            Err(tl!("Download the local voice model first, or explicitly choose OpenAI API (paid).").into())
        }
        Backend::OpenAi if !wordcraft_assist::chatgpt::voice_configured() => {
            Err(tl!("Set WORDCRAFT_OPENAI_API_KEY before starting WordCraft to use paid OpenAI transcription.").into())
        }
        _ => Ok(()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn poll(app: &mut WordApp) {
    let Some(mut current) = app.assist.voice.active.take() else { return };
    // A result belongs only to the document and conversation configuration that requested it.
    if current.document != app.session.document_id() || current.context != context(app) || !app.session.view.assistant_pane || !super::desktop(app) {
        return;
    }
    let finished = match &mut current.phase {
        Phase::Recording(recording) | Phase::Stopping(recording) => recording.poll().map(|r| r.map(Output::Audio)),
        Phase::Transcribing { task, .. } => task.poll().map(|r| r.map(Output::Text)),
        Phase::Ready(_) => None,
    };
    match finished {
        Some(Ok(Output::Audio(wav))) => {
            let finishing = matches!(current.phase, Phase::Stopping(_));
            current.phase = Phase::Ready(Arc::new(wav));
            app.assist.voice.active = Some(current);
            if finishing && let Err(error) = finish(app) {
                app.assist.voice.notice = Some(error);
            }
        }
        Some(Ok(Output::Text(text))) if !text.trim().is_empty() => {
            if current.backend == Backend::Local {
                app.assist.voice.repair = false;
            }
            if !app.assist.prompt.is_empty() && !app.assist.prompt.ends_with(char::is_whitespace) {
                app.assist.prompt.push('\n');
            }
            app.assist.prompt.push_str(text.trim());
            app.assist.focus_prompt = super::FOCUS_FRAMES;
            app.assist.voice.notice = Some(tl!("Review the transcript, then choose Send.").into());
        }
        Some(result) => {
            if current.backend == Backend::Local {
                app.assist.voice.repair = true;
            }
            app.assist.voice.notice = Some(result.err().unwrap_or_else(|| tl!("No speech was recognized. Try again.").into()));
            if let Phase::Transcribing { wav, .. } = current.phase {
                current.phase = Phase::Ready(wav);
                app.assist.voice.active = Some(current);
            }
        }
        None => app.assist.voice.active = Some(current),
    }
}

#[cfg(not(target_arch = "wasm32"))]
enum Output {
    Audio(Vec<u8>),
    Text(String),
}

pub(crate) fn handle(app: &mut WordApp, req: &Value) -> Result<Value, String> {
    if !app.assist.by_person || app.ctx.as_ref().is_some_and(|ctx| app.input_from_control(ctx)) {
        return Err(tl!(YOURS).into());
    }
    if !super::desktop(app) {
        return Err(tl!("Microphone dictation needs the desktop app.").into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.session.view.assistant_pane = true;
        let result = match req.get("action").and_then(Value::as_str) {
            Some("start") => start(app),
            Some("finish") => finish(app),
            Some("cancel") => {
                if app.assist.voice.installing.take().is_some() {
                    app.assist.voice.notice = Some(tl!("Voice model download cancelled.").into());
                } else {
                    cancel(app);
                }
                Ok(())
            }
            Some("install") => install(app),
            Some("backend") => {
                let backend = match req.get("backend").and_then(Value::as_str) {
                    Some("local") => Backend::Local,
                    Some("openai") => Backend::OpenAi,
                    _ => return Err("Choose local or openai transcription.".into()),
                };
                if app.assist.voice.installing.is_some() || app.assist.voice.active.as_ref().is_some_and(|a| !matches!(a.phase, Phase::Ready(_))) {
                    return Err(tl!("Finish or cancel the current dictation work first.").into());
                }
                if let Some(current) = &mut app.assist.voice.active {
                    current.backend = backend;
                } else {
                    app.assist.voice.backend = backend;
                }
                app.assist.voice.notice = None;
                Ok(())
            }
            _ => Err("Unknown microphone dictation action.".into()),
        };
        app.assist.voice.notice = result.as_ref().err().cloned().or_else(|| app.assist.voice.notice.take());
        result.map(|()| json!({}))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = req;
        Err(tl!("Microphone dictation needs the desktop app.").into())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn start(app: &mut WordApp) -> Result<(), String> {
    if active(app) || app.assist.voice.installing.is_some() {
        return Err(tl!("Finish or cancel the current dictation work first.").into());
    }
    if !app.has_document() || app.conversation().is_some_and(|a| a.is_busy()) {
        return Err(tl!("Open a document and wait for the assistant to finish first.").into());
    }
    let backend = app.assist.voice.backend;
    available(app, backend)?;
    let recording = super::voice_capture::Recording::start()?;
    app.assist.voice.backend = Backend::Local;
    app.assist.voice.notice = None;
    app.assist.voice.active =
        Some(Active { document: app.session.document_id(), context: context(app), backend, phase: Phase::Recording(recording) });
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn finish(app: &mut WordApp) -> Result<(), String> {
    let current = app.assist.voice.active.as_ref().ok_or(tl!("No recording is waiting to finish."))?;
    if current.document != app.session.document_id() || current.context != context(app) {
        return Err(tl!("Dictation belongs to another document or conversation.").into());
    }
    let backend = current.backend;
    available(app, backend)?;
    let Some(mut current) = app.assist.voice.active.take() else { return Err(tl!("No recording is waiting to finish.").into()) };
    current.phase = match current.phase {
        Phase::Recording(recording) => {
            recording.stop();
            Phase::Stopping(recording)
        }
        Phase::Ready(wav) => {
            let model = app.services.settings_dir.as_ref().map(|dir| wordcraft_assist::voice_model::path(dir));
            let audio = Arc::clone(&wav);
            let task = Task::start("voice-transcription", app.ctx.clone(), move |cancelled| match backend {
                Backend::Local => wordcraft_assist::local_voice::transcribe(
                    model.as_deref().ok_or("The application settings folder is unavailable.")?,
                    &audio,
                    cancelled,
                ),
                Backend::OpenAi => wordcraft_assist::chatgpt::transcribe(&audio),
            });
            match task {
                Ok(task) => Phase::Transcribing { task, wav },
                Err(error) => {
                    current.phase = Phase::Ready(wav);
                    app.assist.voice.active = Some(current);
                    return Err(error);
                }
            }
        }
        phase => {
            current.phase = phase;
            app.assist.voice.active = Some(current);
            return Err(tl!("Transcription is already working.").into());
        }
    };
    app.assist.voice.notice = None;
    app.assist.voice.active = Some(current);
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn install(app: &mut WordApp) -> Result<(), String> {
    if active(app) || app.assist.voice.installing.is_some() {
        return Err(tl!("Cancel the current dictation work before downloading the model.").into());
    }
    let settings = app.services.settings_dir.clone().ok_or(tl!("The application settings folder is unavailable."))?;
    app.assist.voice.installing =
        Some(Task::start("voice-model-download", app.ctx.clone(), move |cancelled| wordcraft_assist::voice_model::install(&settings, &cancelled))?);
    app.assist.voice.notice = None;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn command(app: &mut WordApp, id: &str, params: Value) {
    if let Err(error) = app.run(id, params) {
        app.assist.voice.notice = Some(error);
    }
}

fn status_label(ui: &mut egui::Ui, text: egui::RichText, announce: bool) {
    let label = ui.label(text);
    if announce {
        ui.ctx().accesskit_node_builder(label.id, |node| node.set_live(egui::accesskit::Live::Polite));
    }
}

pub(crate) fn controls(app: &mut WordApp, ui: &mut egui::Ui, color: egui::Color32) {
    #[cfg(not(target_arch = "wasm32"))]
    if super::desktop(app) {
        if app.assist.voice.active.as_ref().is_some_and(|a| a.document != app.session.document_id()) {
            ui.label(egui::RichText::new(tl!("Dictation belongs to another document.")).small().color(color));
            return;
        }
        let backend = app.assist.voice.active.as_ref().map(|a| a.backend).unwrap_or(app.assist.voice.backend);
        let can_choose = app.assist.voice.installing.is_none() && app.assist.voice.active.as_ref().is_none_or(|a| matches!(a.phase, Phase::Ready(_)));
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(can_choose, |ui| {
                ui.menu_button(if backend == Backend::Local { tl!("On-device") } else { tl!("OpenAI API (paid)") }, |ui| {
                    for (choice, label, id) in [(Backend::Local, "On-device (default)", "local"), (Backend::OpenAi, "OpenAI API (paid)", "openai")] {
                        if ui.selectable_label(backend == choice, tl!(label)).clicked() {
                            command(app, "assist.voice.backend", json!({"backend":id}));
                            ui.close();
                        }
                    }
                });
            });
            if backend == Backend::Local {
                ui.label(egui::RichText::new(tl!("Audio stays here. No API key.")).small().color(color));
            }
        });
        let backend = app.assist.voice.active.as_ref().map(|a| a.backend).unwrap_or(app.assist.voice.backend);
        let available = available(app, backend);
        let local_ready = backend == Backend::Local && available.is_ok();
        if backend == Backend::OpenAi {
            ui.label(
                egui::RichText::new(tl!("Finish sends this recording to OpenAI for paid transcription. There is no automatic cloud fallback."))
                    .small()
                    .color(color),
            );
        }
        if app.assist.voice.installing.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(tl!("Downloading multilingual Whisper base (148 MB)…"));
                if ui.button(tl!("Cancel download")).clicked() {
                    command(app, "assist.voice.cancel", json!({}));
                }
            });
        } else {
            if backend == Backend::Local && (!local_ready || app.assist.voice.repair) {
                if !local_ready && app.services.settings_dir.is_some() {
                    // A manual install changes the file without sending the pane an event.
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
                }
                let label = if local_ready { tl!("Download again (148 MB)") } else { tl!("Download from Hugging Face (148 MB)") };
                let button = ui
                    .add_enabled(!active(app) && app.services.settings_dir.is_some(), egui::Button::new(label))
                    .on_hover_text(tl!(
                        "Download multilingual Whisper base once from Hugging Face. After installation, recording and transcription work offline."
                    ))
                    .on_disabled_hover_text(tl!("Cancel dictation before downloading; WordCraft also needs its application settings folder."));
                if button.clicked() {
                    command(app, "assist.voice.install", json!({}));
                }
            }
            let phase = app.assist.voice.active.as_ref().map(|a| match &a.phase {
                Phase::Recording(_) => (tl!("Recording… (up to 60 seconds)"), true, tl!("Cancel dictation")),
                Phase::Stopping(_) => (tl!("Finishing recording…"), false, tl!("Cancel dictation")),
                Phase::Ready(_) => (tl!("Recording stopped. Choose Finish to transcribe."), true, tl!("Cancel dictation")),
                Phase::Transcribing { .. } => (
                    if a.backend == Backend::Local { tl!("Transcribing on this device…") } else { tl!("Transcribing with OpenAI…") },
                    false,
                    tl!("Discard transcript"),
                ),
            });
            ui.horizontal_wrapped(|ui| {
                if let Some((status, can_finish, cancel_label)) = phase {
                    status_label(ui, egui::RichText::new(status).small().color(color), app.assist.voice.notice.is_none());
                    if ui.add_enabled(can_finish && available.is_ok(), egui::Button::new(tl!("Finish"))).clicked() {
                        command(app, "assist.voice.finish", json!({}));
                    }
                    if ui.button(cancel_label).clicked() {
                        command(app, "assist.voice.cancel", json!({}));
                    }
                } else if backend == Backend::OpenAi || local_ready {
                    let enabled = available.is_ok() && app.has_document() && !app.conversation().is_some_and(|a| a.is_busy());
                    let button = ui.add_enabled(enabled, egui::Button::new(tl!("Start dictation")));
                    let button = if let Err(why) = available { button.on_disabled_hover_text(why) } else { button };
                    if button.clicked() {
                        command(app, "assist.voice.start", json!({}));
                    }
                    if backend == Backend::OpenAi && !wordcraft_assist::chatgpt::voice_configured() {
                        ui.label(egui::RichText::new(tl!("OpenAI API key required.")).small().color(color));
                    }
                }
            });
        }
    } else {
        ui.label(egui::RichText::new(tl!("Microphone dictation needs the desktop app.")).small().color(color));
    }
    #[cfg(target_arch = "wasm32")]
    ui.label(egui::RichText::new(tl!("Microphone dictation needs the desktop app.")).small().color(color));
    if let Some(notice) = &app.assist.voice.notice {
        status_label(ui, egui::RichText::new(notice).small().color(color), true);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn the_pane_defaults_to_on_device_dictation_without_an_api_key() {
        use egui_kittest::kittest::Queryable;
        let (mut app, _tx) = pending();
        cancel(&mut app);
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 1000.0)).build_eframe(move |_| app);
        h.run_steps(5);
        assert!(h.query_by_label("On-device").is_some());
        assert!(h.query_by_label("Audio stays here. No API key.").is_some());
        h.get_by_label("On-device").click();
        h.run_steps(2);
        assert!(h.query_by_label("OpenAI API (paid)").is_some());
    }

    fn pending() -> (WordApp, std::sync::mpsc::Sender<Result<String, String>>) {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Document")), crate::Services::default());
        app.session.view.assistant_pane = true;
        app.assist.prompt = "Typed draft".into();
        let (tx, rx) = std::sync::mpsc::channel();
        app.assist.voice.active = Some(Active {
            document: app.session.document_id(),
            context: context(&app),
            backend: Backend::Local,
            phase: Phase::Transcribing { task: Task { result: rx, cancelled: Arc::new(AtomicBool::new(false)) }, wav: Arc::new(vec![1, 2, 3]) },
        });
        (app, tx)
    }

    #[test]
    fn transcription_appends_to_the_editable_draft_without_sending() {
        let (mut app, tx) = pending();
        app.assist.prompt.push_str(" kept while working");
        tx.send(Ok("Dictated words.".into())).unwrap();
        tick(&mut app);
        assert_eq!(app.assist.prompt, "Typed draft kept while working\nDictated words.");
        assert!(!active(&app));
        assert!(app.conversation().is_none());
        assert_eq!(app.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Document");
    }

    #[test]
    fn cancelled_hidden_and_other_document_results_cannot_fill_the_draft() {
        for change in ["cancel", "hidden", "document"] {
            let (mut app, tx) = pending();
            match change {
                "cancel" => cancel(&mut app),
                "hidden" => app.session.view.assistant_pane = false,
                _ => app.session.set_document(wordcraft_doc::Document::from_text("Other")),
            }
            let _ = tx.send(Ok("Must be discarded".into()));
            tick(&mut app);
            assert_eq!(app.assist.prompt, "Typed draft", "{change}");
            assert!(!active(&app), "{change}");
        }
    }

    fn assert_announcement(h: &egui_kittest::Harness<'_, WordApp>, text: &str) {
        use egui::accesskit::{Live, Role};
        use egui_kittest::kittest::{NodeT, Queryable};

        let announcement = h.query_by(|node| node.role() == Role::Label && node.data().live() == Some(Live::Polite));
        assert_eq!(announcement.and_then(|node| node.accesskit_node().value()), Some(text.to_owned()));
    }

    #[test]
    fn transcription_failure_announces_the_error_and_keeps_the_typed_draft() {
        let (app, tx) = pending();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 1000.0)).build_eframe(move |_| app);
        h.run_steps(5);
        tx.send(Err("No speech was recognized".into())).unwrap();
        h.run_steps(2);
        let app = h.state();
        assert_eq!(app.assist.prompt, "Typed draft");
        assert_eq!(app.assist.voice.notice.as_deref(), Some("No speech was recognized"));
        assert!(matches!(app.assist.voice.active.as_ref().map(|a| &a.phase), Some(Phase::Ready(_))));
        assert_announcement(&h, "No speech was recognized");
    }

    #[test]
    fn recording_at_the_limit_announces_that_it_is_waiting_for_finish() {
        let (app, _tx) = pending();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 1000.0)).build_eframe(move |_| app);
        h.run_steps(5);
        h.state_mut().assist.voice.active.as_mut().unwrap().phase =
            Phase::Recording(super::super::voice_capture::Recording::completed(Ok(vec![1, 2, 3])));
        h.run_steps(2);
        let app = h.state();
        assert!(matches!(app.assist.voice.active.as_ref().map(|a| &a.phase), Some(Phase::Ready(wav)) if wav.as_slice() == [1, 2, 3]));
        assert_eq!(app.assist.prompt, "Typed draft");
        assert_announcement(&h, "Recording stopped. Choose Finish to transcribe.");
        cancel(h.state_mut());
        assert!(!active(h.state()));
    }

    fn put_model_metadata_fixture(settings: &std::path::Path) -> std::io::Result<()> {
        let path = wordcraft_assist::voice_model::path(settings);
        let folder = path.parent().ok_or_else(|| std::io::Error::other("missing voice model folder"))?;
        std::fs::create_dir(folder)?;
        // Only the file size is probed here. Inference verifies the real model's digest.
        std::fs::File::create_new(path)?.set_len(147_951_465)
    }

    #[test]
    fn an_open_pane_detects_a_manually_installed_model() {
        use egui_kittest::kittest::Queryable;

        let settings = std::env::temp_dir().join(format!("wordcraft-test-voice-refresh-{}", std::process::id()));
        std::fs::create_dir(&settings).unwrap();
        let (mut app, _tx) = pending();
        cancel(&mut app);
        app.services.settings_dir = Some(settings.clone());
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 1000.0)).build_eframe(move |_| app);
        h.run_steps(5);
        assert!(h.query_by_label("Download from Hugging Face (148 MB)").is_some());

        put_model_metadata_fixture(&settings).unwrap();
        h.run_steps(3);
        let ready = h.query_by_label("Start dictation").is_some();
        std::fs::remove_dir_all(&settings).unwrap();
        assert!(ready, "the open pane offers dictation after the model is copied");
    }

    #[test]
    fn changed_conversation_configuration_discards_pending_text() {
        for change in ["backend", "role", "new conversation", "web"] {
            let (mut app, tx) = pending();
            match change {
                "backend" => app.ui.assistant = "another backend".into(),
                "role" => app.assist.role = Some(wordcraft_engine::room::Role::Viewer),
                "new conversation" => app.assist_with(Box::new(wordcraft_assist::Fake::new())),
                _ => app.assist_as_web(),
            }
            let _ = tx.send(Ok("Must be discarded".into()));
            tick(&mut app);
            assert_eq!(app.assist.prompt, "Typed draft", "{change}");
            assert!(!active(&app), "{change}");
        }
    }

    #[test]
    fn reviewed_dictation_and_typed_drafts_stay_with_their_document() {
        let (mut app, tx) = pending();
        let first = app.session.document_id();
        tx.send(Ok("Dictated words.".into())).unwrap();
        tick(&mut app);
        app.run("file.new", serde_json::json!({})).unwrap();
        let second = app.session.document_id();
        assert_ne!(first, second);
        assert!(app.assist.prompt.is_empty());
        app.assist.prompt = "Other document draft".into();
        app.show_document(first).unwrap();
        assert_eq!(app.assist.prompt, "Typed draft\nDictated words.");
        app.show_document(second).unwrap();
        assert_eq!(app.assist.prompt, "Other document draft");
    }

    #[test]
    fn control_clicks_cannot_transcribe_or_change_the_backend() {
        use egui_kittest::kittest::Queryable;
        let (mut app, _tx) = pending();
        app.assist.voice.active.as_mut().unwrap().phase = Phase::Ready(Arc::new(vec![1, 2, 3]));
        let settings = std::env::temp_dir().join(format!("wordcraft-test-voice-control-{}", std::process::id()));
        std::fs::create_dir(&settings).unwrap();
        put_model_metadata_fixture(&settings).unwrap();
        app.services.settings_dir = Some(settings.clone());
        let mut harness = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(move |_| app);
        let control_click = |h: &mut egui_kittest::Harness<'_, WordApp>, label| {
            let pos = h.get_by_label(label).rect().center();
            let (request, _reply) = crate::control::ControlRequest::new("ui.click", serde_json::json!({"x": pos.x, "y": pos.y}));
            let ctx = h.ctx.clone();
            assert!(matches!(crate::control::handle(h.state_mut(), &ctx, &request), craft::automation::control::Reply::AfterInput));
            h.run_steps(20);
        };
        harness.run_steps(5);
        control_click(&mut harness, "Finish");
        assert!(matches!(harness.state().assist.voice.active.as_ref().map(|a| &a.phase), Some(Phase::Ready(_))));
        assert!(harness.state().assist.voice.notice.as_ref().is_some_and(|notice| notice.contains("click its controls yourself")));

        harness.get_by_label("On-device").click();
        harness.run_steps(5);
        control_click(&mut harness, "OpenAI API (paid)");
        assert!(harness.state().assist.voice.active.as_ref().is_some_and(|current| current.backend == Backend::Local));
        assert!(harness.query_by_label("OpenAI API (paid)").is_none(), "the injected choice reached and closed its menu");
        std::fs::remove_dir_all(&settings).unwrap();
    }

    #[test]
    fn local_failure_retains_audio_for_an_explicit_cloud_choice() {
        let (mut app, tx) = pending();
        tx.send(Err("The local model is damaged. Download it again.".into())).unwrap();
        tick(&mut app);
        let current = app.assist.voice.active.as_ref().unwrap();
        assert!(current.backend == Backend::Local);
        assert!(matches!(&current.phase, Phase::Ready(wav) if wav.as_slice() == [1, 2, 3]));
        assert!(app.assist.voice.repair);
        app.run("assist.voice.backend", json!({"backend":"openai"})).unwrap();
        let current = app.assist.voice.active.as_ref().unwrap();
        assert!(current.backend == Backend::OpenAi);
        assert!(matches!(current.phase, Phase::Ready(_)), "choosing cloud never uploads audio");
        cancel(&mut app);
        assert!(app.assist.voice.backend == Backend::Local, "the next recording defaults to local");
    }

    #[test]
    fn paid_choice_is_available_without_a_local_model_and_never_starts_work() {
        let (mut app, _tx) = pending();
        cancel(&mut app);
        assert!(available(&app, Backend::Local).is_err());
        app.run("assist.voice.backend", json!({"backend":"openai"})).unwrap();
        assert!(app.assist.voice.backend == Backend::OpenAi);
        assert!(!active(&app));
        app.run("assist.voice.backend", json!({"backend":"local"})).unwrap();
        assert!(app.assist.voice.backend == Backend::Local);
    }

    #[test]
    fn cancelling_local_work_sets_its_abort_flag() {
        let (mut app, _tx) = pending();
        let Some(Active { phase: Phase::Transcribing { task, .. }, .. }) = &app.assist.voice.active else { panic!("pending inference") };
        let flag = Arc::clone(&task.cancelled);
        app.run("assist.voice.cancel", json!({})).unwrap();
        assert!(flag.load(Ordering::Acquire));
        assert!(!active(&app));
    }

    #[test]
    fn model_download_reports_cancellation_or_success_without_changing_the_draft() {
        for cancelled in [true, false] {
            let (mut app, _tx) = pending();
            cancel(&mut app);
            let (tx, result) = mpsc::channel();
            let flag = Arc::new(AtomicBool::new(false));
            app.assist.voice.installing = Some(Task { result, cancelled: Arc::clone(&flag) });
            if cancelled {
                app.run("assist.voice.cancel", json!({})).unwrap();
                assert!(flag.load(Ordering::Acquire));
                assert!(tx.send(Ok(())).is_err());
            } else {
                tx.send(Ok(())).unwrap();
            }
            tick(&mut app);
            assert!(app.assist.voice.installing.is_none());
            let expected =
                if cancelled { "Voice model download cancelled." } else { "The local voice model is ready. Audio will stay on this device." };
            assert_eq!(app.assist.voice.notice.as_deref(), Some(expected));
            assert_eq!(app.assist.prompt, "Typed draft");
        }
    }

    #[test]
    fn search_equivalent_start_and_setup_open_the_pane_before_reporting_missing_setup() {
        let (mut app, _tx) = pending();
        cancel(&mut app);
        for id in ["assist.voice.start", "assist.voice.install"] {
            app.session.view.assistant_pane = false;
            assert!(app.run(id, json!({})).is_err(), "no model/settings; no microphone or download starts");
            assert!(app.session.view.assistant_pane, "{id} brings its status into view");
        }
    }

    #[test]
    fn the_pane_reviews_a_transcript_before_sending() {
        use egui_kittest::kittest::Queryable;

        let local_settings = std::env::var_os("WORDCRAFT_VOICE_LOCAL_SETTINGS").map(PathBuf::from);
        let local_wav = std::env::var_os("WORDCRAFT_VOICE_LOCAL_WAV").map(PathBuf::from);
        assert_eq!(local_settings.is_some(), local_wav.is_some(), "local evidence needs settings and a WAV path together");
        let mut app = WordApp::new(
            wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(
                "Service Agreement\nThe contract notice period is 30 days.\nAll other terms remain unchanged.",
            )),
            crate::Services { settings_dir: local_settings, ..crate::Services::default() },
        );
        app.assist_with(Box::new(wordcraft_assist::Fake::named("WordCraft Assistant").then(vec![
            wordcraft_assist::Step::tool("select_text", serde_json::json!({"text": "30 days"})),
            wordcraft_assist::Step::tool("type_text", serde_json::json!({"text": "60 days"})),
        ])));
        app.session.view.assistant_pane = true;
        let original = app.session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 1000.0)).with_pixels_per_point(1.0).build_eframe(move |_| app);
        h.input_mut().max_texture_side = Some(8192);
        let frames = |h: &mut egui_kittest::Harness<'_, WordApp>| {
            for _ in 0..6 {
                h.step();
            }
        };
        let shot = |h: &mut egui_kittest::Harness<'_, WordApp>, name: &str| {
            if let Some(dir) = std::env::var_os("WORDCRAFT_VOICE_SCREENSHOTS") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                h.render().unwrap().save(dir.join(format!("{name}.png"))).unwrap();
            }
        };
        frames(&mut h);
        assert!(h.query_by_label("Start dictation").is_some() || h.query_by_label("Download from Hugging Face (148 MB)").is_some());
        shot(&mut h, "ready");

        let (tx, rx) = std::sync::mpsc::channel();
        let app = h.state_mut();
        let phase = match &local_wav {
            Some(path) => Phase::Ready(Arc::new(std::fs::read(path).unwrap())),
            None => Phase::Transcribing { task: Task { result: rx, cancelled: Arc::new(AtomicBool::new(false)) }, wav: Arc::new(vec![1, 2, 3]) },
        };
        app.assist.voice.active = Some(Active { document: app.session.document_id(), context: context(app), backend: Backend::Local, phase });
        if local_wav.is_some() {
            app.run("assist.voice.finish", json!({})).unwrap();
        }
        frames(&mut h);
        assert!(h.query_by_label("Transcribing on this device…").is_some());
        assert!(h.query_by_label("Discard transcript").is_some());
        shot(&mut h, "transcribing");

        if local_wav.is_some() {
            for _ in 0..12000 {
                h.step();
                if !active(h.state()) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let recognized = h.state().assist.prompt.to_lowercase();
            assert!(recognized.contains("contract") && recognized.contains("notice") && recognized.contains("days"), "{recognized}");
        } else {
            tx.send(Ok("Change the contract notice period from 30 days to 60 days.".into())).unwrap();
            frames(&mut h);
            assert_eq!(h.state().assist.prompt, "Change the contract notice period from 30 days to 60 days.");
        }
        assert!(h.query_by_label("Review the transcript, then choose Send.").is_some());
        assert!(!active(h.state()));
        assert!(h.state().conversation().is_none(), "transcription never sends the prompt");
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), original);
        shot(&mut h, "review-transcript");

        h.get_by_label("Send").click();
        for _ in 0..4000 {
            h.step();
            if h.state().conversation().is_some_and(|a| !a.is_busy()) && h.state().share_settled() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(h.state().assist.prompt.is_empty());
        let mut accepted = wordcraft_engine::Session::new(h.state().session.doc.clone());
        accepted.run("review.acceptAll", &serde_json::json!({})).unwrap();
        assert_eq!(accepted.doc.plain_text(wordcraft_doc::StoryRef::Body), original.replace("30 days", "60 days"));
        assert!(h.state().session.doc.revisions.iter().any(|r| r.author == "WordCraft Assistant"));
        frames(&mut h);
        shot(&mut h, "sent-tracked-edit");
    }
}
