use super::{tool_name, Mode, Provider, ProviderConfig};
use crate::{CacheTtl, Error, Message, Request};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT};
use serde_json::{json, Value};

const ANTHROPIC_VERSION: &str = "2026-10-21";

/// Own the prepared payload so retries preserve the caller's original request.
pub(crate) struct WireRequest {
    url: String,
    headers: HeaderMap,
    pub(crate) body: Value,
}

impl WireRequest {
    pub(crate) async fn send(&self, client: &reqwest::Client) -> Result<reqwest::Response, Error> {
        send(
            client
                .post(&self.url)
                .headers(self.headers.clone())
                .json(&self.body),
        )
        .await
    }
}

pub(crate) async fn send(request: reqwest::RequestBuilder) -> Result<reqwest::Response, Error> {
    let response = request.send().await?;
    if let Some((status, request_id)) =
        crate::error::http_failure(response.status(), response.headers())
    {
        return Err(Error::Http {
            status: status.as_u16(),
            body: response
                .text()
                .await
                .map_err(|err| crate::HttpBodyError::new(status, request_id.clone(), err))?,
            request_id,
        });
    }
    Ok(response)
}

impl ProviderConfig {
    pub(crate) fn authenticated(
        &self,
        client: &reqwest::Client,
        method: reqwest::Method,
        path: &str,
    ) -> Result<reqwest::RequestBuilder, Error> {
        let url = format!("{}{path}", self.base_url.trim_end_matches('/'));
        Ok(client.request(method, url).headers(self.headers(false)?))
    }

    pub(crate) fn request(
        &self,
        req: &Request,
        schema: Option<&Value>,
        stream: bool,
    ) -> Result<WireRequest, Error> {
        let strict = self.schema_strictness(req)?;
        if schema.is_none() && strict.is_some() {
            return Err(Error::Configuration(
                "strict requires a response schema".into(),
            ));
        }
        self.request_with_strictness(req, schema, stream, strict)
    }

    pub(crate) fn schema_strictness(&self, req: &Request) -> Result<Option<bool>, Error> {
        let Some(value) = req.options.get("strict") else {
            return Ok(None);
        };
        if !(self.uses_responses()
            || matches!(self.provider, Provider::OpenAI | Provider::OpenRouter))
            || !(self.mode.is_tool() || self.mode == Mode::JsonSchema)
        {
            return Err(Error::Configuration(
                "strict requires a supported tool or JSON Schema mode".into(),
            ));
        }
        value
            .as_bool()
            .map(Some)
            .ok_or_else(|| Error::Configuration("strict must be a boolean".into()))
    }

    pub(crate) fn request_with_strictness(
        &self,
        req: &Request,
        schema: Option<&Value>,
        stream: bool,
        strict: Option<bool>,
    ) -> Result<WireRequest, Error> {
        // Client construction and batch mode changes validate the configuration.
        let mut options = req.options.clone();
        if let Some(namespace) = options.remove("cache_namespace") {
            if namespace.as_str().is_none_or(str::is_empty) {
                return Err(Error::Configuration(
                    "cache_namespace must be a nonempty string".into(),
                ));
            }
        }
        if strict.is_some() {
            options.remove("strict");
        }
        let mut body = Value::Object(options);
        check_options(&body, self)?;
        let instruction = match (self.mode, schema) {
            (Mode::Json | Mode::MarkdownJson, Some(s)) =>
                Some(format!("Return a single JSON object matching this JSON Schema. Respond with JSON only.\n{s}")),
            _ => None,
        };
        let mut messages = Vec::new();
        let mut system = Vec::new();
        let instruction = instruction.map(Message::system);
        for msg in instruction.iter().chain(req.messages.iter()) {
            let role = msg.role.as_str();
            let content = msg.content.as_str();
            let attachments = msg.attachments.as_slice();
            if msg.cache_control.is_some() && self.uses_responses() {
                return Err(Error::Configuration(
                    "For Responses, set cache options on the request or a native input item. Message::cache requires Anthropic Messages or OpenRouter Chat.".into(),
                ));
            }
            if msg.cache_control.is_some()
                && !matches!(self.provider, Provider::Anthropic | Provider::OpenRouter)
            {
                return Err(Error::Configuration(
                    "Prompt-cache breakpoints require Anthropic or OpenRouter".into(),
                ));
            }
            if !matches!(role, "system" | "developer" | "assistant" | "user") {
                return Err(Error::Configuration(format!(
                    "Unsupported message role {role:?}"
                )));
            }
            if !attachments.is_empty() && role != "user" {
                return Err(Error::Configuration(
                    "attachments require a user message".into(),
                ));
            }
            let (field, role) = match (self.provider, role) {
                (Provider::Google | Provider::Anthropic, "system" | "developer") => {
                    system.push(msg);
                    continue;
                }
                (Provider::Google, "assistant") => ("type", "model_output"),
                (Provider::Google, _) => ("type", "user_input"),
                (provider, "developer")
                    if !self.uses_responses() && provider != Provider::OpenAI =>
                {
                    ("role", "system")
                }
                (_, role) => ("role", role),
            };
            let mut content = crate::media::content(self, content, attachments)?;
            if let Some(ttl) = msg.cache_control {
                if content.is_string() {
                    let mut block = json!({"type":"text"});
                    block["text"] = content;
                    content = Value::Array(vec![block]);
                }
                if let Some(last) = content.as_array_mut().and_then(|v| v.last_mut()) {
                    last["cache_control"] = cache_control(ttl);
                }
            }
            messages.push(Value::from_iter([
                (field, role.into()),
                ("content", content),
            ]));
        }
        if !req.native.is_empty() {
            if !req.native.iter().all(Value::is_object) {
                return Err(Error::Configuration(
                    "Expected native message objects".into(),
                ));
            }
            // Chat endpoints include the generated instruction as the first
            // message. Anthropic and Gemini put it in a separate system field.
            let pos = usize::from(
                instruction.is_some()
                    && !matches!(self.provider, Provider::Anthropic | Provider::Google),
            );
            messages.splice(pos..pos, req.native.iter().cloned());
        } else if req.messages.is_empty() || messages.is_empty() {
            return Err(Error::Configuration("Expected at least one message".into()));
        }
        body["stream"] = stream.into();
        if self.provider == Provider::Google {
            body["model"] = self
                .model
                .strip_prefix("models/")
                .unwrap_or(&self.model)
                .into();
            body["input"] = messages.into();
            if body.get("store").is_none() {
                body["store"] = false.into();
            }
            if !system.is_empty() {
                body["system_instruction"] = system_prompt(&system);
            }
        } else {
            if self.uses_responses() {
                body["input"] = messages.into();
                self.responses_options(&mut body)?;
            } else {
                body["messages"] = messages.into();
            }
            body["model"] = json!(self.model);
            if self.provider == Provider::Anthropic {
                if body.get("max_tokens").is_none() {
                    let thinking = &body["thinking"];
                    let budget = if thinking["type"] == "enabled" {
                        thinking["budget_tokens"]
                            .as_u64()
                            .filter(|n| *n >= 1024)
                            .ok_or_else(|| {
                                Error::Configuration(
                                    "Manual thinking requires budget_tokens of at least 1024"
                                        .into(),
                                )
                            })?
                    } else {
                        0
                    };
                    body["max_tokens"] = budget
                        .checked_add(1024)
                        .ok_or_else(|| Error::Configuration("Thinking budget too large".into()))?
                        .into();
                }
                if schema.is_some()
                    && self.mode == Mode::Tools
                    && body.get("tool_choice").is_none()
                    && requires_auto_choice(&self.model, &body["thinking"])
                {
                    body["tool_choice"] = json!({"type":"auto","disable_parallel_tool_use":true});
                    let hint = Message::system("Return only the tool call and no additional text.");
                    system.push(&hint);
                    body["system"] = system_blocks(&system);
                } else if !system.is_empty() {
                    body["system"] = system_prompt(&system);
                }
            }
        }
        if let Some(schema) = schema {
            self.set_output(&mut body, schema, strict)?;
        }
        Ok(WireRequest {
            url: self.endpoint(),
            headers: self.headers(stream)?,
            body,
        })
    }

    fn responses_options(&self, body: &mut Value) -> Result<(), Error> {
        if self.provider != Provider::OpenAI
            && (body["store"] == true
                || !body["previous_response_id"].is_null()
                || !body["conversation"].is_null())
        {
            return Err(Error::Configuration(format!(
                "{} Responses is stateless. Send previous output in input.",
                self.provider
            )));
        }
        let options = body.as_object_mut().expect("request options object");
        options.entry("store").or_insert(false.into());
        for key in ["max_completion_tokens", "max_tokens"] {
            if let Some(limit) = options.remove(key) {
                options.entry("max_output_tokens").or_insert(limit);
            }
        }
        if let Some(effort) = options.remove("reasoning_effort") {
            let reasoning = options.entry("reasoning").or_insert_with(|| json!({}));
            reasoning
                .as_object_mut()
                .ok_or_else(|| Error::Configuration("expected an object for reasoning".into()))?
                .entry("effort")
                .or_insert(effort);
        }
        Ok(())
    }

    pub(super) fn set_responses_output(
        &self,
        mode: Mode,
        body: &mut Value,
        schema: &Value,
        strict: Option<bool>,
    ) -> Result<(), Error> {
        if mode == Mode::MarkdownJson {
            return Ok(());
        }
        if mode == Mode::Json {
            body["text"]["format"] = json!({"type":"json_object"});
            return Ok(());
        }
        let strict = strict.unwrap_or(mode != Mode::Tools);
        let name = tool_name(schema);
        let mut params = schema.clone();
        if strict {
            constrain_schema(&mut params, self.provider)?;
        }
        if mode.is_tool() {
            if body["tools"].as_array().is_none_or(Vec::is_empty)
                && body.get("tool_choice").is_none()
            {
                body["tool_choice"] = json!({"type":"function","name":name});
                if body.get("parallel_tool_calls").is_none() {
                    body["parallel_tool_calls"] = false.into();
                }
            }
            if body.get("tools").is_none() {
                body["tools"] = json!([]);
            }
            let mut function = json!({"type":"function","name":name,"strict":strict,"description":crate::schema::tool_description(schema)});
            function["parameters"] = if mode == Mode::ResponsesTools {
                params.clone()
            } else {
                params.take()
            };
            body["tools"]
                .as_array_mut()
                .expect("checked tools")
                .push(function);
        }
        if matches!(mode, Mode::JsonSchema | Mode::ResponsesTools) {
            body["text"]["format"] = json!({"type":"json_schema","name":name,"strict":strict});
            body["text"]["format"]["schema"] = params;
        }
        Ok(())
    }

    fn endpoint(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        match self.provider {
            _ if self.uses_responses() => format!("{base}/responses"),
            Provider::OpenAI | Provider::OpenRouter | Provider::Mistral => {
                format!("{base}/chat/completions")
            }
            Provider::Anthropic => format!("{base}/messages"),
            Provider::Cohere => format!("{base}/chat"),
            Provider::Google => format!("{base}/interactions"),
        }
    }

    fn headers(&self, stream: bool) -> Result<HeaderMap, Error> {
        let mut h = HeaderMap::new();
        h.insert(
            ACCEPT,
            HeaderValue::from_static(if stream {
                "text/event-stream"
            } else {
                "application/json"
            }),
        );
        let (name, value) = match self.provider {
            Provider::Anthropic => {
                h.insert(
                    "anthropic-version",
                    HeaderValue::from_static(ANTHROPIC_VERSION),
                );
                ("x-api-key", self.api_key.clone())
            }
            Provider::Google => ("x-goog-api-key", self.api_key.clone()),
            _ => ("authorization", format!("Bearer {}", self.api_key)),
        };
        let mut token = HeaderValue::from_str(&value)
            .map_err(|_| Error::Configuration("Invalid characters in API key".into()))?;
        token.set_sensitive(true);
        h.insert(name, token);
        Ok(h)
    }

    pub(super) fn set_output(
        &self,
        body: &mut Value,
        schema: &Value,
        strict: Option<bool>,
    ) -> Result<(), Error> {
        if self.uses_responses() {
            return self.set_responses_output(self.mode, body, schema, strict);
        }
        let name = tool_name(schema);
        let description = crate::schema::tool_description(schema);
        match self.mode {
            Mode::MarkdownJson => (),
            Mode::ResponsesTools => unreachable!("handled by Responses"),
            Mode::Json => match self.provider {
                Provider::Anthropic => (),
                Provider::Google => {
                    body["response_format"] = json!({"type":"text","mime_type":"application/json"})
                }
                _ => body["response_format"] = json!({"type":"json_object"}),
            },
            Mode::Tools | Mode::ToolsStrict => {
                let mut params = crate::schema::tool_parameters(schema);
                match self.provider {
                    Provider::Google => {
                        body["tools"] =
                            json!([{"type":"function","name":name,"description":description}]);
                        body["tools"][0]["parameters"] = params;
                        body["generation_config"]["tool_choice"] = json!("any");
                    }
                    Provider::Anthropic => {
                        body["tools"] = json!([{"name":name,"description":description}]);
                        body["tools"][0]["input_schema"] = params;
                        if body.get("tool_choice").is_none() {
                            body["tool_choice"] =
                                json!({"type":"tool","name":name,"disable_parallel_tool_use":true});
                        }
                    }
                    _ => {
                        let strict = strict.unwrap_or(self.mode == Mode::ToolsStrict);
                        if strict
                            || (self.provider == Provider::Cohere && body["strict_tools"] == true)
                        {
                            constrain_schema(&mut params, self.provider)?;
                        }
                        body["tools"] = json!([{"type":"function","function":{"name":name,"description":description}}]);
                        let function = &mut body["tools"][0]["function"];
                        function["parameters"] = params;
                        if strict {
                            function["strict"] = json!(true);
                        }
                        body["tool_choice"] = match self.provider {
                            Provider::Mistral => json!("any"),
                            Provider::Cohere => json!("REQUIRED"),
                            _ => json!({"type":"function","function":{"name":name}}),
                        };
                    }
                }
            }
            Mode::JsonSchema => {
                let mut schema = schema.clone();
                let strict = strict.unwrap_or(true);
                if strict {
                    constrain_schema(&mut schema, self.provider)?;
                }
                match self.provider {
                    Provider::Google => {
                        body["response_format"] =
                            json!({"type":"text","mime_type":"application/json"});
                        body["response_format"]["schema"] = schema;
                    }
                    Provider::Cohere => {
                        body["response_format"] = json!({"type":"json_object"});
                        body["response_format"]["json_schema"] = schema;
                    }
                    Provider::Anthropic => {
                        body["output_config"]["format"] = json!({"type":"json_schema"});
                        body["output_config"]["format"]["schema"] = schema;
                    }
                    Provider::OpenAI | Provider::OpenRouter | Provider::Mistral => {
                        body["response_format"] =
                            json!({"type":"json_schema","json_schema":{"name":name}});
                        let definition = &mut body["response_format"]["json_schema"];
                        definition["schema"] = schema;
                        if strict {
                            definition["strict"] = true.into();
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn cache_control(ttl: CacheTtl) -> Value {
    match ttl {
        CacheTtl::FiveMinutes => json!({"type":"ephemeral"}),
        CacheTtl::OneHour => json!({"type":"ephemeral","ttl":"1h"}),
    }
}

fn system_prompt(system: &[&Message]) -> Value {
    if !system.iter().any(|m| m.cache_control.is_some()) {
        return json!(system
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\n"));
    }
    system_blocks(system)
}

fn system_blocks(system: &[&Message]) -> Value {
    system
        .iter()
        .map(|msg| {
            let mut block = json!({"type":"text","text":msg.content});
            if let Some(ttl) = msg.cache_control {
                block["cache_control"] = cache_control(ttl);
            }
            block
        })
        .collect()
}

fn check_options(options: &Value, config: &ProviderConfig) -> Result<(), Error> {
    let (provider, mode) = (config.provider, config.mode);
    if provider == Provider::Anthropic {
        for param in ["temperature", "top_p", "top_k"] {
            if options.get(param).is_some() {
                return Err(Error::Configuration(format!(
                    "Remove {param} for Anthropic Messages API {ANTHROPIC_VERSION}"
                )));
            }
        }
    }
    if options.get("tool_choice").is_some()
        && !config.uses_responses()
        && (provider, mode) != (Provider::Anthropic, Mode::Tools)
    {
        return Err(Error::Configuration(
            "Reserved request option: tool_choice".into(),
        ));
    }
    if let Some(tools) = options.get("tools") {
        if provider == Provider::Mistral {
            return Err(Error::Configuration(
                "Mistral supports function tools generated from your Rust types".into(),
            ));
        }
        if !config.uses_responses()
            || !tools.as_array().is_some_and(|tools| {
                tools.iter().all(|tool| {
                    tool["type"]
                        .as_str()
                        .is_some_and(|kind| !matches!(kind, "function" | "custom" | "namespace"))
                })
            })
        {
            return Err(Error::Configuration(
                "Use the tools option for built-in tools on the Responses API".into(),
            ));
        }
    }
    for key in [
        "model",
        "messages",
        "stream",
        "contents",
        "system",
        "systemInstruction",
        "system_instruction",
        "input",
        "toolConfig",
        "tool_config",
        "response_format",
        "output_format",
        "functions",
        "function_call",
        "generationConfig",
    ] {
        if options.get(key).is_some() {
            return Err(Error::Configuration(format!(
                "Reserved request option: {key}"
            )));
        }
    }
    for (root, keys) in [
        ("generation_config", &["tool_choice"][..]),
        ("output_config", &["format"][..]),
        ("text", &["format"][..]),
    ] {
        if let Some(config) = options.get(root) {
            if !config.is_object() {
                return Err(Error::Configuration(format!("Expected object for {root}")));
            }
            for key in keys {
                if config.get(*key).is_some() {
                    return Err(Error::Configuration(format!(
                        "Reserved request option: {root}.{key}"
                    )));
                }
            }
        }
    }
    if let Some(n) = options.get("n") {
        if n.as_u64() != Some(1) {
            return Err(Error::Configuration(
                "Expected a single completion candidate".into(),
            ));
        }
    }
    Ok(())
}

// Python shares these rules between Claude providers in v2/providers/claude.py.
fn requires_auto_choice(model: &str, thinking: &Value) -> bool {
    if matches!(thinking["type"].as_str(), Some("enabled" | "adaptive")) {
        return true;
    }
    let lower = model.to_ascii_lowercase();
    lower.match_indices("claude-").any(|(i, _)| {
        if i > 0 && !b"./:".contains(&lower.as_bytes()[i - 1]) {
            return false;
        }
        let tail = lower[i..].replace('.', "-");
        [
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-fable-5-1",
            "claude-mythos-5-1",
            "claude-fable-5-2",
            "claude-mythos-5-2",
        ]
        .iter()
        .any(|m| {
            tail.strip_prefix(*m)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', ':', '@']))
        })
    })
}

fn accepts_null(schema: &Value) -> bool {
    schema["type"] == "null"
        || schema["type"]
            .as_array()
            .is_some_and(|types| types.iter().any(|t| t == "null"))
        || schema["anyOf"]
            .as_array()
            .is_some_and(|variants| variants.iter().any(accepts_null))
}

// Visit schema positions, preserving ordinary properties called "items", "default", etc.
fn constrain_schema(schema: &mut Value, provider: Provider) -> Result<(), Error> {
    let Some(map) = schema.as_object_mut() else {
        return Ok(());
    };
    let is_object = match map.get("type") {
        Some(Value::Array(types)) => types.iter().any(|t| t == "object"),
        Some(t) => t == "object",
        _ => false,
    };
    if provider == Provider::Cohere
        && (is_object || map.contains_key("properties"))
        && map
            .get("required")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    {
        let key = map.get("properties").and_then(Value::as_object).and_then(|props| {
            props.iter().find(|(_, field)| accepts_null(field))
                .or_else(|| props.iter().next())
                .map(|(name, _)| name)
        }).ok_or_else(|| Error::Configuration(
            "Cohere structured outputs require a named field in each object. Use Tools without strict_tools for dynamic keys.".into()
        ))?;
        map.insert("required".into(), json!([key]));
    }
    let close = !matches!(provider, Provider::Cohere | Provider::Google);
    if close && (is_object || map.contains_key("properties")) {
        if map.contains_key("properties")
            && ["oneOf", "anyOf", "allOf"]
                .iter()
                .any(|key| map.contains_key(*key))
        {
            return Err(Error::Configuration(
                "Strict output requires one field set per object. Put flattened variants in a nested field or choose a non-strict output mode.".into(),
            ));
        }
        if map
            .get("additionalProperties")
            .is_some_and(|v| v.is_object() || *v == true)
            || (!map.contains_key("properties") && !map.contains_key("additionalProperties"))
            || map.contains_key("patternProperties")
        {
            return Err(Error::Configuration(
                "Dynamic object keys require a non-strict output mode".into(),
            ));
        }
        map.insert("additionalProperties".into(), json!(false));
        if provider != Provider::Anthropic {
            if let Some(props) = map.get("properties").and_then(Value::as_object) {
                let required = Value::Array(props.keys().map(|k| json!(k)).collect());
                map.insert("required".into(), required);
            }
        }
    }
    if let Some(variants) = map.remove("oneOf") {
        map.insert("anyOf".into(), variants);
    }
    if let Some(value) = map.remove("const") {
        map.insert("enum".into(), json!([value]));
    }
    map.remove("default");
    for key in ["properties", "definitions", "$defs"] {
        if let Some(children) = map.get_mut(key).and_then(Value::as_object_mut) {
            for value in children.values_mut() {
                constrain_schema(value, provider)?
            }
        }
    }
    for key in ["items", "additionalProperties"] {
        if let Some(value) = map.get_mut(key) {
            constrain_schema(value, provider)?;
        }
    }
    for key in ["anyOf", "oneOf", "allOf", "prefixItems"] {
        if let Some(children) = map.get_mut(key).and_then(Value::as_array_mut) {
            for value in children {
                constrain_schema(value, provider)?
            }
        }
    }
    move_unsupported_to_description(map, provider);
    Ok(())
}

// Schemars emits Rust numeric formats (uint32, int64, etc.) and bounds.
// Native grammars accept different subsets. As in Anthropic's SDK transform,
// describe omitted constraints to the model and retain Rust-side checks.
fn move_unsupported_to_description(map: &mut serde_json::Map<String, Value>, provider: Provider) {
    let mut hints = serde_json::Map::new();
    if let Some(format) = map.get("format").and_then(Value::as_str) {
        let supported = match format {
            "time" | "date" | "date-time" | "uuid" => true,
            "duration" | "email" | "hostname" | "ipv4" | "ipv6" => provider != Provider::Cohere,
            "uri" => provider == Provider::Anthropic,
            _ => false,
        };
        if !supported {
            hints.insert("format".into(), json!(format));
            map.remove("format");
        }
    }
    if matches!(provider, Provider::Anthropic | Provider::Cohere) {
        for key in [
            "minimum",
            "maximum",
            "exclusiveMinimum",
            "exclusiveMaximum",
            "multipleOf",
            "minLength",
            "maxLength",
            "minItems",
            "maxItems",
            "uniqueItems",
        ] {
            if let Some(value) = map.remove(key) {
                hints.insert(key.into(), value);
            }
        }
    }
    if !hints.is_empty() {
        let existing = map
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let suffix = Value::Object(hints);
        let description = if existing.is_empty() {
            suffix.to_string()
        } else {
            format!("{existing}\n\n{suffix}")
        };
        map.insert("description".into(), json!(description));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cohere_requires_one_named_field_in_each_optional_object() {
        use crate::{response_schema, Maybe};
        let model = response_schema::<Maybe<Maybe<String>>>();
        for mode in [Mode::JsonSchema, Mode::Tools] {
            let provider =
                ProviderConfig::new(Provider::Cohere, "model", "fixture").with_mode(mode);
            let mut req = Request::new("Extract the name");
            if mode == Mode::Tools {
                req = req.option("strict_tools", true);
            }
            let body = provider.request(&req, Some(&model), false).unwrap().body;
            let schema = match mode {
                Mode::Tools => &body["tools"][0]["function"]["parameters"],
                _ => &body["response_format"]["json_schema"],
            };
            for object in [schema, &schema["properties"]["result"]] {
                assert!(matches!(
                    object["required"][0].as_str(),
                    Some("result" | "message")
                ));
                assert_eq!(
                    object["properties"]["message"]["type"],
                    json!(["string", "null"])
                );
            }
            let map = response_schema::<std::collections::BTreeMap<String, String>>();
            assert!(matches!(
                provider.request(&req, Some(&map), false),
                Err(Error::Configuration(_))
            ));
        }
    }

    #[test]
    fn native_schema_translates_rust_formats_and_preserves_field_names() {
        let schema = json!({
            "type":"object","properties":{
                "default":{"type":"integer","format":"uint32","minimum":0,"description":"Count"},
                "oneOf":{"oneOf":[{"const":"literal"},{"$ref":"#/$defs/Item"}]}
            },
            "required":["default"],
            "$defs":{"Item":{"type":"object","properties":{"id":{"type":"string","format":"uuid"}}}}
        });
        for provider in [
            Provider::OpenAI,
            Provider::Anthropic,
            Provider::OpenRouter,
            Provider::Cohere,
        ] {
            let mut normalized = schema.clone();
            constrain_schema(&mut normalized, provider).unwrap();
            let props = &normalized["properties"];
            assert_eq!(props["oneOf"]["anyOf"][0]["enum"], json!(["literal"]));
            assert_eq!(props["oneOf"]["anyOf"][1]["$ref"], "#/$defs/Item");
            assert!(props["default"].get("format").is_none());
            assert!(props["default"]["description"]
                .as_str()
                .unwrap()
                .contains("uint32"));
            assert_eq!(
                normalized["$defs"]["Item"]["properties"]["id"]["format"],
                "uuid"
            );
            if matches!(provider, Provider::Anthropic | Provider::Cohere) {
                assert!(props["default"].get("minimum").is_none());
                assert_eq!(normalized["required"], schema["required"]);
            } else {
                assert_eq!(props["default"]["minimum"], 0);
                assert_eq!(normalized["required"], json!(["default", "oneOf"]));
            }
        }
    }
}
