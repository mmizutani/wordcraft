# Dictate questions and editing requests in the Assistant pane

- **Issue** [#147](https://github.com/mmizutani/wordcraft/issues/147)
- **Upstream document** `docs/ui-parity.md`

A desktop user can record up to a minute, review the transcript in the current document's
prompt, and send it to their selected assistant. The assistant keeps its existing knowledge,
role and document tools. The transcription service receives only the finished audio.

## Model choice

| Model | Interaction | Fit for WordCraft |
| --- | --- | --- |
| `gpt-transcribe` | Transcribes a finished recording | Selected. One upload on Finish produces editable text before a question or edit reaches the agent. |
| `gpt-live-transcribe` | Streams partial transcripts | Useful when words must appear while the user speaks. Requires an open streaming connection. |
| `gpt-live-1.1` | Full-duplex conversation with a backend agent | Supports spoken replies, interruptions and delegation. This composer only needs speech input. |
| `gpt-realtime-2.1` | A speech-to-speech model with reasoning and tool calls | Suited to a voice agent that owns the conversation. WordCraft already has a selected agent and an edit approval flow. |

OpenAI documents the transcription modes and the two conversation models in its
[transcription guide](https://developers.openai.com/api/docs/guides/transcription),
[GPT-Live-1.1 model card](https://developers.openai.com/api/docs/models/gpt-live-1.1) and
[GPT-Realtime-2.1 model card](https://developers.openai.com/api/docs/models/gpt-realtime-2.1).
WordCraft uses a Platform key because ChatGPT token sharing excludes the transcription API.
[Sign in with ChatGPT limitations](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations).
