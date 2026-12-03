//! Microphone dictation fills the editable prompt; only Send starts an assistant turn.

use crate::WordApp;

#[derive(Default)]
pub(crate) struct State {
    #[cfg(not(target_arch = "wasm32"))]
    active: Option<Active>,
    pub(crate) notice: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
struct Active {
    document: u64,
    context: (Option<wordcraft_engine::room::Role>, String, Option<wordcraft_assist::cases::CaseRef>),
    phase: Phase,
}

#[cfg(not(target_arch = "wasm32"))]
enum Phase {
    Recording(super::voice_capture::Recording),
    Stopping(super::voice_capture::Recording),
    Ready(Vec<u8>),
    Transcribing(std::sync::mpsc::Receiver<Result<String, String>>),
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
    }
    app.assist.voice.notice = None;
}

pub(crate) fn tick(app: &mut WordApp) {
    #[cfg(not(target_arch = "wasm32"))]
    poll(app);
    #[cfg(target_arch = "wasm32")]
    let _ = app;
}

#[cfg(not(target_arch = "wasm32"))]
fn context(app: &WordApp) -> (Option<wordcraft_engine::room::Role>, String, Option<wordcraft_assist::cases::CaseRef>) {
    (app.assist.role, app.ui.assistant.clone(), super::cases::bound_for(app))
}

#[cfg(not(target_arch = "wasm32"))]
fn poll(app: &mut WordApp) {
    let Some(mut current) = app.assist.voice.active.take() else { return };
    // A result belongs only to the document and conversation configuration that requested it.
    if current.document != app.session.document_id() || current.context != context(app) || !app.session.view.assistant_pane || !super::desktop(app) {
        return;
    }
    let finished = match &mut current.phase {
        Phase::Recording(recording) | Phase::Stopping(recording) => recording.poll().map(|r| r.map(Either::Audio)),
        Phase::Transcribing(rx) => match rx.try_recv() {
            Ok(result) => Some(result.map(Either::Text)),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err(tl!("Transcription stopped unexpectedly. Try again.").into())),
        },
        Phase::Ready(_) => None,
    };
    match finished {
        Some(Ok(Either::Audio(wav))) => {
            let finishing = matches!(current.phase, Phase::Stopping(_));
            current.phase = Phase::Ready(wav);
            app.assist.voice.active = Some(current);
            if finishing {
                finish(app);
            }
        }
        Some(Ok(Either::Text(text))) => {
            let text = text.trim();
            if text.is_empty() {
                app.assist.voice.notice = Some(tl!("No speech was recognized. Try again.").into());
            } else {
                if !app.assist.prompt.is_empty() && !app.assist.prompt.ends_with(char::is_whitespace) {
                    app.assist.prompt.push('\n');
                }
                app.assist.prompt.push_str(text);
                app.assist.focus_prompt = super::FOCUS_FRAMES;
                app.assist.voice.notice = Some(tl!("Review the transcript, then choose Send.").into());
            }
        }
        Some(Err(error)) => app.assist.voice.notice = Some(error),
        None => app.assist.voice.active = Some(current),
    }
    if active(app)
        && let Some(ctx) = &app.ctx
    {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

#[cfg(not(target_arch = "wasm32"))]
enum Either {
    Audio(Vec<u8>),
    Text(String),
}

#[cfg(not(target_arch = "wasm32"))]
fn start(app: &mut WordApp) {
    cancel(app);
    match super::voice_capture::Recording::start() {
        Ok(recording) => {
            app.assist.voice.active = Some(Active { document: app.session.document_id(), context: context(app), phase: Phase::Recording(recording) });
        }
        Err(error) => app.assist.voice.notice = Some(error),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn finish(app: &mut WordApp) {
    let Some(mut current) = app.assist.voice.active.take() else { return };
    current.phase = match current.phase {
        Phase::Recording(recording) => {
            recording.stop();
            Phase::Stopping(recording)
        }
        Phase::Ready(wav) => {
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = app.ctx.clone();
            let result = std::thread::Builder::new().name("voice-transcription".into()).spawn(move || {
                let result = wordcraft_assist::chatgpt::transcribe(&wav);
                let _ = tx.send(result);
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            });
            if let Err(error) = result {
                app.assist.voice.notice = Some(format!("{}: {error}", tl!("Transcription couldn't start")));
                return;
            }
            Phase::Transcribing(rx)
        }
        phase => phase,
    };
    app.assist.voice.active = Some(current);
}

pub(crate) fn controls(app: &mut WordApp, ui: &mut egui::Ui, color: egui::Color32) {
    #[cfg(not(target_arch = "wasm32"))]
    if super::desktop(app) {
        if app.assist.voice.active.as_ref().is_some_and(|a| a.document != app.session.document_id()) {
            ui.label(egui::RichText::new(tl!("Dictation belongs to another document.")).small().color(color));
            return;
        }
        ui.label(
            egui::RichText::new(tl!("Microphone audio is sent to OpenAI for paid transcription when you choose Finish. Up to 60 seconds."))
                .small()
                .color(color),
        );
        let phase = app.assist.voice.active.as_ref().map(|a| match &a.phase {
            Phase::Recording(_) => (tl!("Recording…"), true, tl!("Cancel dictation")),
            Phase::Stopping(_) => (tl!("Finishing recording…"), false, tl!("Cancel dictation")),
            Phase::Ready(_) => (tl!("Recording stopped. Choose Finish to transcribe."), true, tl!("Cancel dictation")),
            Phase::Transcribing(_) => (tl!("Transcribing…"), false, tl!("Discard transcript")),
        });
        ui.horizontal_wrapped(|ui| {
            if let Some((status, can_finish, cancel_label)) = phase {
                ui.label(egui::RichText::new(status).small().color(color));
                if ui.add_enabled(can_finish, egui::Button::new(tl!("Finish"))).clicked() && person_asked(app, ui.ctx()) {
                    finish(app);
                }
                if ui.button(cancel_label).clicked() {
                    cancel(app);
                }
            } else {
                let configured = wordcraft_assist::chatgpt::voice_configured();
                let busy = app.conversation().is_some_and(|a| a.is_busy());
                let enabled = configured && app.has_document() && !busy;
                let button = ui.add_enabled(enabled, egui::Button::new(tl!("Start dictation")));
                let button = if !configured {
                    button.on_disabled_hover_text(tl!(
                        "Set WORDCRAFT_OPENAI_API_KEY before starting WordCraft. Transcription uses the OpenAI API separately from the assistant's sign-in."
                    ))
                } else {
                    button
                };
                if button.clicked() && person_asked(app, ui.ctx()) {
                    start(app);
                }
                if !configured {
                    ui.label(egui::RichText::new(tl!("Requires an OpenAI API key.")).small().color(color));
                }
            }
        });
    } else {
        ui.label(egui::RichText::new(tl!("Microphone dictation needs the desktop app.")).small().color(color));
    }
    #[cfg(target_arch = "wasm32")]
    ui.label(egui::RichText::new(tl!("Microphone dictation needs the desktop app.")).small().color(color));
    if let Some(notice) = &app.assist.voice.notice {
        ui.label(egui::RichText::new(notice).small().color(color));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn person_asked(app: &mut WordApp, ctx: &egui::Context) -> bool {
    if app.input_from_control(ctx) {
        app.assist.voice.notice = Some(tl!("Only you can start or transcribe a microphone recording: click it yourself.").into());
        false
    } else {
        true
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn pending() -> (WordApp, std::sync::mpsc::Sender<Result<String, String>>) {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Document")), crate::Services::default());
        app.session.view.assistant_pane = true;
        app.assist.prompt = "Typed draft".into();
        let (tx, rx) = std::sync::mpsc::channel();
        app.assist.voice.active = Some(Active { document: app.session.document_id(), context: context(&app), phase: Phase::Transcribing(rx) });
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

    #[test]
    fn transcription_failure_keeps_the_typed_draft() {
        let (mut app, tx) = pending();
        tx.send(Err("No speech was recognized".into())).unwrap();
        tick(&mut app);
        assert_eq!(app.assist.prompt, "Typed draft");
        assert_eq!(app.assist.voice.notice.as_deref(), Some("No speech was recognized"));
        assert!(!active(&app));
    }

    #[test]
    fn recording_at_the_limit_waits_locally_for_finish() {
        let (mut app, _tx) = pending();
        app.assist.voice.active.as_mut().unwrap().phase = Phase::Ready(vec![1, 2, 3]);
        tick(&mut app);
        assert!(matches!(app.assist.voice.active.as_ref().map(|a| &a.phase), Some(Phase::Ready(wav)) if wav == &[1, 2, 3]));
        assert_eq!(app.assist.prompt, "Typed draft");
        cancel(&mut app);
        assert!(!active(&app));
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
    fn control_click_cannot_transcribe_the_locally_held_recording() {
        use egui_kittest::kittest::Queryable;
        let (mut app, _tx) = pending();
        app.assist.voice.active.as_mut().unwrap().phase = Phase::Ready(vec![1, 2, 3]);
        let mut harness = egui_kittest::Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        harness.run_steps(5);
        let pos = harness.get_by_label("Finish").rect().center();
        let (request, _reply) = crate::control::ControlRequest::new("ui.click", serde_json::json!({"x": pos.x, "y": pos.y}));
        let ctx = harness.ctx.clone();
        assert!(matches!(crate::control::handle(harness.state_mut(), &ctx, &request), crate::control::Outcome::Done(_)));
        for _ in 0..20 {
            let mut input = std::mem::take(harness.input_mut());
            harness.state_mut().raw_input_hook(&ctx, &mut input);
            *harness.input_mut() = input;
            harness.step();
        }
        assert!(matches!(harness.state().assist.voice.active.as_ref().map(|a| &a.phase), Some(Phase::Ready(_))));
        assert!(harness.state().assist.voice.notice.as_ref().is_some_and(|notice| notice.contains("click it yourself")));
    }

    #[test]
    fn the_pane_reviews_a_transcript_before_sending() {
        use egui_kittest::kittest::Queryable;

        let mut app = WordApp::new(
            wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(
                "Service Agreement\nThe contract notice period is 30 days.\nAll other terms remain unchanged.",
            )),
            crate::Services::default(),
        );
        app.assist_with(Box::new(wordcraft_assist::Fake::named("WordCraft Assistant").then(vec![
            wordcraft_assist::Step::tool("select_text", serde_json::json!({"text": "30 days"})),
            wordcraft_assist::Step::tool("type_text", serde_json::json!({"text": "60 days"})),
        ])));
        app.session.view.assistant_pane = true;
        let original = app.session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1440.0, 1000.0)).with_pixels_per_point(1.0).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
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
        assert!(h.query_by_label("Start dictation").is_some());
        shot(&mut h, "ready");

        let (tx, rx) = std::sync::mpsc::channel();
        let app = h.state_mut();
        app.assist.voice.active = Some(Active { document: app.session.document_id(), context: context(app), phase: Phase::Transcribing(rx) });
        frames(&mut h);
        assert!(h.query_by_label("Transcribing…").is_some());
        assert!(h.query_by_label("Discard transcript").is_some());
        shot(&mut h, "transcribing");

        tx.send(Ok("Change the contract notice period from 30 days to 60 days.".into())).unwrap();
        frames(&mut h);
        assert_eq!(h.state().assist.prompt, "Change the contract notice period from 30 days to 60 days.");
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
