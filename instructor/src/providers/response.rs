use super::{tool_name, Mode, Provider};
use crate::Error;
use serde_json::Value;
use std::borrow::Cow;

impl Provider {
    pub(crate) fn extract<'a>(
        self,
        mode: Mode,
        raw: &'a Value,
        schema: &Value,
    ) -> Result<Cow<'a, str>, Error> {
        check_error(raw)?;
        let name = tool_name(schema);
        match self {
            Provider::OpenAI | Provider::OpenRouter | Provider::Mistral
                if mode == Mode::ResponsesTools
                    || raw.get("output").is_some()
                    || raw.get("output_text").is_some() =>
            {
                responses_output(raw, mode, name)
            }
            Provider::OpenAI | Provider::OpenRouter | Provider::Mistral | Provider::Cohere => {
                let message = chat_message(self, raw)?;
                if !mode.is_tool() {
                    return text_content(&message["content"]);
                }
                let calls = entries(&message["tool_calls"]).map(|call| &call["function"]);
                single_call(calls, name, "arguments")
            }
            Provider::Anthropic => {
                check_finish(&raw["stop_reason"])?;
                if !mode.is_tool() {
                    return text_content(&raw["content"]);
                }
                let calls = entries(&raw["content"]).filter(|b| b["type"] == "tool_use");
                single_call(calls, name, "input")
            }
            Provider::Google
                if raw.get("candidates").is_none() && raw.get("promptFeedback").is_none() =>
            {
                check_interaction_status(raw, mode.is_tool())?;
                if mode.is_tool() {
                    let calls = entries(&raw["steps"]).filter(|s| s["type"] == "function_call");
                    single_call(calls, name, "arguments")
                } else {
                    let step = entries(&raw["steps"])
                        .filter(|s| s["type"] == "model_output")
                        .last()
                        .ok_or_else(|| Error::Parse("Missing Gemini model output".into()))?;
                    text_content(&step["content"])
                }
            }
            // Read saved completions from the former generateContent endpoint.
            Provider::Google => {
                check_prompt_block(raw)?;
                let candidate = candidate(raw, "candidates")?;
                check_finish(&candidate["finishReason"])?;
                let parts = &candidate["content"]["parts"];
                if !mode.is_tool() {
                    return text_content(parts);
                }
                let calls = entries(parts)
                    .filter(|p| p["thought"] != true)
                    .filter_map(|p| p.get("functionCall"));
                single_call(calls, name, "args")
            }
        }
    }
}

pub(crate) fn check_error(raw: &Value) -> Result<(), Error> {
    if !raw["error"].is_null() {
        return Err(Error::Provider(raw["error"].to_string()));
    }
    Ok(())
}

pub(super) fn check_interaction_status(raw: &Value, tool: bool) -> Result<(), Error> {
    check_error(raw)?;
    match raw["status"].as_str() {
        Some("completed") => Ok(()),
        Some("requires_action") if tool => Ok(()),
        Some("failed") => Err(Error::Provider("Gemini interaction failed".into())),
        Some(other) => Err(Error::Incomplete(format!("Gemini interaction {other}"))),
        None => Err(Error::Protocol("Missing Gemini interaction status".into())),
    }
}

fn check_prompt_block(raw: &Value) -> Result<(), Error> {
    if let Some(reason) = raw["promptFeedback"]["blockReason"].as_str() {
        if !reason.is_empty() && reason != "BLOCK_REASON_UNSPECIFIED" {
            return Err(Error::Refusal(format!("Gemini prompt blocked: {reason}")));
        }
    }
    Ok(())
}

pub(super) fn check_refusal(v: &Value) -> Result<(), Error> {
    if v["type"] == "refusal" || !v["refusal"].is_null() {
        return Err(Error::Refusal(
            v["refusal"].as_str().unwrap_or("Model declined").into(),
        ));
    }
    Ok(())
}

/// Returns whether this is a successful finish marker.
pub(crate) fn check_finish(value: &Value) -> Result<bool, Error> {
    if value.is_null() {
        return Ok(false);
    }
    let reason = value
        .as_str()
        .ok_or_else(|| Error::Protocol("Expected textual finish reason".into()))?;
    let mut normalized = Cow::Borrowed(reason);
    if reason.bytes().any(|c| c.is_ascii_uppercase()) {
        normalized.to_mut().make_ascii_lowercase();
    }
    match normalized.as_ref() {
        "" | "finish_reason_unspecified" => Ok(false),
        "stop" | "end_turn" | "tool_use" | "tool_calls" | "function_call" | "tool_call"
        | "complete" | "stop_sequence" => Ok(true),
        "max_tokens"
        | "length"
        | "model_length"
        | "model_context_window_exceeded"
        | "pause_turn"
        | "continuation" => Err(Error::Incomplete(reason.into())),
        "content_filter"
        | "refusal"
        | "safety"
        | "blocklist"
        | "recitation"
        | "prohibited_content"
        | "spii"
        | "image_safety"
        | "image_prohibited_content"
        | "image_recitation"
        | "error_toxic" => Err(Error::Refusal(reason.into())),
        "malformed_function_call" | "unexpected_tool_call" => Err(Error::Parse(reason.into())),
        _ => Err(Error::Provider(format!("Provider ended with {reason}"))),
    }
}

pub(super) fn entries(array: &Value) -> impl Iterator<Item = &Value> {
    array.as_array().into_iter().flatten()
}

pub(super) fn candidate<'a>(raw: &'a Value, key: &str) -> Result<&'a Value, Error> {
    match raw[key].as_array().map(Vec::as_slice) {
        Some([candidate]) => Ok(candidate),
        _ => Err(Error::Protocol(format!("Expected one candidate in {key}"))),
    }
}

pub(crate) fn single_call<'a>(
    mut calls: impl Iterator<Item = &'a Value>,
    name: &str,
    argument_key: &str,
) -> Result<Cow<'a, str>, Error> {
    let call = calls
        .next()
        .ok_or_else(|| Error::Parse("Missing expected tool call".into()))?;
    if calls.next().is_some() {
        return Err(Error::Parse("Expected exactly one tool call".into()));
    }
    check_name(&call["name"], name)?;
    arguments(&call[argument_key])
}

pub(super) fn check_name(candidate: &Value, expected: &str) -> Result<(), Error> {
    if candidate.as_str() != Some(expected) {
        return Err(Error::Parse(format!(
            "Expected tool name {expected:?}, received {candidate}"
        )));
    }
    Ok(())
}

pub(super) fn arguments(arg: &Value) -> Result<Cow<'_, str>, Error> {
    match arg {
        Value::String(text) => Ok(Cow::Borrowed(text)),
        Value::Object(_) => Ok(Cow::Owned(arg.to_string())),
        _ => Err(Error::Parse("Missing or invalid tool arguments".into())),
    }
}

pub(super) fn collect_text(parts: &Value) -> Result<Cow<'_, str>, Error> {
    if let Some(text) = parts.as_str() {
        return Ok(text.into());
    }
    let mut result = Cow::Borrowed("");
    for part in entries(parts) {
        check_refusal(part)?;
        if part["thought"] == true
            || !matches!(part["type"].as_str(), None | Some("text" | "output_text"))
        {
            continue;
        }
        if let Some(text) = part["text"].as_str() {
            result += text;
        }
    }
    Ok(result)
}

fn text_content(parts: &Value) -> Result<Cow<'_, str>, Error> {
    let result = collect_text(parts)?;
    if result.trim().is_empty() {
        return Err(Error::Parse("Missing response text".into()));
    }
    Ok(result)
}

pub(super) fn chat_message(provider: Provider, raw: &Value) -> Result<&Value, Error> {
    let choice = if provider == Provider::Cohere {
        raw
    } else {
        candidate(raw, "choices")?
    };
    check_finish(&choice["finish_reason"])?;
    let message = &choice["message"];
    check_refusal(message)?;
    Ok(message)
}

pub(super) fn check_responses_status(raw: &Value) -> Result<(), Error> {
    check_error(raw)?;
    match raw["status"].as_str() {
        None | Some("completed") => Ok(()),
        Some("incomplete") => Err(Error::Incomplete(
            raw["incomplete_details"]["reason"]
                .as_str()
                .unwrap_or("Incomplete response")
                .into(),
        )),
        Some(status) => Err(Error::Provider(format!(
            "Response ended with status {status}"
        ))),
    }
}

pub(super) fn result_function(item: &Value, name: &str) -> bool {
    matches!(item["type"].as_str(), Some("function_call" | "tool_call"))
        && item["namespace"].is_null()
        && item["name"] == name
}

pub(super) fn responses_output<'a>(
    raw: &'a Value,
    mode: Mode,
    name: &str,
) -> Result<Cow<'a, str>, Error> {
    check_responses_status(raw)?;
    let mut tool = None;
    let mut text = Cow::Borrowed("");
    for item in entries(&raw["output"]) {
        if mode.is_tool() && result_function(item, name) {
            if tool.is_some() {
                return Err(Error::Parse("Expected one result function".into()));
            }
            tool = Some(arguments(&item["arguments"])?);
        } else if item["type"] == "message" && item["phase"] != "commentary" {
            text += collect_text(&item["content"])?;
        }
    }
    if let Some(args) = tool {
        return Ok(args);
    }
    if matches!(mode, Mode::Tools | Mode::ToolsStrict) {
        return Err(Error::Parse(format!("Missing expected tool call: {name}")));
    }
    if text.is_empty() {
        return text_content(&raw["output_text"]);
    }
    Ok(text)
}
