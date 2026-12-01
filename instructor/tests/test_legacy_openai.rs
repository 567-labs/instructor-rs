#![cfg(feature = "legacy-openai")]

use instruct_macros::{validate, InstructMacro};
use instructor_ai::from_openai;
use openai_api_rs::v1::{
    api::Client,
    chat_completion::{ChatCompletionMessage, ChatCompletionRequest, Content, MessageRole},
    error::APIError,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{mpsc, Mutex};

// minreq ignores NO_PROXY. Clear its HTTP proxy settings only in the child.
fn run_in_child(test: &str) -> bool {
    let proxies = ["http_proxy", "all_proxy", "ALL_PROXY"];
    if proxies.iter().all(|key| std::env::var_os(key).is_none()) {
        return false;
    }
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    for key in proxies {
        cmd.env_remove(key);
    }
    let output = cmd.args(["--exact", test]).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

fn reply(name: &str, arguments: &Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "object": "chat.completion", "model": "mock", "id": "id", "created": 0,
        "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
        "choices": [{"index": 0, "finish_reason": "tool_calls", "message": {
            "role": "assistant", "content": null, "tool_calls": [{
                "type": "function", "id": "call",
                "function": {"name": name, "arguments": arguments.to_string()}
            }]
        }}]
    }))
    .unwrap()
}

fn exchange<T: instruct_macros_types::InstructMacro + DeserializeOwned>(
    name: &str,
    attempts: u8,
    arguments: &[Value],
) -> (Result<T, APIError>, Vec<Value>) {
    let mut server = mockito::Server::new();
    let replies: Vec<_> = arguments.iter().map(|args| reply(name, args)).collect();
    let replies = Mutex::new(replies.into_iter());
    let (tx, rx) = mpsc::channel();
    let mock = server
        .mock("POST", "/chat/completions")
        .expect(arguments.len())
        .with_body_from_request(move |req| {
            let body: Value = serde_json::from_slice(req.body().unwrap()).unwrap();
            tx.send(body).unwrap();
            replies.lock().unwrap().next().unwrap_or_default()
        })
        .create();

    let request = ChatCompletionRequest::new(
        "mock".into(),
        vec![ChatCompletionMessage {
            role: MessageRole::user,
            content: Content::Text("Extract the team".into()),
            name: None,
        }],
    );
    let result = from_openai(Client::new_with_endpoint(server.url(), "fixture".into()))
        .chat_completion(request, attempts);
    mock.assert();
    let bodies: Vec<_> = rx.try_iter().collect();
    for body in &bodies {
        assert_eq!(body["model"], "mock");
        assert_eq!(body["tool_choice"], "auto");
        let tool = &body["tools"][0];
        assert_eq!(tool["type"], "function");
        assert_eq!(tool["function"]["name"], name);
        assert_eq!(tool["function"]["parameters"]["type"], "object");
    }
    (result, bodies)
}

#[derive(InstructMacro, Debug, Serialize, Deserialize)]
struct Member {
    #[validate(custom = "uppercase")]
    name: String,
    #[description("Age in years")]
    age: u8,
}

#[validate]
fn uppercase(name: &str) -> Result<(), String> {
    if name.chars().any(char::is_lowercase) {
        return Err("name must be uppercase".into());
    }
    Ok(())
}

#[derive(InstructMacro, Serialize, Deserialize)]
enum Status {
    Active,
    Paused,
}

#[derive(InstructMacro, Serialize, Deserialize)]
#[description("Team roster")]
struct Team {
    lead: Member,
    deputy: Option<Member>,
    alias: Option<String>,
    members: Vec<Member>,
    tags: Vec<String>,
    status: Status,
    enum_values: Vec<Status>,
}

#[test]
fn extracts_team_from_function_call() {
    if run_in_child("extracts_team_from_function_call") {
        return;
    }
    let expected = json!({
        "lead": {"name": "ADA", "age": 30}, "deputy": null, "alias": null,
        "members": [{"name": "LIN", "age": 31}, {"name": "SAM", "age": 25}],
        "tags": ["rust", "sdk"], "status": "Active", "enum_values": ["Paused"]
    });
    let (team, bodies) = exchange::<Team>("Team", 3, std::slice::from_ref(&expected));
    assert_eq!(json!(team.unwrap()), expected);

    let function = &bodies[0]["tools"][0]["function"];
    assert_eq!(function["description"], "Team roster");
    let schema = &function["parameters"];
    assert_eq!(
        schema["required"],
        json!(["lead", "members", "tags", "status", "enum_values"])
    );
    let fields = &schema["properties"];
    assert_eq!(fields["lead"]["properties"]["age"]["type"], "integer");
    assert_eq!(
        fields["lead"]["properties"]["age"]["description"],
        "Age in years"
    );
    assert_eq!(fields["deputy"]["anyOf"][0]["type"], "object");
    assert_eq!(fields["alias"]["anyOf"][0]["type"], "string");
    assert_eq!(fields["members"]["items"]["type"], "object");
    assert_eq!(fields["tags"]["items"]["type"], "string");
    assert_eq!(fields["status"]["type"], "string");
    assert_eq!(fields["status"]["enum"], json!(["Active", "Paused"]));
    assert_eq!(
        fields["enum_values"]["items"]["enum"],
        json!(["Active", "Paused"])
    );
}

#[test]
fn retries_with_validation_feedback() {
    if run_in_child("retries_with_validation_feedback") {
        return;
    }
    let first = json!({"name": "Ada", "age": 30});
    let corrected = json!({"name": "ADA", "age": 30});
    let (member, bodies) = exchange::<Member>("Member", 2, &[first, corrected.clone()]);
    assert_eq!(json!(member.unwrap()), corrected);

    let initial = &bodies[0]["messages"][0];
    assert_eq!(initial["role"], "user");
    assert_eq!(initial["content"], "Extract the team");
    let retry = bodies[1]["messages"].as_array().unwrap();
    assert_eq!(retry.len(), 2);
    assert_eq!(&retry[0], initial);
    assert_eq!(retry[1]["role"], "user");
    assert!(retry[1]["content"]
        .as_str()
        .unwrap()
        .contains("name must be uppercase"));
}

#[test]
fn attempt_limit_includes_first_request() {
    if run_in_child("attempt_limit_includes_first_request") {
        return;
    }
    let invalid = json!({"name": "Ada", "age": 30});
    let (result, _) = exchange::<Member>("Member", 1, &[invalid]);
    assert!(result
        .unwrap_err()
        .message
        .contains("name must be uppercase"));

    let (result, _) = exchange::<Member>("Member", 0, &[]);
    assert!(result
        .unwrap_err()
        .message
        .contains("No attempts requested"));
}
