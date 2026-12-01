# Extract your first typed response

Extract a name and age into a `Person`. Instructor checks that both fields are present and that the age fits in a `u8`.

## Add Instructor to your project

For a new executable, run `cargo new people` and `cd people`. Add Instructor from Git while these APIs await release on crates.io.

```sh
cargo add instructor-ai --git https://github.com/567-labs/instructor-rs \
  --rev bdeabbcbfc4d719557ec0aff90624f3795c3f672
```

The default build includes all six generation providers, streaming, Decisions and the model derives. For a project beside a local checkout, you can use `cargo add instructor-ai --path ../instructor-rs/instructor`.

## Call from Tokio

For async requests, add Tokio and replace `src/main.rs` with the program below.

```sh
cargo add tokio@1 --features macros,rt-multi-thread
```

```rust
use instructor_ai::{model, Client, Error};

#[model]
struct Person {
    name: String,
    age: u8,
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let client = Client::from_provider("openai/gpt-6-luna")?;
    let person = client.create::<Person>("Extract the person. Ada Chen is 37.").await?;
    println!("{} is {}", person.name, person.age);
    Ok(())
}
```

Set `OPENAI_API_KEY` and run `cargo run`. Expect `Ada Chen is 37`. To use Claude, pass `anthropic/claude-haiku-5-5` and set `ANTHROPIC_API_KEY`. [Model IDs and credentials](providers.md)

## Call from synchronous code

This CLI needs only `instructor-ai`. Copy it into `src/main.rs`, set `OPENAI_API_KEY` and run `cargo run -- openai/gpt-6-luna`.

```rust
--8<-- "instructor/examples/extract.rs"
```

## Try a stream without a key

Run this example from the Instructor checkout to watch a saved `Person` arrive in fragments. [Copy the replay into your project](streaming.md#replay-fragments-locally)

```sh
cargo run -p instructor-ai --example replay
```

## Choose an operation

Use `.await?` on `Client` and `?` on `BlockingClient` to get the values below.

| Goal | Method | Value on success |
| --- | --- | --- |
| Read one model, scalar, or collection | `create::<T>(request)` | `T` |
| Inspect provider metadata | `create_with_completion::<T>(request)` | `(T, serde_json::Value)` |
| Count attempts and tokens | `create_with_metadata::<T>(request)` | `Completion<T>` |
| Inspect token usage across attempts | `create_with_usage::<T>(request)` | `(Completion<T>, TokenUsage)` |
| Read the provider response as JSON | `create_raw(request)` | `serde_json::Value` |
| Show a preview of one object | `create_partial::<T>(request)` | Stream or iterator of `Result<PartialEvent<T>, Error>` |
| Process completed records as they arrive | `create_iterable::<T>(request)` | Stream or iterator of `Result<T, Error>` |
| Apply a check after deserialization | `create_validated(request, check)` | `T` |
| Receive several named tool calls | `create_parallel::<T>(request)` | `Vec<T>` |

For choices, probabilities, and scores, use the dedicated Decisions client. [Decisions with OpenAI and Jev](decisions.md)

## Moving from the original Rust client

If your code imports `from_openai` or `InstructorClient`, append `--features legacy-openai` to the `cargo add` command above. The SDK wrapper sends the schema derived from your Rust type, including enum choices, integer fields and nullable values.

To migrate, annotate your types with `#[model]`, pass your model name to `BlockingClient::from_provider` and replace `chat_completion::<T>(request, attempts)` with `create::<T>(prompt)`. For three total attempts, pass `Request::new(prompt).max_retries(2)`. Remove the feature after migrating. [Response types](types.md) · [Validation and retries](concepts.md)
