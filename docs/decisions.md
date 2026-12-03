# Typed decisions with OpenAI and Jev

A decision model asks several questions about the same evidence in one HTTP request. Each field returns a label, a probability, or a weighted score. Use it to route a support ticket, assess whether it asks for a refund, and estimate its urgency.

## Choose a route

| Provider and model | Credential | Endpoint |
| --- | --- | --- |
| `openrouter/typesafe/jev-1.14` | `OPENROUTER_API_KEY` | `https://openrouter.ai/api/alpha/decisions` |
| `typesafe/jev-latest` | `TYPESAFE_API_KEY` | `https://api.typesafe.ai/v1/systemone` |
| `openai/gpt-6-luna` | `OPENAI_API_KEY` | `https://api.openai.com/v1/decisions` |

The first path segment selects the provider. OpenRouter receives the full model identifier `typesafe/jev-1.14` at its alpha Decisions endpoint. Direct `typesafe/jev-latest` currently resolves to `jev-1.14.0`. Use `typesafe/jev-1.14.0` to pin the version. Instructor's Jev bindings cover Choice, Noul and Score. Jev 1.14 also offers experimental image localization through Box, which remains outside the typed Instructor contract in both languages. [TypeSafe models](https://docs.typesafe.ai/models) · [OpenRouter Jev](https://openrouter.ai/typesafe/jev-1.14) · [Box](https://docs.typesafe.ai/primitives/box)

Set the credential for your route and run the example from the workspace root.

```sh
cargo run -p instructor-ai --example decisions -- openrouter/typesafe/jev-1.14
```

## Classify a ticket

```rust
use instructor_ai::decisions::{Choices, DecisionModel, DecisionsClient, Level, Noul, Score};
use serde_json::json;

/// Which team handles this {{ item.kind }}?
#[derive(Choices, Debug)]
enum Team {
    #[choice(description = "Subscription charges", examples = ["I was charged twice."])]
    Billing,
    /// Sign-in problems
    Access,
    #[choice(value = "general")]
    Other,
}

#[derive(DecisionModel)]
struct Ticket {
    team: Team,
    #[decision(Noul::new("Is a refund requested?")
        .when_true("Requests money back")
        .when_false("Only asks for information")
        .example("Please reverse the charge", true))]
    refund: f64,
    #[decision(Score::new("How urgent?", [
        Level::new("Routine"),
        Level::new("Action needed").example("Duplicate charge"),
        Level::new("Blocking"),
    ]).scale(0.0, 10.0))]
    urgency: f64,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = DecisionsClient::from_provider("openrouter/typesafe/jev-1.14")?;
    let context = json!({"item": {"kind": "ticket", "body": "Please refund my duplicate charge."}});
    let (ticket, raw) = client.create_with_completion::<Ticket>(context).await?;
    println!("{:?} {} {}", ticket.team, ticket.refund, ticket.urgency);
    println!("Team distribution {}", raw["answers"]["team"]["probabilities"]);
    Ok(())
}
```

The type parameter selects the model, just as Python's `response_model=Ticket` does. For the typed result alone, use `let ticket: Ticket = client.create(context).await?;`. Match on `ticket.team` as an enum. The derives construct the result directly, so Serde attributes on your application types can independently control storage and serialization. Field names identify questions on the wire.

`create_with_completion` also returns the full provider JSON as a `serde_json::Value`. Jev indexes its answers by field name. OpenAI returns an array in question order. The raw answers retain provider units, probability distributions, confidence, legends, and any additional fields returned by the route. Usage and cost metadata depend on the provider.

## Define the questions

| Python annotation | Rust field |
| --- | --- |
| `Choices` or a string enum | A unit enum deriving `Choices`. Each label defaults to its lowercase variant name. Use `#[choice(value = "label")]` to set it explicitly. |
| `Question` or `Field(description=...)` | Use `#[decision(Question::new(...))]` on an enum field. Instructions default to the field description, then the enum description. Set descriptions with `#[description("...")]` or doc comments. |
| `Literal` or an annotated union | Use `Question::choices` for inline labels on a `String`, or a derived enum for exhaustive matching. |
| `Annotated[float, Noul(...)]` | Use `#[decision(Noul::new(...))]` on `f64` for the probability of true in the interval from 0 to 1. |
| `Annotated[float, Score(...)]` | Use `#[decision(Score::new(...))]` on `f64` for a weighted score over 2–10 ordered levels. |

```rust
use instructor_ai::decisions::{Choice, DecisionModel, Noul, Question};
use serde_json::json;

#[derive(DecisionModel)]
struct Message {
    #[decision(Question::choices("Which channel?", ["email", "chat"]))]
    channel: String,
    #[decision(Question::choices(json!({"question": "What does {{ customer }} need?"}), [
        Choice::new("refund").description("Money back").example("Reverse the charge"),
        Choice::new("access").description(json!(["Password reset", "Account recovery"])),
    ]))]
    intent: String,
    #[decision(Noul::new("Does the customer need a reply?")
        .criteria(json!({"true": ["Asks a question"], "false": "Acknowledgment"})))]
    needs_reply: f64,
}
```

A choice requires 2–255 options for OpenAI or 1–255 string labels for Jev. Labels must be unique, and string labels must be nonempty. Instructions accept a nonempty string, object, or array. Nested instruction strings render against the context using MiniJinja with strict undefined values. Criteria are literal. A variant's documentation supplies its description when the `choice` attribute omits one. For a predicate, supply either `when_true` and `when_false` meanings or a `criteria` object keyed by `"true"` and `"false"`.

Use `.example(value)` on a choice or level, `.example(value, bool)` on a predicate, or `.example(value, index)` on a score. The library groups examples with their meanings and formats inputs with Rust's `ToString`. Use strings when their exact spelling matters.

With three levels, a score spans 0–2. Applying `.scale(0.0, 10.0)` maps a raw 1.4 to 7.0. Bounds must be finite and increasing. The lowest and highest scores map to those endpoints. Increasing the score never lowers the scaled result, though rounding can give adjacent scores the same value. Scaling applies before application validation.

## Send a message or an image to Jev

Pass `DecisionRequest::state("My card was charged twice.")` for plain text. A JSON array can carry a conversation, and an object can give names to several pieces of evidence. Use `.with_context(...)` for values your templates or validators need. For the ticket model above, this request shares an invoice scan with all three questions.

```rust
use instructor_ai::{decisions::DecisionRequest, Media};
use serde_json::json;

fn invoice_ticket(png: &[u8]) -> DecisionRequest {
    DecisionRequest::state(json!({
        "message": "Please refund the duplicate charge.",
        "invoice": "invoice-scan"
    }))
    .image("invoice-scan", Media::bytes("image/png", png))
    .with_context(json!({"item": {"kind": "ticket"}}))
}
```

Pass `invoice_ticket(&png)` to `client.create::<Ticket>(...)` on direct Jev or OpenRouter. Supply PNG or JPEG bytes and use each image's reference in your state, instructions or criteria. Jev image input is experimental. The client sends images as base64 in the JSON body and enables direct Jev's image header. With a custom transport, use the prepared request's `.headers()` alongside `.body()`. [TypeSafe image formats and limits](https://docs.typesafe.ai/images) · [OpenRouter image support](https://openrouter.ai/docs/client-sdks/python/docs/guides/community/multimodal-decisions)

## Use native OpenAI input

OpenAI sends the context as JSON text when it is the only argument. To send text or native content parts, use `DecisionRequest::input`. The following continues the ticket example.

```rust
use instructor_ai::decisions::DecisionRequest;

let client = DecisionsClient::from_provider("openai/gpt-6-luna")?;
let request = DecisionRequest::input(json!([{
    "role": "user",
    "content": [
        {"type": "input_json", "data": {"issue": "duplicate charge"}},
        {"type": "input_image", "image_url": "https://example.com/invoice.png"}
    ]
}])).with_context(json!({"item": {"kind": "ticket"}}));
let ticket: Ticket = client.create(request).await?;
```

Replace the example URL with an accessible HTTP(S) image or a base64 data URL. For text, use `DecisionRequest::input("My invoice shows two charges.")`. For a conversation, supply the ordered array of messages, function calls, custom tool calls and outputs. Match each output to its `call_id`. Include structured evidence in a user message with `input_json`. With native input, context drives templates and application validation. Interpolated values reach the provider in the rendered question. [OpenAI input formats](https://developers.openai.com/api/docs/guides/decisions#evaluate-a-conversation)

### Evaluate question-specific evidence

The OpenAI Decisions API accepts 1–400 questions about shared input. Use a field of type `bool` with a question in its doc comment to select `true` or `false`. Use `Noul` on `f64` for the probability of a condition. A derived `Choices` enum can combine boolean and string values with `#[choice(value = true)]` and `#[choice(value = "true")]` on separate variants. The answer preserves the declared JSON type. For a named score level, use `Level::new("A small surface scratch").label("cosmetic")`. Levels default to their index as a string. The score uses the ordered level indices. [OpenAI Decisions reference](https://developers.openai.com/api/reference/resources/decisions/methods/create)

Add `input_text`, `input_image` or `input_json` evidence to one field with `.question_parts(field, parts)`. These values are literal. For example, an `input_json` part with `"data": {"paid": false, "quantity": 5}` preserves the boolean and number. The request below shares a package photo across two questions and gives the second question its own reference image. Inspect the prepared body locally, then pass the same `request` to `client.create_with_completion::<Inspection>(request)` with your own image URLs.

```rust
use instructor_ai::decisions::{DecisionError, DecisionModel, DecisionRequest, Noul, PreparedDecision, PromptCacheMode};
use serde_json::json;

#[derive(DecisionModel)]
struct Inspection {
    /// Is the packaging sealed?
    sealed: bool,
    #[decision(Noul::new("Does the package match this reference?"))]
    match_probability: f64,
}

fn main() -> Result<(), DecisionError> {
    let request = DecisionRequest::input(json!([{"role": "user", "content": [{
        "type": "input_image",
        "image_url": "https://example.com/package.jpg",
        "prompt_cache_breakpoint": {"mode": "explicit"}
    }]}]))
    .question_parts("match_probability", [json!({
        "type": "input_image", "image_url": "https://example.com/reference.jpg"
    })])
    .prompt_cache_key("inspection-v1")
    .prompt_cache_mode(PromptCacheMode::Explicit)
    .safety_identifier("user-42");
    let prepared = PreparedDecision::<Inspection>::new("openai/gpt-6-luna", request.clone())?;
    assert_eq!(prepared.body()["questions"][1]["instructions"][1]["image_url"],
        "https://example.com/reference.jpg");
    Ok(())
}
```

For parts that belong to the model definition and contain templates, pass `Instructions::OpenAiParts(json!([...]))` to `Question::new`, `Noul::new` or `Score::new`. Wrap existing native instruction arrays this way when upgrading. OpenAI receives ordinary JSON array instructions as text.

OpenAI places an implicit cache breakpoint at the end of shared input by default. Reuse requires a matching prefix of at least 1,024 tokens in that input. Explicit mode uses marked breakpoints in shared text or image parts. The current minimum cache lifetime is 30 minutes. Partition reuse with `prompt_cache_key` of up to 64 characters. Supply an opaque end-user `safety_identifier` of up to 128 characters. Read `raw["usage"]["input_tokens_details"]` from `create_with_completion` for `cached_tokens` and `cache_write_tokens`, both included in the total input tokens. [OpenAI cache behavior](https://developers.openai.com/api/docs/guides/decisions#reuse-shared-input-with-prompt-caching)

## Validate answers and inspect failures

The same `#[validate(custom = "check")]` and `#[validate(context = "check")]` attributes used for structured generation work with decision models. Each answer passes through its choice enum's checks and its field checks. Model checks run after field validation. Scores reach these functions in application units after scaling. Add `#[model]` alongside `#[derive(DecisionModel)]` when the type also needs a structured generation schema and Serde support. Apply `#[model]` to its choice enums as well.

Add `#[decision(validate = check_ticket)]` to the `Ticket` struct when the final model check should also receive the request's strict flag.

```rust
fn check_ticket(ticket: &mut Ticket, context: &serde_json::Value, strict: bool) -> Result<(), String> {
    if strict && context["requires_team"] == true && matches!(ticket.team, Team::Other) {
        return Err("This ticket requires a named team".into());
    }
    Ok(())
}
```

`DecisionRequest::context(context).strict(false)` passes `false` to this callback. Rust field types, label membership, and numeric ranges are enforced for every request. Application validators receive the original context. The result can be transformed in place.

`DecisionError` identifies the failing stage. Invalid question specifications and templates fail before sending. For HTTP failures, `error.http_details()` gives the status, request ID and provider code when available. It preserves the status and any request ID header even if the transfer fails while reading the body. Missing answers, mismatched types, unknown labels, refusals, and out-of-range values are answer errors. OpenAI responses also require matching names, count, and order. Application failures produce `DecisionError::Validation`. [HTTP diagnostics](concepts.md#diagnose-a-failed-http-request)

To handle a refusal on one field while inspecting other answers, call `let (prepared, raw) = client.execute::<Ticket>(request).await?;`. Inspect `raw["answers"]` and `raw["usage"]`. Call `prepared.parse(&raw)` for the fully validated `Ticket`. This uses one provider request. On a blocking client, omit `.await`.

For an offline check, construct `PreparedDecision::<Ticket>::new(route, context)?`. Inspect its `.body()` and call `.parse(&raw)?` against a saved JSON response. The clients use the same preparation and parsing code.

## Configure the transport

Call `.decisions()?` on a configured OpenAI or OpenRouter `Client` or `BlockingClient` to reuse its model identifier, credentials, timeout, and connection pool. OpenRouter's versioned base ending in `/v1` maps to the corresponding `/alpha/decisions` endpoint. Other bases use the `/decisions` suffix. The following continues the async ticket example.

```rust
let client = instructor_ai::from_provider("openrouter/typesafe/jev-1.14")?;
let decisions = client.decisions()?;
let ticket: Ticket = decisions.create(json!({
    "item": {"kind": "ticket", "body": "Please refund this duplicate charge."}
})).await?;
```

Use `BlockingDecisionsClient::from_provider(route)?` from synchronous code and call the same methods without `.await`. Built-in clients use a 60-second timeout. Customize them with `DecisionsConfig::new(route)?`, `.api_key(key)`, `.endpoint(full_url)`, and `.timeout(Some(duration))`, then `.build()?` or `.build_blocking()?`. Explicit keys take precedence over provider environment variables. `.timeout(None)` disables the built-in deadline.

Reuse a Reqwest client with `.with_client(http.clone())?` or `.with_blocking_client(http.clone())?`. The client controls redirects, which can forward the decision input. Set `.redirect(reqwest::redirect::Policy::none())` on its builder to keep the input at your endpoint. Its timeout applies unless you set a duration for the decision request. To disable its timeout, configure the transport itself.

Like Python, Decisions performs a single request and returns the complete answer set. Streaming, reasks, local response caching, and completion hooks belong to the structured generation client. [Python Decisions guide](https://github.com/567-labs/instructor/blob/b01fff4e01ecab2bdcea6ad24e795bc3f549b89d/docs/concepts/decisions.md)
