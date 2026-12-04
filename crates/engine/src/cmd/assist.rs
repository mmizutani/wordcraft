//! The built-in assistant (#15): the Assistant pane and its conversations (`assist.*`), and the
//! writing actions that ask it to work on the selection (#18): Draft, Rewrite, Make Shorter, Make
//! Longer, Proofread and Summarize.
//!
//! A conversation is the window's. The assistant (`wordcraft-assist`) sits above the engine and
//! joins the shared document as a participant of its own, so these commands check what they are
//! given and hand the window a request ([`Session::push_ui_request`], an `assist` key naming what
//! to do), which the window acts on as the command returns. The window keeps
//! [`AssistantStatus`] up to date, and the commands are greyed out when there is no assistant to
//! ask. A session without a window (the MCP server, `wordcraft-cli run`) has none: there only the
//! pane toggle and the setting do anything.
//!
//! The settings are the person's (`Prefs::assistant`): `assist.defaultRole`, the role
//! assistants join a shared document with, never owner; `assist.allowUnattended`, whether an
//! assistant goes ahead when its agent asks permission in a turn a program asked for, which no
//! one is there to answer (refused unless the person allows it), while in the person's own turns
//! the Assistant pane asks them; and `assist.model` and `assist.effort`, what the assistant in use
//! runs from the next turn, per backend.
//!
//! `assist.showChange` selects what one of the assistant's tool calls changed, by the version of
//! the shared document it made.
//!
//! `assist.details` answers what the Assistant pane's Details shows: the conversation's steps, and
//! what runs it.
//!
//! Sign in with ChatGPT (#19): `assist.chatgpt.signIn` has the window open the browser to sign
//! in, `assist.chatgpt.cancelSignIn` stops a sign-in that waits for it, and
//! `assist.chatgpt.signOut` revokes and deletes the sign-in (File › Options › Account, and the
//! Assistant pane's Continue with ChatGPT). They are the person's alone: the window refuses them
//! from a script or an agent ([`AssistantStatus::chatgpt`] says where the sign-in stands), and
//! they take no key, go on no ribbon or toolbar and run as no macro's step ([`person_only`]).
//! Dictation's `assist.voice.*` actions use the same guard for microphone access, model setup
//! and the choice of transcription backend.
//!
//! What the assistant remembers across conversations (#86) is a file only the person writes:
//! `assist.memory` reads it, for the window's key holder, and `assist.memory.add`, `.edit`,
//! `.remove`, `.clear` and `.enabled` change it from the Assistant pane's Details › Memory, and `.keep`
//! and `.dismiss` answer what the model proposes there, `.keep` what the pane asks about a preference
//! whose changes keep being rejected. Documents are untrusted and a
//! kept preference outlasts them, so these writes are [`person_only`] too. The person's cases
//! (#107) are [`cases`]: `assist.memory.case.*` and `assist.memory.wall.*`, under the same guard.
//!
//! A writing action is a prompt of ours ([`prompts`]) asked like any other, so its edits are the
//! assistant's: tracked changes in its name while it is a suggester. The window gives the
//! assistant's copy the person's selection, or the caret at its end (`"at": "end"`) for what is
//! written after it.

use serde_json::{Value, json};

use crate::prefs::{MAX_CHOICE_CHARS, ModelChoice};
use crate::{AssistantPrefs, CmdError, CmdResult, CommandSpec, Session};

/// Most bytes of a prompt; the assistant refuses more.
pub const MAX_PROMPT: usize = 64 << 10;

/// Longest backend id taken, in characters.
const MAX_ID_CHARS: usize = 128;

/// What the window's assistant can do now. The window sets it every frame; a session without a
/// window keeps the default: no assistant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AssistantStatus {
    /// A window takes the `assist` requests.
    pub window: bool,
    /// An assistant is set up: a prompt starts a turn.
    pub ready: bool,
    /// A turn is running.
    pub busy: bool,
    /// No assistant runs in this app: the web app's backends would sign in or start agents,
    /// which take the desktop app (#26), so the buttons say that rather than how to set one up.
    pub desktop_only: bool,
    /// Where the window's ChatGPT sign-in stands (#19).
    pub chatgpt: ChatGptStatus,
}

/// Where the window's ChatGPT sign-in stands, for the Account commands (#19).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChatGptStatus {
    /// Nobody is signed in.
    #[default]
    SignedOut,
    /// A sign-in waits for the person to finish it in their browser.
    SigningIn,
    /// Someone is signed in.
    SignedIn,
    /// A sign-out is under way.
    SigningOut,
}

/// Why `assist.*` does nothing here.
const NO_WINDOW: &str = "the assistant works in the WordCraft window, with the Assistant pane";
/// Why a prompt can't start a turn yet. The tooltip on the assistant's buttons.
pub const NOT_SET_UP: &str = "Set up an assistant first: open the Assistant pane (Home › Assistant) to sign in or set up an agent";
/// Why a prompt can't start a turn in the web app.
pub const NEEDS_DESKTOP: &str = "The assistant needs the WordCraft desktop app: a web page can't sign in to ChatGPT or start an agent";
/// Why a sign-in or a sign-out waits.
const SIGNING_OUT: &str = "WordCraft is signing out of ChatGPT: wait for it to finish";
/// Why there is no sign-in to cancel.
const NO_SIGN_IN: &str = "no ChatGPT sign-in is waiting for your browser";
/// Why a sign-out waits for the sign-in.
const CANCEL_FIRST: &str = "a ChatGPT sign-in is waiting for your browser: cancel it first";
/// Why there is nothing to sign out of.
const NOT_SIGNED_IN: &str = "you aren't signed in to ChatGPT";
/// Why a prompt waits.
const ANSWERING: &str = "the assistant is still answering: stop it first";
/// Why there is nothing to stop.
const NOT_ANSWERING: &str = "the assistant isn't answering";
/// Why an action on the selected text waits.
const SELECT_FIRST: &str = "select the text first";
/// Why the assistant cannot use a block selection.
const CONTINUOUS_SELECTION: &str = "select one continuous range of text before asking the assistant";

/// Why the memory is the desktop app's.
const NO_MEMORY_HERE: &str = "the assistant's memory is kept by the WordCraft desktop app";

/// Most characters of a preference; the assistant's memory keeps no more.
pub const MAX_MEMORY_TEXT: usize = 280;

/// Longest preference id taken, in characters.
const MAX_MEMORY_ID: usize = 20;

/// Longest path `assist.knowledge` takes, in characters.
const MAX_PATH_CHARS: usize = 4096;

/// Longest tone `assist.rewrite` takes, in characters.
const MAX_TONE_CHARS: usize = 40;

pub fn specs() -> Vec<CommandSpec> {
    let mut specs = vec![
        CommandSpec::new("assist.pane", "Assistant", "Home › Assistant", pane)
            .params(r#"{"value"?: bool (omit to toggle)}"#)
            .key("Mod+Alt+Shift+A")
            .pure(),
        CommandSpec::new("assist.ask", "Ask the Assistant", "Home › Assistant", ask)
            .params(r#"{"prompt": string, "role"?: "viewer|commenter|suggester|editor" (this conversation's; another role than the conversation's starts a new one)}"#)
            .when(can_ask)
            .pure(),
        CommandSpec::new("assist.cancel", "Stop", "Home › Assistant", |s, _| {
            s.push_ui_request(json!({"assist": "cancel"}));
            Ok(json!({"stopping": true}))
        })
        .when(answering)
        .pure(),
        CommandSpec::new("assist.useDocument", "Use this document", "Home › Assistant", |s, _| {
            s.push_ui_request(json!({"assist": "useDocument"}));
            Ok(json!({"switched": true}))
        })
        .when(in_window)
        .pure(),
        CommandSpec::new("assist.backend", "Assistant", "Home › Assistant", backend)
            .params(r#"{"id"?: string (one the window offers; omit to list them)} → the assistants offered, whether each is ready, and the one chosen"#)
            .when(in_window)
            .pure(),
        CommandSpec::new("assist.details", "Assistant Details", "Home › Assistant", |s, _| {
            s.push_ui_request(json!({"assist": "details"}));
            Ok(json!({}))
        })
        .params(r#"{} → the conversation in summary, as the Assistant pane's Details shows it: what runs it (`properties`), its `turns` with their `steps`, the `agent`, the `model`, its `effort` (`effortAsked`: what was asked for, not said to have run) and what it used (`usage`)"#)
        .when(in_window)
        .pure(),
        CommandSpec::new("assist.knowledge", "Assistant Sources", "Home › Assistant", knowledge)
            .params(r#"{"add"?: string (a full path to read as a source, within the files File › Options › Agents lets commands use), "document"?: number (the id of another open document, as `view.switchWindows` lists them, to read as a source with its unsaved changes), "remove"?: number (which source, from 0)} → the sources the conversation holds: at most 8, 64 KiB of text each, 128 KiB in a turn, what was cut said. Adding reads the file in the background: `pending` counts those on their way, and what went wrong is in `error`. Attached text goes to the assistant's provider"#)
            .when(in_window)
            .pure(),
        CommandSpec::new("assist.model", "Model", "Home › Assistant", |s, v| choice(s, v, "model", "id"))
            .params(r#"{"id"?: string | null (a model the assistant in use offers; null goes back to its default; omit to read)} → what is chosen, what runs and what is offered. It applies from the next turn and keeps the conversation"#)
            .when(in_window)
            .pure(),
        CommandSpec::new("assist.effort", "Effort", "Home › Assistant", |s, v| choice(s, v, "effort", "level"))
            .params(r#"{"level"?: string | null (a reasoning level; null goes back to the default; omit to read)} → what is chosen, what runs and what is offered. It applies from the next turn and keeps the conversation"#)
            .when(in_window)
            .pure(),
        CommandSpec::new("assist.defaultRole", "Assistants Join As", "File › Options › Assistant", default_role)
            .params(r#"{"value"?: "viewer|commenter|suggester|editor" (omit to read it; never owner)}"#)
            .pure(),
        CommandSpec::new("assist.allowUnattended", "Allow Requests No One Can Answer", "File › Options › Assistant", allow_unattended)
            .params(r#"{"value"?: bool (omit to read it; true only while it is on: the person turns it on in File › Options › Assistant)} → whether an assistant goes ahead when its agent asks permission in a turn a program asked for (control channel, MCP), which no one is there to answer; false (the default): the request is refused, and the answer logged. Turning it off holds from a running turn's next request"#)
            .pure(),
        CommandSpec::new("assist.showChange", "Show the Change", "Home › Assistant", show_change)
            .params(r#"{"version": number (a tool call's last: the shared document's version once its changes were in), "from"?: number (its first; omit for one change)} → the text the conversation's assistant put in or changed in those versions is selected (others' changes among them left out), and the Review tab opens"#)
            .when(in_window)
            .pure(),
        CommandSpec::new("assist.chatgpt.signIn", "Sign In with ChatGPT", "File › Options › Account", |s, _| {
            s.push_ui_request(json!({"assist": "chatgptSignIn"}));
            Ok(json!({"signingIn": true}))
        })
        .params(r#"{} → your browser opens to sign in with your ChatGPT account (Plus or Pro), and the assistant can use ChatGPT once you have; while that sign-in waits, it opens again. Yours alone: from a script or an agent (control channel, MCP), as a macro's step or from a key it is an error, and it takes no key and goes on no ribbon or toolbar"#)
        .when(can_sign_in)
        .pure(),
        CommandSpec::new("assist.chatgpt.cancelSignIn", "Cancel Signing In with ChatGPT", "File › Options › Account", |s, _| {
            s.push_ui_request(json!({"assist": "chatgptCancel"}));
            Ok(json!({"cancelled": true}))
        })
        .params(r#"{} → the sign-in waiting for your browser stops (unless it is already finishing what the browser sent: then you are signed in). Yours alone, as signing in is"#)
        .when(signing_in)
        .pure(),
        CommandSpec::new("assist.chatgpt.signOut", "Sign Out of ChatGPT", "File › Options › Account", |s, _| {
            s.push_ui_request(json!({"assist": "chatgptSignOut"}));
            Ok(json!({"signingOut": true}))
        })
        .params(r#"{} → WordCraft deletes your ChatGPT sign-in and asks ChatGPT to end it. Yours alone, as signing in is"#)
        .when(can_sign_out)
        .pure(),
        CommandSpec::new("assist.voice.start", "Start Dictation", "Home › Assistant", |s, v| voice(s, v, "start"))
            .params("{} → record microphone audio for the editable assistant prompt. Yours alone, as signing in to ChatGPT is")
            .when(voice_here)
            .pure(),
        CommandSpec::new("assist.voice.finish", "Finish Dictation", "Home › Assistant", |s, v| voice(s, v, "finish"))
            .params("{} → stop recording and transcribe using the selected dictation backend. Yours alone, as signing in to ChatGPT is")
            .when(voice_here)
            .pure(),
        CommandSpec::new("assist.voice.cancel", "Cancel Dictation", "Home › Assistant", |s, v| voice(s, v, "cancel"))
            .params("{} → discard the pending recording or transcript. Yours alone, as signing in to ChatGPT is")
            .when(voice_here)
            .pure(),
        CommandSpec::new("assist.voice.install", "Set Up On-Device Dictation", "Home › Assistant", |s, v| voice(s, v, "install"))
            .params("{} → download the model used to transcribe on this device. Yours alone, as signing in to ChatGPT is")
            .when(voice_here)
            .pure(),
        CommandSpec::new("assist.voice.backend", "Dictation Backend", "Home › Assistant", |s, v| voice(s, v, "backend"))
            .params(r#"{"backend": "local|openai"} → select on-device transcription or the paid OpenAI API. Yours alone, as signing in to ChatGPT is"#)
            .when(voice_here)
            .pure(),
        CommandSpec::new("assist.memory", "What the Assistant Remembers", "Home › Assistant", |s, _| {
            s.push_ui_request(json!({"assist": "memory"}));
            Ok(json!({}))
        })
        .params(r#"{} → whether the assistant's memory is on, what it holds, and what the next turn sends and leaves out"#)
        .when(memory_here)
        .pure(),
        CommandSpec::new("assist.memory.add", "Remember This", "Home › Assistant", memory_add)
            .params(r#"{"text": string (at most 280 characters)} → a preference every later turn of every assistant gets. Yours alone: from a script or an agent (control channel, MCP), as a macro's step or from a key it is an error, and it takes no key and goes on no ribbon or toolbar"#)
            .when(memory_here)
            .pure(),
        CommandSpec::new("assist.memory.edit", "Edit a Preference", "Home › Assistant", memory_edit)
            .params(r#"{"id": string, "text"?: string (at most 280 characters), "off"?: bool (kept, but not sent)}. Yours alone, as `assist.memory.add` is"#)
            .when(memory_here)
            .pure(),
        CommandSpec::new("assist.memory.remove", "Remove a Preference", "Home › Assistant", memory_remove)
            .params(r#"{"id": string}. Yours alone, as `assist.memory.add` is"#)
            .when(memory_here)
            .pure(),
        CommandSpec::new("assist.memory.clear", "Clear What the Assistant Remembers", "Home › Assistant", |s, _| {
            s.push_ui_request(json!({"assist": "memory.clear"}));
            Ok(json!({"cleared": true}))
        })
        .params(r#"{}. Yours alone, as `assist.memory.add` is"#)
        .when(memory_here)
        .pure(),
        CommandSpec::new("assist.memory.enabled", "Use What the Assistant Remembers", "Home › Assistant", memory_enabled)
            .params(r#"{"value": bool} → off, nothing is sent and items stay until cleared. Yours alone, as `assist.memory.add` is"#)
            .when(memory_here)
            .pure(),
        CommandSpec::new("assist.memory.keep", "Keep This Preference", "Home › Assistant", memory_keep)
            .params(r#"{"proposal": number, "text"?: string (at most 280 characters, in place of what it proposed)} → the conversation's proposal becomes a preference; or {"id": string} → the preference the pane asks about stays, and its accepted and rejected counts start again. Yours alone, as `assist.memory.add` is"#)
            .when(memory_here)
            .pure(),
        CommandSpec::new("assist.memory.dismiss", "Not This Preference", "Home › Assistant", memory_dismiss)
            .params(r#"{"proposal": number} → the conversation's proposal goes, and the assistant's proposing it again shows nothing. Yours alone, as `assist.memory.add` is"#)
            .when(memory_here)
            .pure(),
        CommandSpec::new("assist.draft", "Draft with the Assistant", "Home › Assistant", draft)
            .params(r#"{"about": string (what to write)} → the assistant writes it at the caret (after the selection, if there is one)"#)
            .when(can_ask)
            .pure(),
        CommandSpec::new("assist.rewrite", "Rewrite", "Home › Assistant", rewrite)
            .params(r#"{"tone"?: string (e.g. "formal", "friendly"; at most 40 characters)} → the selected text, rewritten as the assistant's changes"#)
            .when(can_ask_selection)
            .pure(),
        CommandSpec::new("assist.shorten", "Make Shorter", "Home › Assistant", |s, _| act(s, prompts::SHORTEN.to_string(), false))
            .when(can_ask_selection)
            .pure(),
        CommandSpec::new("assist.expand", "Make Longer", "Home › Assistant", |s, _| act(s, prompts::EXPAND.to_string(), false))
            .when(can_ask_selection)
            .pure(),
        CommandSpec::new("assist.proofread", "Proofread", "Home › Assistant", |s, _| act(s, prompts::PROOFREAD.to_string(), false))
            .when(can_ask_selection)
            .pure(),
        CommandSpec::new("assist.summarize", "Summarize", "Home › Assistant", summarize)
            .params(r#"{"insert"?: bool (write the summary after the selection instead of in a comment on it)} → a summary of the selected text, or of the document when nothing is selected"#)
            .when(can_ask)
            .pure(),
    ];
    specs.extend(cases::specs());
    specs
}

fn in_window(s: &Session) -> Option<&'static str> {
    (!s.assistant.window).then_some(NO_WINDOW)
}

/// A prompt or a writing action can start a turn: a window with an assistant set up and not
/// answering, with a selection the assistant's copy can represent.
pub fn can_ask(s: &Session) -> Option<&'static str> {
    if !s.assistant.window {
        Some(NO_WINDOW)
    } else if !s.assistant.ready {
        Some(if s.assistant.desktop_only { NEEDS_DESKTOP } else { NOT_SET_UP })
    } else if s.assistant.busy {
        Some(ANSWERING)
    } else if s.column_segments().is_some() {
        // shortcut: block segments need context and selection transport before assistant turns can use them.
        Some(CONTINUOUS_SELECTION)
    } else {
        None
    }
}

/// Whether command `id` is the person's alone, run from its own button (or Search), never by
/// someone else's arrangement: signing in to ChatGPT or out of it (#19), and changing what the
/// assistant remembers (#86), which a document could otherwise plant, and microphone dictation.
/// It takes no key and goes
/// on no ribbon or Quick Access Toolbar (an agent could put it where the person presses or clicks
/// for something else: [`crate::RibbonLayout`]), and the window refuses it as a macro's step
/// (anyone may have written the macro) and addressed to another document.
pub fn person_only(id: &str) -> bool {
    id.starts_with("assist.chatgpt.") || id.starts_with("assist.memory.") || id.starts_with("assist.voice.")
}

fn voice_here(s: &Session) -> Option<&'static str> {
    in_window(s).or_else(|| s.assistant.desktop_only.then_some(NEEDS_DESKTOP))
}

fn voice(s: &mut Session, v: &Value, action: &str) -> CmdResult {
    let mut request = json!({"assist": "voice", "action": action});
    if action == "backend" {
        let backend = v
            .get("backend")
            .and_then(Value::as_str)
            .filter(|b| matches!(*b, "local" | "openai"))
            .ok_or_else(|| CmdError::Params("`backend`: local or openai".into()))?;
        request["backend"] = json!(backend);
    }
    s.push_ui_request(request);
    Ok(json!({}))
}

/// The memory is the window's, on the desktop.
fn memory_here(s: &Session) -> Option<&'static str> {
    if !s.assistant.window {
        Some(NO_WINDOW)
    } else if s.assistant.desktop_only {
        Some(NO_MEMORY_HERE)
    } else {
        None
    }
}

/// The text in `v["text"]`: trimmed, not empty, at most [`MAX_MEMORY_TEXT`] characters.
fn memory_text(v: &Value) -> Result<String, CmdError> {
    let text = match v.get("text") {
        Some(Value::String(t)) => t.trim(),
        None | Some(Value::Null) => return Err(CmdError::Params("missing `text`: what the assistant should remember".into())),
        Some(_) => return Err(CmdError::Params("`text` must be text".into())),
    };
    if text.is_empty() || text.chars().count() > MAX_MEMORY_TEXT {
        return Err(CmdError::Params(format!("`text`: what the assistant should remember, at most {MAX_MEMORY_TEXT} characters")));
    }
    Ok(text.to_string())
}

/// The preference in `v["id"]`, as `assist.memory` names it.
fn memory_id(v: &Value) -> Result<String, CmdError> {
    v.get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.chars().count() <= MAX_MEMORY_ID)
        .map(str::to_string)
        .ok_or_else(|| CmdError::Params("`id`: a preference's, as `assist.memory` lists them".into()))
}

fn memory_add(s: &mut Session, v: &Value) -> CmdResult {
    let text = memory_text(v)?;
    s.push_ui_request(json!({"assist": "memory.add", "text": text}));
    Ok(json!({"added": true}))
}

fn memory_edit(s: &mut Session, v: &Value) -> CmdResult {
    let id = memory_id(v)?;
    let text = if v.get("text").is_some_and(|t| !t.is_null()) { Some(memory_text(v)?) } else { None };
    let off = match v.get("off") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err(CmdError::Params("`off` must be true or false".into())),
    };
    if text.is_none() && off.is_none() {
        return Err(CmdError::Params("say what changes: `text`, `off` or both".into()));
    }
    s.push_ui_request(json!({"assist": "memory.edit", "id": id, "text": text, "off": off}));
    Ok(json!({"edited": true}))
}

fn memory_remove(s: &mut Session, v: &Value) -> CmdResult {
    let id = memory_id(v)?;
    s.push_ui_request(json!({"assist": "memory.remove", "id": id}));
    Ok(json!({"removed": true}))
}

/// The proposal in `v["proposal"]`: a number from 1, as the conversation gives it.
fn memory_proposal(v: &Value) -> Result<u64, CmdError> {
    v.get("proposal")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .ok_or_else(|| CmdError::Params("`proposal`: the conversation's, a whole number from 1".into()))
}

fn memory_keep(s: &mut Session, v: &Value) -> CmdResult {
    if v.get("id").is_some_and(|id| !id.is_null()) {
        let id = memory_id(v)?;
        s.push_ui_request(json!({"assist": "memory.keep", "id": id}));
        return Ok(json!({"kept": true}));
    }
    let proposal = memory_proposal(v)?;
    let text = if v.get("text").is_some_and(|t| !t.is_null()) { Some(memory_text(v)?) } else { None };
    s.push_ui_request(json!({"assist": "memory.keep", "proposal": proposal, "text": text}));
    Ok(json!({"kept": true}))
}

fn memory_dismiss(s: &mut Session, v: &Value) -> CmdResult {
    let proposal = memory_proposal(v)?;
    s.push_ui_request(json!({"assist": "memory.dismiss", "proposal": proposal}));
    Ok(json!({"dismissed": true}))
}

fn memory_enabled(s: &mut Session, v: &Value) -> CmdResult {
    let Some(value) = v.get("value").and_then(Value::as_bool) else {
        return Err(CmdError::Params("`value` must be true or false".into()));
    };
    s.push_ui_request(json!({"assist": "memory.enabled", "value": value}));
    Ok(json!({"value": value}))
}

/// The ChatGPT sign-in is the window's, on the desktop.
fn account(s: &Session) -> Option<&'static str> {
    if !s.assistant.window {
        Some(NO_WINDOW)
    } else if s.assistant.desktop_only {
        Some(NEEDS_DESKTOP)
    } else {
        None
    }
}

/// A sign-in can start, or the browser open again for the one that waits.
fn can_sign_in(s: &Session) -> Option<&'static str> {
    account(s).or((s.assistant.chatgpt == ChatGptStatus::SigningOut).then_some(SIGNING_OUT))
}

/// A sign-in waits for the browser.
fn signing_in(s: &Session) -> Option<&'static str> {
    account(s).or((s.assistant.chatgpt != ChatGptStatus::SigningIn).then_some(NO_SIGN_IN))
}

/// Someone is signed in, and nothing else is under way.
fn can_sign_out(s: &Session) -> Option<&'static str> {
    account(s).or(match s.assistant.chatgpt {
        ChatGptStatus::SignedIn => None,
        ChatGptStatus::SigningIn => Some(CANCEL_FIRST),
        ChatGptStatus::SigningOut => Some(SIGNING_OUT),
        ChatGptStatus::SignedOut => Some(NOT_SIGNED_IN),
    })
}

/// An action on the selected text can start: [`can_ask`], with text selected.
pub fn can_ask_selection(s: &Session) -> Option<&'static str> {
    can_ask(s).or_else(|| s.sel.is_collapsed().then_some(SELECT_FIRST))
}

fn answering(s: &Session) -> Option<&'static str> {
    in_window(s).or((!s.assistant.busy).then_some(NOT_ANSWERING))
}

/// Show or hide the Assistant pane; the window puts the keyboard in its prompt box when it opens.
fn pane(s: &mut Session, v: &Value) -> CmdResult {
    let open = match v.get("value") {
        None | Some(Value::Null) => !s.view.assistant_pane,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(CmdError::Params("`value` must be true or false".into())),
    };
    s.view.assistant_pane = open;
    s.push_ui_request(json!({"assist": "pane", "open": open}));
    Ok(json!({"value": open}))
}

/// The prompt in `v["prompt"]`: trimmed, not empty, at most [`MAX_PROMPT`] bytes.
pub(crate) fn prompt_param(v: &Value, key: &str) -> Result<String, CmdError> {
    let text = match v.get(key) {
        Some(Value::String(t)) => t.trim(),
        None | Some(Value::Null) => return Err(CmdError::Params(format!("missing `{key}`: what the assistant should do"))),
        Some(_) => return Err(CmdError::Params(format!("`{key}` must be text"))),
    };
    if text.is_empty() {
        return Err(CmdError::Params(format!("`{key}` is empty: say what the assistant should do")));
    }
    if text.len() > MAX_PROMPT {
        return Err(CmdError::Params(format!("`{key}` is longer than {} KB", MAX_PROMPT >> 10)));
    }
    Ok(text.to_string())
}

/// The role in `v["role"]`, by its name: one an assistant may have, never owner.
fn role_param(v: &Value) -> Result<Option<&'static str>, CmdError> {
    match v.get("role") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(name)) => AssistantPrefs::role_named(name).map(|r| Some(r.name())).map_err(CmdError::Params),
        Some(_) => Err(CmdError::Params("`role`: viewer, commenter, suggester or editor".into())),
    }
}

/// Ask the window's assistant: it starts a conversation first when there is none (sharing the
/// document, if it isn't shared), or a new one for another role.
fn ask(s: &mut Session, v: &Value) -> CmdResult {
    let prompt = prompt_param(v, "prompt")?;
    let role = role_param(v)?;
    s.push_ui_request(json!({"assist": "ask", "prompt": prompt, "role": role}));
    Ok(json!({"asked": true}))
}

/// Ask a writing action's `prompt`; `at_end`: the assistant starts with the caret at the end of
/// the selection instead of with the selection.
fn act(s: &mut Session, prompt: String, at_end: bool) -> CmdResult {
    if prompt.len() > MAX_PROMPT {
        return Err(CmdError::Params(format!("what to write is longer than {} KB", MAX_PROMPT >> 10)));
    }
    let request = if at_end {
        json!({"assist": "ask", "prompt": prompt, "role": null, "at": "end"})
    } else {
        json!({"assist": "ask", "prompt": prompt, "role": null})
    };
    s.push_ui_request(request);
    Ok(json!({"asked": true}))
}

/// Draft new text about `about` at the caret.
fn draft(s: &mut Session, v: &Value) -> CmdResult {
    let about = prompt_param(v, "about")?;
    act(s, prompts::DRAFT.replace("{about}", &about), true)
}

/// Rewrite the selected text, in the tone asked for if any.
fn rewrite(s: &mut Session, v: &Value) -> CmdResult {
    let tone = match v.get("tone") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(t)) => {
            let t = t.trim();
            if t.chars().count() > MAX_TONE_CHARS || t.chars().any(char::is_control) {
                return Err(CmdError::Params(format!("`tone`: a word or two, such as \"formal\" (at most {MAX_TONE_CHARS} characters)")));
            }
            if t.is_empty() { String::new() } else { prompts::TONE.replace("{tone}", t) }
        }
        Some(_) => return Err(CmdError::Params("`tone` must be text".into())),
    };
    act(s, prompts::REWRITE.replace("{tone}", &tone), false)
}

/// Summarize the selected text, or the document with nothing selected, in a comment or after it.
fn summarize(s: &mut Session, v: &Value) -> CmdResult {
    let insert = match v.get("insert") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(CmdError::Params("`insert` must be true or false".into())),
    };
    let what = if s.sel.is_collapsed() { prompts::THE_DOCUMENT } else { prompts::THE_SELECTION };
    let template = if insert { prompts::SUMMARIZE_HERE } else { prompts::SUMMARIZE };
    act(s, template.replace("{what}", what), insert)
}

/// Choose the assistant new conversations use, or list them.
fn backend(s: &mut Session, v: &Value) -> CmdResult {
    let id = match v.get("id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => {
            let id = id.trim();
            if id.is_empty() || id.chars().count() > MAX_ID_CHARS || id.chars().any(char::is_control) {
                return Err(CmdError::Params(format!("`id`: an assistant's id, as `assist.backend` lists them (at most {MAX_ID_CHARS} characters)")));
            }
            Some(id.to_string())
        }
        Some(_) => return Err(CmdError::Params("`id` must be text".into())),
    };
    s.push_ui_request(json!({"assist": "backend", "id": id}));
    Ok(json!({"id": id}))
}

/// The sources the person attached to the conversation: add one by its path, held to the files
/// commands can use here, remove one, or list them.
fn knowledge(s: &mut Session, v: &Value) -> CmdResult {
    let add = match v.get("add") {
        None | Some(Value::Null) => None,
        Some(Value::String(path)) if !path.trim().is_empty() && path.chars().count() <= MAX_PATH_CHARS => Some(path.clone()),
        Some(_) => return Err(CmdError::Params(format!("`add`: a file's full path (at most {MAX_PATH_CHARS} characters)"))),
    };
    if let Some(path) = &add {
        crate::file_access::check_read(path).map_err(CmdError::Failed)?;
    }
    let remove = match v.get("remove") {
        None | Some(Value::Null) => None,
        Some(n) => Some(n.as_u64().ok_or_else(|| CmdError::Params("`remove`: which source, a whole number from 0".into()))?),
    };
    let document = match v.get("document") {
        None | Some(Value::Null) => None,
        Some(x) => {
            let shown = s.document_id();
            let open = x.as_u64().filter(|id| *id != shown && s.documents().iter().any(|d| d.id == *id));
            Some(open.ok_or_else(|| CmdError::Params("`document`: the id of another open document".into()))?)
        }
    };
    // `document` in a request says which window it is for, so this goes by another name.
    s.push_ui_request(json!({"assist": "knowledge", "add": add, "source": document, "remove": remove}));
    Ok(json!({}))
}

/// Read what is chosen for the assistant in use, or choose: the window knows which assistant
/// that is, and keeps the choice for it (`Prefs::assistant`). `which` is `model` or `effort`, and
/// `key` the param that holds it.
fn choice(s: &mut Session, v: &Value, which: &str, key: &str) -> CmdResult {
    let value = match v.get(key) {
        None => None,
        Some(Value::Null) => Some(Value::Null),
        Some(Value::String(text)) if ModelChoice::valid(text) => Some(json!(text.trim())),
        Some(_) => return Err(CmdError::Params(format!("`{key}`: text of at most {MAX_CHOICE_CHARS} characters, or null for the default"))),
    };
    s.push_ui_request(match &value {
        Some(value) => json!({"assist": "choice", "which": which, "set": true, "value": value}),
        None => json!({"assist": "choice", "which": which, "set": false}),
    });
    Ok(json!({which: value}))
}

/// The role assistants join a shared document with (File › Options › Assistant).
fn default_role(s: &mut Session, v: &Value) -> CmdResult {
    match v.get("value") {
        None | Some(Value::Null) => {}
        Some(Value::String(name)) => s.prefs.assistant.default_role = AssistantPrefs::role_named(name).map_err(CmdError::Params)?,
        Some(_) => return Err(CmdError::Params("`value`: viewer, commenter, suggester or editor".into())),
    }
    Ok(json!({"value": s.prefs.assistant.default_role().name()}))
}

/// Whether an assistant goes ahead when its agent asks permission in a turn no one can answer
/// (File › Options › Assistant). It is the person's consent: a command, which any script can
/// run, reads it and turns it off, never on; the window's checkbox turns it on for the person's
/// own click.
fn allow_unattended(s: &mut Session, v: &Value) -> CmdResult {
    match v.get("value") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(false)) => s.prefs.assistant.allow_unattended = false,
        Some(Value::Bool(true)) if s.prefs.assistant.allow_unattended => {}
        Some(Value::Bool(true)) => {
            return Err(CmdError::Failed("only you can allow what agents ask when no one can answer: File › Options › Assistant".into()));
        }
        Some(_) => return Err(CmdError::Params("`value` must be true or false".into())),
    }
    Ok(json!({"value": s.prefs.assistant.allow_unattended}))
}

/// Show the change an assistant's tool call made: the window selects it in the shared document.
fn show_change(s: &mut Session, v: &Value) -> CmdResult {
    let version = match v.get("version") {
        Some(Value::Number(n)) => n.as_u64().filter(|v| *v > 0),
        None | Some(Value::Null) => return Err(CmdError::Params("missing `version`: a tool call's, as the conversation gives it".into())),
        Some(_) => None,
    };
    let version = version.ok_or_else(|| CmdError::Params("`version`: a tool call's, a whole number from 1".into()))?;
    let from = match v.get("from") {
        None | Some(Value::Null) => version,
        Some(f) => f
            .as_u64()
            .filter(|f| (1..=version).contains(f))
            .ok_or_else(|| CmdError::Params("`from`: a tool call's first version, from 1 to `version`".into()))?,
    };
    s.push_ui_request(json!({"assist": "show", "version": version, "from": from}));
    Ok(json!({"version": version, "from": from}))
}

/// What the writing actions ask the assistant (#18): our own words, in one place. The window
/// sends the document around the selection with each prompt (`wordcraft_assist::Context`) and
/// gives the assistant's copy the selection, so they speak of "the selected text" and "the
/// caret". The actions' names in menus are the interface's (translated); these stay English.
pub mod prompts {
    /// `assist.draft`: `{about}` is what to write.
    pub const DRAFT: &str = "Draft new text about this: {about}\n\nWrite it at the caret with type_text, in the document's language and style, as sentences or paragraphs that fit where the caret is. Don't change the text that is already there.";
    /// `assist.rewrite`: `{tone}` is [`TONE`] with the tone asked for, or nothing.
    pub const REWRITE: &str = "Rewrite the selected text so it reads better{tone}, keeping what it says and its language. It is selected in your copy of the document: replace it with type_text, and change nothing outside it.";
    /// The tone `assist.rewrite` was asked for, in [`REWRITE`].
    pub const TONE: &str = ", in a {tone} tone";
    /// `assist.shorten`.
    pub const SHORTEN: &str = "Make the selected text shorter: keep what it says and drop what it doesn't need, in its language and style. It is selected in your copy of the document: replace it with type_text, and change nothing outside it.";
    /// `assist.expand`.
    pub const EXPAND: &str = "Make the selected text longer: add the detail, examples or explanation it needs, keeping what it says, its language and its style. It is selected in your copy of the document: replace it with type_text, and change nothing outside it.";
    /// `assist.proofread`.
    pub const PROOFREAD: &str = "Proofread the selected text: correct its spelling, grammar and punctuation, and nothing else, keeping its wording and style. It is selected in your copy of the document: replace it with the corrected text with type_text, and change nothing outside it. If nothing needs correcting, change nothing and say so.";
    /// `assist.summarize`: `{what}` is [`THE_SELECTION`] or [`THE_DOCUMENT`].
    pub const SUMMARIZE: &str = "Summarize {what} in a few sentences, in its language; get_text reads what the context leaves out. Put the summary in a comment on it: call execute with the command review.newComment and the params {\"text\": the summary}. Don't change the text.";
    /// `assist.summarize {insert: true}`: the caret is at the end of the selection.
    pub const SUMMARIZE_HERE: &str = "Summarize {what} in a few sentences, in its language; get_text reads what the context leaves out. Write the summary at the caret with type_text, as a paragraph of its own: start a new paragraph first (execute text.newParagraph) unless the caret is in an empty one. Change nothing else.";
    /// What [`SUMMARIZE`] and [`SUMMARIZE_HERE`] summarize with text selected.
    pub const THE_SELECTION: &str = "the selected text";
    /// … and with nothing selected.
    pub const THE_DOCUMENT: &str = "the document";
}

pub mod cases;

#[cfg(test)]
mod tests;
