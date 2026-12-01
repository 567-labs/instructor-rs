# Instructor for Rust

Turn an LLM response into a Rust value. Annotate your type with `#[model]` and call `client.create(prompt)`. Instructor derives the schema and can ask the model to correct an invalid reply.

## Route your first ticket

This CLI extracts an order ID and a queue from a customer message. With recent stable Rust, add the Git revision below. The crates.io release predates these APIs.

```sh
cargo new ticket-router
cd ticket-router
cargo add instructor-ai --git https://github.com/567-labs/instructor-rs \
  --rev 278dcced36a2b5b076d7b1fd20606eaabc7a75de
```

Replace `src/main.rs` with this program. The `Ticket` annotation sets the response type, and the `match` selects the action for each queue. [Try it without a key](#try-a-saved-reply-without-a-key)

```rust
use instructor_ai::{model, Error};

#[model]
#[serde(rename_all = "snake_case")]
enum Queue {
    Billing,
    Shipping,
    Other,
}

#[model]
struct Ticket {
    queue: Queue,
    order_id: String,
}

fn main() -> Result<(), Error> {
    let client = instructor_ai::BlockingClient::from_provider("openai/gpt-6-luna")?;
    let ticket: Ticket = client.create("Route this ticket: I was charged twice for order A17.")?;

    let action = match ticket.queue {
        Queue::Billing => "Review charges",
        Queue::Shipping => "Check tracking",
        Queue::Other => "Read the ticket",
    };
    println!("{action} for order {}", ticket.order_id);
    Ok(())
}
```

Set `OPENAI_API_KEY` and run the CLI. Expect `Review charges for order A17`.

```sh
cargo run
```

## Try a saved reply without a key

Replace the `client` and `ticket` bindings in `main` with these lines.

```rust
let saved_reply = r#"{"queue":"billing","order_id":"A17"}"#;
let ticket: Ticket = instructor_ai::parse_response(saved_reply, &Default::default())?;
```

Run `cargo run`. Try `shipping` to select another action, or `sales` to see the parser reject an unknown queue. For a full response saved with `create_with_completion`, use `parse_completion`. [Parse a saved completion](docs/types.md#parse-a-saved-completion)

## Choose your provider

Pass a model your account can access to `BlockingClient::from_provider` and set its key.

| Provider | Model argument | Environment variable |
| --- | --- | --- |
| OpenAI | `"openai/gpt-6-luna"` | `OPENAI_API_KEY` |
| Anthropic | `"anthropic/claude-haiku-5-5"` | `ANTHROPIC_API_KEY` |
| OpenRouter | `"openrouter/openai/gpt-6.2-sol"` | `OPENROUTER_API_KEY` |

You can also use Google Gemini, Cohere or Mistral. [Provider setup and supported modes](docs/providers.md)

## Build on the example

- Use `Client` and await `client.create::<Ticket>(message)` in a Tokio service. [Async quickstart](docs/index.md#call-from-tokio)
- Check the order ID against your records and retry with feedback. [Response types](docs/types.md) · [Validation and retries](docs/concepts.md)
- Preview one ticket with `create_partial::<Ticket>` or process tickets as they arrive with `create_iterable::<Ticket>`. [Streaming](docs/streaming.md)
- Choose a queue and score urgency with OpenAI or Jev. [Typed decisions](docs/decisions.md)
- Read a receipt, verify a quote or process a backlog. [Media input](docs/media.md) · [Source citations](docs/grounded-extraction.md) · [Batch jobs](docs/batch.md)

Porting a Python application? [Supported workflows](docs/parity.md) · [Benchmarks](docs/benchmarks.md)
