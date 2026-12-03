//! Transcribe a finished microphone recording with the user's OpenAI Platform account.

use super::http;

const URL: &str = "https://api.openai.com/v1/audio/transcriptions";
const MAX_FILE_BYTES: usize = 25_000_000;

fn api_key() -> Option<String> {
    ["WORDCRAFT_OPENAI_API_KEY", "OPENAI_API_KEY"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|key| !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic()))
}

/// Whether the desktop process has a Platform key for microphone transcription.
pub fn voice_configured() -> bool {
    api_key().is_some()
}

/// Upload only the finished WAV. This blocks and must run off the UI thread.
pub fn transcribe(wav: &[u8]) -> Result<String, String> {
    let key = api_key().ok_or("Paid OpenAI transcription requires a Platform API key in WORDCRAFT_OPENAI_API_KEY or OPENAI_API_KEY.")?;
    upload(URL, &key, wav)
}

fn upload(url: &str, key: &str, wav: &[u8]) -> Result<String, String> {
    if wav.is_empty() || wav.len() > MAX_FILE_BYTES {
        return Err("The recording is empty or exceeds the 25 MB transcription limit.".into());
    }
    let boundary = http::b64url(&http::random(24)?);
    let mut form = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ngpt-transcribe\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"dictation.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
    ).into_bytes();
    form.extend_from_slice(wav);
    form.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let response = http::agent(http::is_loopback(url), false)
        .post(url)
        .header("Authorization", format!("Bearer {key}"))
        .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
        .send(form.as_slice())
        .map_err(|e| format!("Couldn't reach OpenAI for transcription: {}", http::network(&e)))?;
    // Provider error bodies can echo the key or recording contents.
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let hint = match status {
            401 | 403 => "Check the API key and its access to audio transcription.",
            429 => "Check the project's billing and rate limits.",
            _ => "Try again with a new recording.",
        };
        return Err(format!("OpenAI transcription failed (HTTP {status}). {hint}"));
    }
    let reply = http::read(response, 2 * crate::MAX_PROMPT as u64)?;
    let json = reply.json();
    let text = json.get("text").and_then(|value| value.as_str()).ok_or("OpenAI returned an unreadable transcript.")?.trim();
    if text.is_empty() {
        return Err("No speech was recognized. Try recording again.".into());
    }
    if text.len() > crate::MAX_PROMPT {
        return Err("The transcript is too long. Try a shorter recording.".into());
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chatgpt::fake_server::{Reply, Server};
    use serde_json::json;

    #[test]
    fn posts_only_the_model_and_recording_and_returns_the_transcript() {
        let server = Server::start(|_, _| Reply::json(200, &json!({"text":"  What does clause six require?  ","languages":[{"code":"en"}]})));
        let audio = b"RIFF\x00\xffsynthetic binary audio";
        let text = upload(&format!("{}/v1/audio/transcriptions", server.base()), "local-test-key", audio).unwrap();
        assert_eq!(text, "What does clause six require?");
        let calls = server.to("/v1/audio/transcriptions");
        assert_eq!(calls.len(), 1);
        let request = &calls[0];
        assert_eq!(request.method, "POST");
        assert_eq!(request.header("authorization"), Some("Bearer local-test-key"));
        let boundary = request.header("content-type").unwrap().strip_prefix("multipart/form-data; boundary=").unwrap();
        let mut expected = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ngpt-transcribe\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"dictation.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        ).into_bytes();
        expected.extend_from_slice(audio);
        expected.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        assert_eq!(request.body, expected);
    }

    #[test]
    fn errors_do_not_echo_recordings_keys_or_provider_messages() {
        let server = Server::start(|_, n| match n {
            0 => Reply::json(401, &json!({"error":{"message":"invalid secret-key"}})),
            _ => Reply::json(200, &json!({"text":"  "})),
        });
        let url = format!("{}/v1/audio/transcriptions", server.base());
        let error = upload(&url, "secret-key", b"audio").unwrap_err();
        assert!(error.contains("401") && !error.contains("secret-key"), "{error}");
        assert!(upload(&url, "secret-key", b"audio").unwrap_err().contains("speech"));
        assert!(upload(&url, "secret-key", &[]).is_err());
        assert_eq!(server.to("/v1/audio/transcriptions").len(), 2);
    }
}
