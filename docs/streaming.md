# Stream typed output

Preview a meeting as its fields arrive with `create_partial::<Meeting>`. To process a list one assignment at a time, use `create_iterable::<Assignment>`.

## Watch a partial model take shape

`#[model]` generates a `MeetingPartial` type with optional fields. Import `instructor_ai::Partial` to refer to it as `Partial<Meeting>`.

| Field on `Meeting` | Field on `MeetingPartial` |
| --- | --- |
| `title: String` | `title: Option<String>` |
| `venue: Venue` | `venue: Option<VenuePartial>` |
| `organizer: Option<Person>` | `organizer: Option<PersonPartial>` |
| `attendees: Vec<Person>` | `attendees: Option<Vec<PersonPartial>>` |

Display each `PartialEvent::Partial(snapshot)` as a preview. Its fields can repeat, change, or contain a Serde default before the value arrives. On success, zero or more previews lead to one `PartialEvent::Complete(meeting)` with a validated `Meeting`.

Run the async example with `ANTHROPIC_API_KEY` set. For an external crate, add `tokio = { version = "1", features = ["macros", "rt"] }` and `futures-util = "0.3"` to your Cargo dependencies.

```sh
cargo run -p instructor-ai --example stream_partial -- anthropic/claude-haiku-5-5
```

```rust
--8<-- "instructor/examples/stream_partial.rs"
```

You can also preview a scalar, array or union. With `create_partial::<Vec<Meeting>>`, each snapshot contains the list so far, and `Complete` holds the validated list.

## When nested validators run

A nested model can validate as soon as its object closes, including inside a list, map or option. In the fragments below, the child validator multiplies `n` by 3. Each preview and the final result start from the original input, so keep validators deterministic.

| Next fragment | Observed event |
| --- | --- |
| `{"items":[{"kind":"counted","child":{"n":2` | `Partial` with `n = Some(2)`. The child is open. |
| `}` | `Partial` with `n = Some(6)`. The child has closed inside the open entry. |
| `}]}` | `Complete` with `n = 6`. Final validation starts from the input value 2. |

A tagged enum needs a complete tag to select the child validator. For an untagged enum, its variant can change while its object is open. Once the child closes, the preview uses the validated variant and its fields, including fields with different input and output names. A flattened struct or map validates with its parent. Multiple flattened fields and custom deserializers can require the complete parent to resolve nested values.

In the Python replay at `b01fff4`, the child in `list[Counted | Raw]` kept `n = 2` until root validation. [Python tracker](https://github.com/567-labs/instructor/blob/b01fff4e01ecab2bdcea6ad24e795bc3f549b89d/instructor/v2/dsl/json_tracker.py) · [Python partial construction](https://github.com/567-labs/instructor/blob/b01fff4e01ecab2bdcea6ad24e795bc3f549b89d/instructor/v2/dsl/partial.py)

Run the local tests to replay tagged and flattened objects at every split point.

```sh
cargo test -p instructor-ai --test partial_completeness
```

## Replay fragments locally

Test your display with saved JSON fragments in arrival order. Remove the provider event envelopes first.

```sh
cargo run -p instructor-ai --example replay
```

```rust
--8<-- "instructor/examples/replay.rs"
```

The example previews `Ad`, then `Ada`, before completing with `Ada` and age `37`.

Use `streaming::partial` or `streaming::iterable` for iterators, and `partial_async` or `iterable_async` for async streams. Each input is a `Result`, so a source error propagates in order. Append `_with_context` to any of these functions to pass validation context, as in `streaming::partial_with_context(fragments, context)`.

## Process complete records

Each `Ok(assignment)` has passed validation, including contextual checks. Run the blocking example with `OPENROUTER_API_KEY` set.

```sh
cargo run -p instructor-ai --example stream_iterable -- openrouter/openai/gpt-6.2-sol
```

```rust
--8<-- "instructor/examples/stream_iterable.rs"
```

Use a `for` loop on a blocking iterator or `StreamExt::next().await` on an async stream. A later record may fail. To commit records together, collect into `Result<Vec<_>, _>` or use `TryStreamExt::try_collect`. For a non-streaming list, call `create::<Vec<Assignment>>`.

For long lists, prefer `create_iterable` when you only need finished records. A partial snapshot includes the growing list each time. The partial decoder accepts up to 16 MiB of JSON text, including whitespace across all fragments. The iterable decoder limits each record and the wrapper metadata separately, so the whole list can be larger.

## Handle errors and cancellation

- Check for errors when opening the stream and at each item. Parse and validation failures can trigger retries until the first value arrives. Subsequent failures terminate the stream.
- With an OpenAI `conversation`, retrying also requires a completed turn with its output items. If parsing fails earlier, inspect the conversation before sending your next turn.
- Persist a single object on `Complete`. An interrupted response can yield previews followed by an error. On OpenAI, OpenRouter and Mistral Responses, completion requires the provider's `response.completed` event and final validation.
- A Responses stream fails if the final payload differs from the text or tool arguments already streamed, even by whitespace. An iterable also fails on a repeated top-level `tasks` key. Earlier records may already have reached your code. Collect the stream before saving records when you need all-or-nothing results.
- Drop the iterator or stream to release the upstream response early.

In `MarkdownJson` mode, a single model waits until the end for the last complete JSON candidate. Collections yield fenced values as their enclosing objects or arrays close, or bare values at the end when the response has no fence.

In `ResponsesTools` mode, named function arguments stream as they arrive. Instructor holds text until completion because the model can follow it with a function call. For immediate text previews, use `JsonSchema` or pass `.option("tool_choice", "none")` with `ResponsesTools`.

A collection can arrive as a bare array or a `{"tasks": [...]}` envelope. With `.with_chat_completions()` and tool mode, `create_iterable` handles interleaved arguments. Use `create_parallel` for distinct named tools. [Parallel tools](parallel.md) · [Providers](providers.md) · [Response types](types.md) · [Python comparison](parity.md)
