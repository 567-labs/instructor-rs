//! Native Responses contracts exercised through the default client configuration.
use super::*;
use std::sync::mpsc;

const ROUTES: [(Provider, &str); 3] = [
    (Provider::OpenAI, "gpt-6-luna"),
    (Provider::OpenRouter, "openai/gpt-6.2-sol"),
    (Provider::Mistral, "mistral-large-4"),
];

fn route(server: &Server, provider: Provider, model: &str) -> ProviderConfig {
    ProviderConfig::new(provider, model, "fixture-key")
        .with_base_url(format!("{}/v1", server.url()))
}

fn endpoint(server: &mut Server, accept: &str) -> Mock {
    server
        .mock("POST", "/v1/responses")
        .match_header("authorization", "Bearer fixture-key")
        .match_header("content-type", "application/json")
        .match_header("accept", accept)
}

// Capture the body on receipt so assertions report the exact mismatched field.
async fn reply(server: &mut Server, output: Value) -> mpsc::Receiver<Value> {
    let (tx, rx) = mpsc::channel();
    endpoint(server, "application/json")
        .with_body_from_request(move |req| {
            tx.send(serde_json::from_slice(req.body().unwrap()).unwrap())
                .unwrap();
            serde_json::to_vec(&json!({"object":"response","status":"completed","output": output}))
                .unwrap()
        })
        .create_async()
        .await;
    rx
}

#[model]
#[derive(Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Priority {
    Routine,
    NeedsReview,
}

#[model]
#[derive(Debug, PartialEq)]
struct Ticket {
    priority: Priority,
    owner: Option<String>,
}

const TICKET: &str = r#"{"priority":"needs_review","owner":null}"#;

fn answer() -> Value {
    json!({"type":"message","role":"assistant","status":"completed","id":"msg_1",
        "content":[{"type":"output_text","text":TICKET,"annotations":[]}]})
}

#[tokio::test]
async fn default_schema_decodes_a_typed_enum_and_translates_generation_options() {
    for (provider, model) in ROUTES {
        let mut server = Server::new_async().await;
        let client = Client::new(route(&server, provider, model)).unwrap();
        for strict in [true, false] {
            let sent = reply(&mut server, json!([answer()])).await;
            let mut req = Request::new("Flag this ticket for review")
                .option("max_completion_tokens", 1024)
                .option("reasoning_effort", "high");
            if !strict {
                req = req.strict(false);
            }
            let ticket = client.create::<Ticket>(req).await.unwrap();
            assert_eq!(ticket.priority, Priority::NeedsReview);
            let body = sent.try_recv().unwrap();
            assert_eq!(body["model"], model);
            assert_eq!(body["store"], false);
            assert_eq!(
                body["input"],
                json!([{"role":"user","content":"Flag this ticket for review"}])
            );
            assert_eq!(body["max_output_tokens"], 1024);
            assert_eq!(body["reasoning"], json!({"effort":"high"}));
            for key in [
                "tools",
                "messages",
                "response_format",
                "strict",
                "reasoning_effort",
                "max_completion_tokens",
            ] {
                assert!(body.get(key).is_none(), "{key}");
            }
            let format = &body["text"]["format"];
            assert_eq!(format["type"], "json_schema");
            assert_eq!(format["name"], "Ticket");
            assert_eq!(format["strict"], strict);
            let required = &format["schema"]["required"];
            assert_eq!(
                required.as_array().unwrap().contains(&json!("owner")),
                strict
            );
        }
    }
}

#[tokio::test]
async fn raw_state_options_follow_the_endpoint_storage_contract() {
    for (provider, model) in ROUTES {
        let mut server = Server::new_async().await;
        let client = Client::new(route(&server, provider, model)).unwrap();
        let options = [
            ("store", json!(true)),
            ("previous_response_id", json!("resp_old")),
            ("conversation", json!("conv_1")),
        ];
        for (key, value) in options {
            let req = Request::new("Continue").option(key, value.clone());
            if provider == Provider::OpenAI {
                let sent = reply(&mut server, json!([answer()])).await;
                client.create_raw(req).await.unwrap();
                let body = sent.try_recv().unwrap();
                assert_eq!(body[key], value);
                assert!(body.get("text").is_none());
            } else {
                assert!(
                    matches!(client.create_raw(req).await, Err(Error::Configuration(_))),
                    "{provider}/{key}"
                );
            }
        }
    }
}

#[derive(instructor_ai::ParallelTools, Debug, PartialEq)]
enum Action {
    Flag(Ticket),
    Assign(Person),
}

fn call(id: &str, name: &str, args: &str) -> Value {
    json!({"type":"function_call","id":format!("fc_{id}"),"call_id":format!("call_{id}"),"name":name,"arguments":args})
}

fn output_events(output: &Value) -> String {
    let mut events = String::new();
    for (i, item) in output.as_array().unwrap().iter().enumerate() {
        let mut start = item.clone();
        let (kind, delta) = if item["type"] == "message" {
            start["content"] = json!([]);
            ("response.output_text.delta", &item["content"][0]["text"])
        } else {
            start["arguments"] = "".into();
            ("response.function_call_arguments.delta", &item["arguments"])
        };
        events +=
            &frame(&json!({"type":"response.output_item.added","output_index":i,"item":start}));
        events += &frame(&json!({"type":kind,"output_index":i,"delta":delta}));
    }
    events
        + &frame(
            &json!({"type":"response.completed","response":{"status":"completed","output":output}}),
        )
}

async fn streamed_ticket(client: &Client) -> Result<Ticket, Error> {
    let mut stream = client.create_partial::<Ticket>(request()).await?;
    while let Some(item) = stream.try_next().await? {
        if let PartialEvent::Complete(ticket) = item {
            return Ok(ticket);
        }
    }
    panic!("missing completion");
}

#[tokio::test]
async fn mode_selects_the_same_output_in_saved_replies_requests_and_streams() {
    use Priority::*;
    let message = answer();
    let function = call("a", "Ticket", r#"{"priority":"routine"}"#);
    let mut server = Server::new_async().await;
    for (mode, expected) in [
        (Mode::Tools, [None, Some(Routine), Some(Routine)]),
        (Mode::ToolsStrict, [None, Some(Routine), Some(Routine)]),
        (
            Mode::JsonSchema,
            [Some(NeedsReview), None, Some(NeedsReview)],
        ),
        (Mode::Json, [Some(NeedsReview), None, Some(NeedsReview)]),
        (
            Mode::MarkdownJson,
            [Some(NeedsReview), None, Some(NeedsReview)],
        ),
        (
            Mode::ResponsesTools,
            [Some(NeedsReview), Some(Routine), Some(Routine)],
        ),
    ] {
        let client =
            Client::new(route(&server, Provider::OpenAI, "model").with_mode(mode)).unwrap();
        let [text, tool, mixed] = expected;
        for (output, expected) in [
            (json!([message]), text),
            (json!([function]), tool),
            (json!([message, function]), mixed.clone()),
            (json!([function, message]), mixed),
        ] {
            let raw = json!({"status":"completed","output":output});
            let _sent = reply(&mut server, output.clone()).await;
            let stream = endpoint(&mut server, "text/event-stream")
                .with_body(output_events(&output))
                .create_async()
                .await;
            let saved = parse_completion::<Ticket>(Provider::OpenAI, mode, &raw, &Value::Null);
            let created = client.create::<Ticket>(request()).await;
            let streamed = streamed_ticket(&client).await;
            stream.assert_async().await;
            for result in [saved, created, streamed] {
                let priority = match result {
                    Ok(ticket) => Some(ticket.priority),
                    Err(Error::Parse(_)) => None,
                    Err(Error::Retry { attempts, .. })
                        if matches!(attempts[0].error, Error::Parse(_)) =>
                    {
                        None
                    }
                    Err(e) => panic!("{e}"),
                };
                assert_eq!(priority, expected, "{mode:?}: {output}");
            }
        }
    }
}

#[tokio::test]
async fn namespaced_functions_cannot_impersonate_top_level_rust_tools() {
    let mut server = Server::new_async().await;
    let client =
        Client::new(route(&server, Provider::OpenAI, "model").with_mode(Mode::Tools)).unwrap();
    for namespace in ["external", "Ticket", "external.v2", "雪"] {
        let tools = json!([{"type":"namespace","name":namespace,"tools":[{"type":"function","name":"Ticket"}]}]);
        assert!(matches!(
            client
                .create_parallel::<Action>(request().option("tools", tools))
                .await,
            Err(Error::Configuration(_))
        ));
        let mut external = call("a", "Ticket", TICKET);
        external["namespace"] = namespace.into();
        let output = json!([external]);
        let _sent = reply(&mut server, output.clone()).await;
        assert!(client.create_parallel::<Action>(request()).await.is_err());
        let raw = json!({"status":"completed","output":output});
        assert!(
            parse_completion::<Ticket>(Provider::OpenAI, Mode::Tools, &raw, &Value::Null).is_err()
        );
        let stream = endpoint(&mut server, "text/event-stream")
            .with_body(output_events(&output))
            .create_async()
            .await;
        assert!(client.create_partial::<Ticket>(request()).await.is_err());
        stream.assert_async().await;
    }
}

#[tokio::test]
async fn conversation_reask_sends_only_new_feedback() {
    let mut server = Server::new_async().await;
    let client =
        Client::new(route(&server, Provider::OpenAI, "model").with_mode(Mode::ResponsesTools))
            .unwrap();
    let invalid = json!({"type":"message","content":[{"type":"output_text","text":"{}"}]});
    let first = reply(&mut server, json!([invalid])).await;
    let second = reply(&mut server, json!([call("b", "Ticket", "{}")])).await;
    let third = reply(&mut server, json!([answer()])).await;
    let req = Request::new("Flag")
        .option("conversation", "conv_1")
        .option("store", true)
        .max_retries(2);
    assert_eq!(
        client.create::<Ticket>(req).await.unwrap().priority,
        Priority::NeedsReview
    );
    let sent = |body: mpsc::Receiver<Value>| {
        let mut body = body.try_recv().unwrap();
        assert_eq!(body["conversation"], "conv_1");
        assert_eq!(body["input"].as_array().unwrap().len(), 1);
        body["input"][0].take()
    };
    assert_eq!(sent(first), json!({"role":"user","content":"Flag"}));
    let message = sent(second);
    assert_eq!(message["role"], "user");
    assert!(message["content"].as_str().unwrap().contains("priority"));
    let result = sent(third);
    assert_eq!(result["type"], "function_call_output");
    assert_eq!(result["call_id"], "call_b");
    assert!(result["output"].as_str().unwrap().contains("priority"));
}

#[tokio::test]
async fn conversation_queries_are_fresh_even_with_local_cache() {
    let mut server = Server::new_async().await;
    let client = Client::new(route(&server, Provider::OpenAI, "model"))
        .unwrap()
        .with_cache(10);
    for (prompt, priority) in [
        ("Current priority?", Priority::Routine),
        ("Flag for review", Priority::NeedsReview),
        ("Current priority?", Priority::NeedsReview),
    ] {
        let mut message = answer();
        message["content"][0]["text"] = json!({"priority":priority}).to_string().into();
        let request = reply(&mut server, json!([message])).await;
        let req = Request::new(prompt).option("conversation", json!({"id":"conv_1"}));
        let result = client.create_with_metadata::<Ticket>(req).await.unwrap();
        assert_eq!(result.value.priority, priority);
        assert_eq!(result.attempts, 1);
        assert_eq!(request.try_recv().unwrap()["input"][0]["content"], prompt);
    }
}

#[tokio::test]
async fn completed_conversation_stream_retries_with_correlated_feedback() {
    let mut server = Server::new_async().await;
    let client =
        Client::new(route(&server, Provider::OpenAI, "model").with_mode(Mode::Tools)).unwrap();
    let first = endpoint(&mut server, "text/event-stream")
        .with_body(output_events(&json!([call("a", "Ticket", "{}")])))
        .create_async()
        .await;
    let retry = endpoint(&mut server, "text/event-stream")
        .match_request(|req| {
            let raw: Value = serde_json::from_slice(req.body().unwrap()).unwrap();
            let input = raw["input"].as_array().unwrap();
            input.len() == 1
                && input[0]["type"] == "function_call_output"
                && input[0]["call_id"] == "call_a"
                && input[0]["output"].as_str().unwrap().contains("priority")
        })
        .with_body(output_events(&json!([call("b", "Ticket", TICKET)])))
        .create_async()
        .await;
    let req = Request::new("Flag").option("conversation", "conv_1");
    let mut stream = client.create_partial::<Ticket>(req).await.unwrap();
    assert!(
        matches!(stream.try_next().await.unwrap(),Some(PartialEvent::Complete(t)) if t.priority == Priority::NeedsReview)
    );
    first.assert_async().await;
    retry.assert_async().await;
}

#[tokio::test]
async fn early_conversation_parse_error_leaves_recovery_to_the_caller() {
    let mut server = Server::new_async().await;
    let client = Client::new(route(&server, Provider::OpenAI, "model")).unwrap();
    let delta = json!({"type":"response.output_text.delta","delta":r#"{"tasks":[{}"#});
    let turn = endpoint(&mut server, "text/event-stream")
        .with_body(frame(&delta))
        .expect(1)
        .create_async()
        .await;
    let req = Request::new("List tickets").option("conversation", "conv_1");
    assert!(matches!(
        client.create_iterable::<Ticket>(req).await,
        Err(Error::Parse(_))
    ));
    turn.assert_async().await;
}

#[tokio::test]
async fn parallel_reask_replays_reasoning_and_resolves_each_call_in_order() {
    for (provider, model) in ROUTES {
        for mode in [Mode::JsonSchema, Mode::Tools] {
            let mut server = Server::new_async().await;
            let client = Client::new(route(&server, provider, model).with_mode(mode)).unwrap();
            let mut reasoning = json!({"type":"reasoning","id":"rs_1","summary":[]});
            if provider == Provider::Mistral {
                reasoning["content"] =
                    json!([{"type":"reasoning_text","text":"A review is needed."}]);
            } else {
                reasoning["encrypted_content"] = "opaque".into();
            }
            let assign = call("a", "Person", r#"{"name":"Renée","age":41}"#);
            let bad = call("b", "Ticket", r#"{"priority":"other"}"#);
            let first = reply(&mut server, json!([reasoning, assign, bad])).await;
            let retry = reply(&mut server, json!([assign, call("c", "Ticket", TICKET)])).await;
            let actions = client
                .create_parallel::<Action>(Request::new("Assign and flag").max_retries(1))
                .await
                .unwrap();
            assert!(
                matches!(actions.as_slice(), [Action::Assign(p),Action::Flag(t)] if p.name == "Renée" && t.priority == Priority::NeedsReview)
            );
            let body = first.try_recv().unwrap();
            assert_eq!(body["parallel_tool_calls"], true);
            assert_eq!(body["tool_choice"], "required");
            assert!(body["text"].get("format").is_none());
            let tools = body["tools"].as_array().unwrap();
            assert_eq!(tools.len(), 2);
            for (function, name) in tools.iter().zip(["Ticket", "Person"]) {
                assert_eq!(function["type"], "function");
                assert_eq!(function["name"], name);
                assert_eq!(function["parameters"]["type"], "object");
                assert_eq!(function["strict"], mode != Mode::Tools);
            }
            let followup = retry.try_recv().unwrap();
            assert_eq!(followup["tools"], body["tools"]);
            let input = followup["input"].as_array().unwrap();
            assert_eq!(input.len(), 6);
            assert_eq!(input[0], body["input"][0]);
            assert_eq!(&input[1..4], [reasoning, assign, bad]);
            for (result, id) in input[4..].iter().zip(["call_a", "call_b"]) {
                assert_eq!(result["type"], "function_call_output");
                assert_eq!(result["call_id"], id);
                assert!(result["output"].as_str().unwrap().contains("other"));
            }
        }
    }
}

#[tokio::test]
async fn typed_text_stream_requires_a_successful_lifecycle_event() {
    for (provider, model) in ROUTES {
        let mut server = Server::new_async().await;
        let client = Client::new(route(&server, provider, model)).unwrap();
        let prefix = [
            json!({"type":"response.reasoning_text.delta","output_index":0,"delta":"reason"}),
            json!({"type":"response.output_text.delta","output_index":1,"delta":r#"{"priority":"needs_review","#}),
            json!({"type":"response.output_text.delta","output_index":1,"delta":r#""owner":null}"#}),
        ].iter().map(frame).collect::<String>();
        for completed in [true, false] {
            let last = if completed {
                json!({"type":"response.completed","response":{"status":"completed","output":[answer()]}})
            } else {
                json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}})
            };
            let stream = format!("{prefix}{}", frame(&last));
            let wire = endpoint(&mut server, "text/event-stream").match_body(Matcher::PartialJson(
                json!({"stream":true,"text":{"format":{"type":"json_schema"}}}),
            ));
            let server_reply = fragmented(wire, stream).create_async().await;
            let mut snapshots = client
                .create_partial::<Ticket>(Request::new("Flag").max_retries(0))
                .await
                .unwrap();
            assert!(
                matches!(snapshots.next().await.unwrap().unwrap(), PartialEvent::Partial(ticket) if matches!(ticket.priority, Some(PriorityPartial::NeedsReview)))
            );
            let rest: Result<Vec<_>, _> = snapshots.try_collect().await;
            if completed {
                assert!(
                    matches!(rest.unwrap().last(), Some(PartialEvent::Complete(ticket)) if ticket.priority == Priority::NeedsReview)
                );
            } else {
                assert!(
                    matches!(rest, Err(Error::Incomplete(reason)) if reason.contains("max_output_tokens"))
                );
            }
            server_reply.assert_async().await;
        }
    }
}

#[tokio::test]
async fn conflicting_terminal_payload_never_completes() {
    let mut server = Server::new_async().await;
    for (provider, model) in ROUTES {
        for (mode, item) in [
            (Mode::JsonSchema, answer()),
            (Mode::Tools, call("a", "Ticket", TICKET)),
        ] {
            let client = Client::new(route(&server, provider, model).with_mode(mode)).unwrap();
            let events = output_events(&json!([item])).replacen("needs_review", "routine", 1);
            let reply = endpoint(&mut server, "text/event-stream")
                .with_body(events)
                .create_async()
                .await;
            assert!(matches!(
                streamed_ticket(&client).await,
                Err(Error::Protocol(_))
            ));
            reply.assert_async().await;
        }
    }
}
