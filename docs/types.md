# Design a response type

Apply `#[model]` to your output type and each nested type you own. Instructor derives a schema, Serde support, validation and a partial type. Add `#[derive(Debug)]` to print the whole value.

## Choose the field types

Use a struct for named fields, an enum for allowed choices and `Vec<T>` for a collection. With `let meeting: Meeting = client.create(request)?;`, the annotation selects your response type. On an async client, use `.await?`.

Serde reads an absent `Option<T>` field or JSON `null` as `None`. Use `#[serde(default)]` for a fallback when a key is missing. A `u16` accepts integers from 0 through 65535 and rejects quoted digits.

### Port a Python type annotation

| Python | Rust |
| --- | --- |
| `str`, `bool`, `int`, `float` | `String`, `bool`, an integer type, `f64` |
| `list[Person]` | `Vec<Person>` |
| `Person \| None` | `Option<Person>` for an optional key. See below for a required key. |
| `dict[str, T]` | `BTreeMap<String, T>` or `HashMap<String, T>` |
| `BaseModel` or `TypedDict` | `#[model]` on a struct |
| `Literal` or string enum | Unit variants of a `#[model]` enum |
| Discriminated union | Enum with `#[serde(tag = "kind")]` |
| `Field(description=...)` | `///` or `#[description("…")]` on the field |
| `Field(alias=...)` | `#[serde(rename = "wireName")]` |
| `Partial[Meeting]` | `Partial<Meeting>` |

### Require a field that accepts null

In Pydantic v2, `email: str | None` requires the key and accepts JSON `null`. To get that behavior in Rust, define an untagged enum and use it directly as the field type. [Python partial validation tests](https://github.com/567-labs/instructor/blob/b01fff4e01ecab2bdcea6ad24e795bc3f549b89d/tests/dsl/test_partial.py#L1015)

```rust
use instructor_ai::model;

#[model]
#[serde(untagged)]
enum Nullable<T> {
    Value(T),
    Null,
}

#[model]
struct Contact {
    email: Nullable<String>,
}
```

The schema lists `email` in `required` and allows a string or null. A string becomes `Nullable::Value(email)`, `{"email": null}` yields `Nullable::Null`, and `{}` fails deserialization. A streaming preview shows `None` for both pending and null values. On finalization, `PartialEvent::Complete` carries the enum for a present key, and an absent key yields an error. [Streaming guide](streaming.md)

## Inspect the schema and parse a sample locally

This example models an in-person or remote venue, a list of attendees, a renamed field, and an optional duration. `response_schema` exposes the provider-neutral request schema. `parse_response` uses the same typed parser and contextual validation as extraction. The example uses `serde_json = "1"` to construct an empty validation context.

```sh
cargo run -p instructor-ai --example types
```

```rust
--8<-- "instructor/examples/types.rs"
```

`meetingTitle` appears on the wire and `meeting.title` in Rust. The `kind` tag selects a `Venue` variant. For strict output, keep the tagged enum in its own field (`venue: Venue`). Flattening the variants alongside the meeting fields produces overlapping object schemas. On routes that require each object to declare all its keys, Instructor returns a configuration error before sending the request. If your application needs the flat format, use `Request::new(prompt).strict(false)` on a compatible route. [Provider modes](providers.md)

## Parse a saved completion

Save the raw JSON value returned by `create_with_completion` with its provider and mode. Pass all three to `parse_completion` to run extraction and validation again locally. Supply a new validation context or use `&Value::Null` for an empty one. For a file, load the envelope with `serde_json::from_reader(std::fs::File::open(path)?)?`. This example checks quotes from a saved Anthropic tool call against a source passage. [Python `ResponseSchema.from_response`](https://github.com/567-labs/instructor/blob/b01fff4e01ecab2bdcea6ad24e795bc3f549b89d/instructor/v2/core/function_calls.py#L168)

```rust
use instructor_ai::{parse_completion, Citations, Error, Mode, Provider};
use serde_json::json;

fn main() -> Result<(), Error> {
    let raw = json!({
        "stop_reason": "tool_use",
        "content": [{
            "type": "tool_use", "id": "toolu_1", "name": "Citations",
            "input": {"substring_quotes": ["opened in 1901", "A grant funded it."]}
        }]
    });
    let source = json!({"context": "The library opened in 1901."});
    let citations: Citations = parse_completion(Provider::Anthropic, Mode::Tools, &raw, &source)?;
    assert_eq!(citations.substring_quotes, ["opened in 1901"]);
    Ok(())
}
```

## Return a scalar or collection directly

Providers often require an object at the root of a tool schema. Instructor wraps a scalar in a `content` field and an array in a `tasks` field, then unwraps the result for the caller. Inspect the native schema using `T::json_schema()` with the `InstructMacro` trait in scope.

```rust
use instructor_ai::{parse_response, response_schema, Error, InstructMacro};
use serde_json::Value;

fn main() -> Result<(), Error> {
    let count: u16 = parse_response(r#"{"content": 42}"#, &Value::Null)?;
    let names: Vec<String> = parse_response(r#"{"tasks": ["Ali", "Bo"]}"#, &Value::Null)?;
    assert_eq!(count, 42);
    assert_eq!(names, ["Ali", "Bo"]);
    assert_eq!(u16::json_schema()["type"], "integer");
    assert_eq!(response_schema::<u16>()["properties"]["content"]["type"], "integer");
    Ok(())
}
```

Use `ResponseModel` as the bound in helpers that extract arbitrary supported types. It includes the Instructor schema and validation trait and owned Serde deserialization. The caller retains the concrete return type.

```rust
use instructor_ai::{BlockingClient, Error, ResponseModel};

fn extract<T: ResponseModel>(client: &BlockingClient, text: &str) -> Result<T, Error> {
    client.create(text)
}

fn main() -> Result<(), Error> {
    let client = BlockingClient::from_provider("anthropic/claude-haiku-5-5")?;
    let names: Vec<String> = extract(&client, "List the names. Ali and Bo attended.")?;
    println!("{names:?}");
    Ok(())
}
```

For a sequence processed item by item, pass the element type to `create_iterable::<T>`. For a preview of a single object, pass the complete type to `create_partial::<T>`. [Streaming and partial types](streaming.md) · [Contextual validators](concepts.md)

## Model a shipment manifest

A `Manifest` contains a `Vec<Package>`. Each package has a typed state and an optional carrier. Use `#[serde(rename_all = "snake_case")]` to parse `in_transit` as `ShipmentState::InTransit`.

```rust
use instructor_ai::{model, parse_response, Error};
use serde_json::Value;

--8<-- "instructor/tests/support/generation.rs:shipment-models"

fn main() -> Result<(), Error> {
    let text = r#"{
        "depot": "North",
        "packages": [
            {"tracking_id": "A1", "state": "packed", "carrier": null},
            {"tracking_id": "B2", "state": "in_transit", "carrier": "Swift"}
        ]
    }"#;
    let manifest: Manifest = parse_response(text, &Value::Null)?;
    assert_eq!(manifest.depot, "North");
    assert!(manifest.packages[0].carrier.is_none());
    let second = &manifest.packages[1];
    assert_eq!(second.state, ShipmentState::InTransit);
    assert_eq!(second.carrier.as_deref(), Some("Swift"));
    Ok(())
}
```

### Test increasingly complex response types

Run the offline cases from the checkout to try scalars, flat records, enums, lists, nested records and the manifest across six providers. The second test checks that a rejected `lost` label triggers a correction to `in_transit`. [Cases and expected replies](https://github.com/567-labs/instructor-rs/blob/bdeabbcbfc4d719557ec0aff90624f3795c3f672/instructor/tests/support/generation.json) · [Python extraction cases](https://github.com/567-labs/instructor/blob/06b577966efe31bc4943dabf9234010aa8e06721/tests/llm/test_core_providers/test_basic_extraction.py) · [Python enum cases](https://github.com/567-labs/instructor/blob/06b577966efe31bc4943dabf9234010aa8e06721/tests/llm/test_core_providers/test_model_complexity.py) · [Select a live counterpart](parity.md#opt-in-live-checks)

```sh
cargo test -p instructor-ai --test providers complexity::
cargo test -p instructor-ai --test providers complexity::invalid_enum_in_nested_record_causes_a_reask -- --exact
```

## Analyze a schema before selecting a mode

`analyze_schema::<T>()` reports structural findings, complexity, and an optional mode recommendation. To get a provider-specific choice, use `select_mode::<T>(provider)`, which prefers strict output, or reuse the report with `report.select_mode(provider, prefer_strict)`. Apply the returned mode to the provider configuration to use it. This local analysis uses heuristics, including a token estimate of 15 per declared field. Check the chosen model's capabilities before relying on its recommendation.

```rust
use instructor_ai::{analyze_schema, model, select_mode, Provider};

#[model]
struct Label {
    name: String,
}

fn main() {
    let report = analyze_schema::<Label>();
    let mode = select_mode::<Label>(Provider::OpenAI);
    println!("Complexity {}, mode {mode:?}", report.complexity_score());
    assert_eq!(mode, report.select_mode(Provider::OpenAI, true));
}
```

For an existing schema value, call `SchemaAnalysis::from_json_schema(&schema)`. Use `has_warnings()` and `has_errors()` to inspect findings. [Provider modes](providers.md)
