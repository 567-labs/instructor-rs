# Python and Rust performance

Compare the time to produce the same typed data from fixed inputs in 53 workflows. [Measured results](#recorded-results)

Local cases start with strings or decoded JSON. HTTP cases use the public clients and a server on the loopback interface. A run needs no provider credentials. The harness in `benchmarks/compare.py` checks its results before printing any ratios. [Python local benchmark suite](https://github.com/567-labs/instructor/blob/06b577966efe31bc4943dabf9234010aa8e06721/benchmarks/README.md)

## Reproduce the run

Use Cargo, rustc, uv and Python 3.12. Start with two clean checkouts at the measured revisions. The commands resolve the Python dependencies from the reference checkout's lockfile and use the recorded Rust dependency graph. Dependency setup and compilation can require network access. Each timed HTTP request goes to the fixture server.

```sh
rs_dir="$(mktemp -d)"
git clone https://github.com/567-labs/instructor-rs.git "$rs_dir"
git -C "$rs_dir" checkout --detach bdeabbcbfc4d719557ec0aff90624f3795c3f672
cd "$rs_dir"
ref_dir="$(mktemp -d)"
git clone https://github.com/567-labs/instructor.git "$ref_dir"
git -C "$ref_dir" fetch origin 06b577966efe31bc4943dabf9234010aa8e06721
git -C "$ref_dir" checkout --detach 06b577966efe31bc4943dabf9234010aa8e06721
uv sync --project "$ref_dir" --python 3.12 --frozen \
    --extra dev --extra google-genai --extra cohere --extra mistral
if [ ! -e Cargo.lock ]; then
    cp benchmarks/recorded/Cargo.lock Cargo.lock
fi
"$ref_dir/.venv/bin/python" benchmarks/compare.py --python-repo "$ref_dir" --smoke
"$ref_dir/.venv/bin/python" benchmarks/compare.py --python-repo "$ref_dir" \
    --rounds 6 --target-ms 10 --output /tmp/instructor-timings.json
```

The lockfile on this branch lists `memchr` as a direct dependency. No package versions changed. Use the pinned checkout above for the original lockfile and its recorded hash.

The driver uses the existing workspace lockfile with `--locked` when present. Compare its hash to the recorded hash to check for dependency changes. If your HTTP proxy configuration requires SOCKS support, add it to the reference environment with `uv pip install --python "$ref_dir/.venv/bin/python" 'httpx[socks]==0.28.1'`. The worker verifies that its imported Instructor package comes from `--python-repo`. The reference commit matters because the isolated benchmarks call internal Python functions used by the public clients.

`--smoke` checks 61 cases, including eight Responses cases for OpenRouter and Mistral using the same compatible transport as OpenAI. The timed run covers 53 cases, prints a Markdown table and can save a JSON report with individual samples and the build environment. Increase `--target-ms` for longer batches. Use an even number of rounds to balance execution order.

## Workloads

| Family | Work per invocation |
| --- | --- |
| Schema | Generate a fresh JSON Schema for a batch with a required list of records via `model_json_schema()` and `Batch::json_schema()`. Compare the required properties and types after resolving references. |
| Parsing | Decode compact JSON into typed batches of 1, 16 or 128 records via `_validate_model_from_json(strict=True)` and `parse_response`. Each record has an integer ID and a title. The fenced case includes a Markdown JSON block. The invalid case must reject a string ID. |
| Context | Parse 16 records and apply a custom model validator using a caller-supplied item limit. Limits of 16 and 15 exercise success and rejection. |
| Local streams | Start with the same pre-split ASCII payload and collect all typed snapshots or iterable items. In `16x128`, 16 is the record count and 128 is the maximum bytes per fragment. The synchronous and asynchronous cases call the libraries' fragment parsers directly. The async cases use an already-created event loop or current-thread Tokio runtime with an immediately available source. |
| First yield | Construct a local stream, obtain one typed snapshot or complete item and drop the stream. The first partial contains ID zero and an absent title. These times include cleanup. |
| Local decisions | Build the request body from the same annotated or derived ticket, including a templated instruction, two choices, a Noul probability and a three-level score scaled to 0–10. Parse pre-decoded responses with a prepared model. A raw score of 1.5 maps to 7.5 and a raw score of 3 must fail. Jev uses a map of answers. OpenAI uses an ordered array with a predicate. |
| Batch | Prepare a complete in-memory JSONL buffer from 16 prompts or parse 16 successful result lines with request IDs and typed records. Cases cover OpenAI, Anthropic and Mistral. For Anthropic, Python sets `temperature=None` and Rust explicitly selects the `extract_data` tool, yielding equivalent batch request bodies. The Python worker redirects the processor's status messages to the null device. Rust retains the raw envelope in each parsed result. |
| Cache | Repeat a typed OpenAI request using an in-process LRU of capacity 10. The initial proof call populates the cache. The fixture server confirms that subsequent requests hit the cache. |
| HTTP creation | Send the same prompt and record schema, then return one typed record. OpenAI, OpenRouter, Anthropic and Mistral use tools. Google Gemini and Cohere use their native schema output. The retry case receives one invalid OpenAI tool result, reasks with feedback and accepts the corrected record. |
| HTTP Responses | Time four OpenAI cases selecting text or a named tool with complete and streamed replies. Smoke checks also cover OpenRouter and Mistral. |
| HTTP parallel tools | Send two different tool definitions through OpenAI, Anthropic or OpenRouter, and consume both returned calls in order. The first returns one record and the second a batch of two records. Rust uses a typed enum and Python an iterable over a union. |
| HTTP streaming | Consume a complete OpenAI, OpenRouter or Anthropic tool call delivered in three argument fragments over server-sent events. The fixture writes the framed events together without delays. |
| HTTP decisions | Call the blocking Decisions client with a mixed ticket model against a fixed answer for direct Jev, Jev through OpenRouter or native OpenAI. The measured work includes preparation, HTTP and typed answer validation. |

`benchmarks/workloads.py` generates each fixture once and the driver passes it to both workers. Validation checks independent expected values, then compares the workers' results across languages and rounds. For a full stream it checks every interim snapshot or completed item in order. Rust must terminate partial streams with `PartialEvent::Complete`. Batch preparation compares decoded request records, allowing for provider schema dialect annotations and the field titles, formats and descriptions emitted by Pydantic and Schemars. Batch result comparison checks IDs, success and typed values. OpenAI decision evidence is compared as decoded JSON. The server counts total, streaming and invalid responses to verify that the clients perform the expected requests and retries.

## Timing method

The OpenAI Responses cases use Rust’s `Mode::ResponsesTools` and Python’s `Mode.RESPONSES_TOOLS`. Each request sets `store=false` and includes a function and a text schema. The text case sets `tool_choice="none"`, and the tool case selects the function with parallel calls disabled. The fixture checks that both schemas agree and require an integer ID and string title. Each streaming response contains three deltas. Python names the streaming function `PartialRecord` and Rust names it `Record`. The server echoes the requested name. For Cohere v2, the server checks that `response_format.json_schema` carries the same record constraints. [Python Responses handler](https://github.com/567-labs/instructor/blob/06b577966efe31bc4943dabf9234010aa8e06721/instructor/v2/providers/openai/handlers.py#L1235) · [Python Cohere handler](https://github.com/567-labs/instructor/blob/06b577966efe31bc4943dabf9234010aa8e06721/instructor/v2/providers/cohere/handlers.py#L360)

The original OpenAI, OpenRouter and Mistral generation cases explicitly select Chat Completions in Rust, matching Python’s provider integrations. OpenAI and Mistral batch cases prepare and parse Chat jobs. The Google case measures a common schema extraction across two protocols. Rust receives a model output step from `/v1/interactions` and Python a candidate from `/v1beta/models/fixture:generateContent`. The server verifies which protocol each worker used. Anthropic clients call `/v1/messages` with their respective API version headers. [Python Google integration](https://github.com/567-labs/instructor/tree/06b577966efe31bc4943dabf9234010aa8e06721/instructor/v2/providers/genai)

Each round starts fresh Python and Rust worker processes sequentially. Their order alternates. The driver builds the Rust worker once with default features using `cargo build --release --package instructor-ai --example benchmark --locked`. The workers create clients, prepare fragments, initialize model types and materialize a result for comparison outside the timed loop. HTTP clients reuse connections within a workload. The server runs in the driver process with HTTP/1.1 keep-alive and TCP_NODELAY.

Each worker warms up a case by doubling the batch length from one until a trial reaches the target duration. It times a new batch of that length with `time.perf_counter_ns` or `Instant`. Each iteration consumes and releases its result, with Rust using `black_box`. A stream iteration covers the entire indicated consumption pattern. Parsing a decision answer excludes question preparation. Serializing results for the harness, interpreter startup, imports, Cargo compilation and reading fixtures fall outside the timer. Python uses its default garbage collector.

For each language the table reports the median of the round-level values `elapsed_ns / iterations` in microseconds. Python / Rust divides the Python median by the Rust median. A ratio of 2 means Rust took half the Python time. A ratio of 0.5 means Rust took twice the Python time. The last column gives the smallest and largest Python / Rust ratio among individual paired rounds.

## Recorded results

Rust took less time across all 53 workload medians and 318 paired rounds. The median ratios ranged from 2.96× for `batch-parse/anthropic` to 229.20× for `decision/jev-latest/questions`. Extracting one record with OpenAI Responses text took 210.94 µs in Rust and 2,502.66 µs in Python. Streaming it took 435.60 µs in Rust and 5,933.72 µs in Python. These timings include client work and immediate replies over loopback. [Reading the numbers](#interpretation-and-limitations)

The run started on 2026-12-01 at 21:20 UTC after all 61 smoke checks passed. Each timed workload ran in six alternating pairs with a 10 ms calibration target. The machine used an Intel Xeon Platinum 8573C with a four-CPU quota, Linux x86-64, CPython 3.12.14, Instructor 1.18.0 and rustc 1.100.0. Both checkouts were clean, with Rust at `bdeabbc` and Python at `06b5779`. The fixture verified 26,844 requests across warmup, timing and result checks, including 4,092 Responses calls, 1,872 Cohere schema requests, 5,346 streams and 936 retry-triggering responses. The raw samples, source fingerprint and dependency hashes are in `benchmarks/recorded/report.json`. [Rust checkout](https://github.com/567-labs/instructor-rs/tree/bdeabbcbfc4d719557ec0aff90624f3795c3f672) · [Python checkout](https://github.com/567-labs/instructor/tree/06b577966efe31bc4943dabf9234010aa8e06721)

| Workload | Python µs/op | Rust µs/op | Python / Rust | Round ratio range |
| --- | ---: | ---: | ---: | ---: |
| schema/batch | 240.068 | 2.573 | 93.31× | 61.93–100.56 |
| parse/1 | 1.621 | 0.153 | 10.63× | 10.31–11.43 |
| parse/16 | 9.922 | 1.568 | 6.33× | 4.02–9.87 |
| parse/128 | 64.101 | 10.995 | 5.83× | 4.91–8.00 |
| parse/fenced | 21.517 | 1.351 | 15.93× | 13.07–37.63 |
| parse/invalid | 2.408 | 0.452 | 5.33× | 3.88–14.99 |
| context/validate | 9.475 | 1.322 | 7.17× | 6.85–21.62 |
| context/validate_error | 16.446 | 1.446 | 11.38× | 10.64–34.88 |
| partial/1x8 | 81.326 | 3.805 | 21.38× | 20.97–78.11 |
| partial/16x16 | 1296.552 | 159.931 | 8.11× | 6.30–8.33 |
| partial/16x128 | 175.632 | 18.569 | 9.46× | 8.31–11.46 |
| partial/128x128 | 6295.202 | 1293.290 | 4.87× | 3.60–4.92 |
| iterable/1x8 | 8.526 | 0.754 | 11.31× | 10.48–11.87 |
| iterable/16x16 | 81.831 | 6.370 | 12.85× | 11.93–13.98 |
| iterable/16x128 | 66.836 | 6.073 | 11.01× | 10.30–11.94 |
| iterable/128x128 | 553.351 | 49.434 | 11.19× | 10.59–11.89 |
| partial_first/16x20 | 16.331 | 0.929 | 17.58× | 17.36–17.75 |
| iterable_first/16x20 | 7.173 | 0.621 | 11.55× | 7.18–13.23 |
| partial_async/16x16 | 1363.410 | 159.729 | 8.54× | 8.19–8.63 |
| iterable_async/16x16 | 110.070 | 7.246 | 15.19× | 7.99–18.88 |
| decision/jev-latest/questions | 851.245 | 3.714 | 229.20× | 89.98–258.03 |
| decision/jev-latest/answers | 4.569 | 0.400 | 11.44× | 7.07–29.84 |
| decision/jev-latest/reject | 1.566 | 0.431 | 3.63× | 3.52–6.26 |
| decision/gpt-6-luna/questions | 915.365 | 4.563 | 200.62× | 177.52–541.56 |
| decision/gpt-6-luna/answers | 5.894 | 0.411 | 14.34× | 11.58–46.42 |
| decision/gpt-6-luna/reject | 2.701 | 0.453 | 5.96× | 5.50–9.43 |
| batch-prepare/openai | 2774.543 | 88.970 | 31.19× | 27.51–147.93 |
| batch-parse/openai | 127.377 | 27.011 | 4.72× | 4.31–16.81 |
| batch-prepare/anthropic | 2641.792 | 85.855 | 30.77× | 25.97–124.18 |
| batch-parse/anthropic | 112.577 | 38.004 | 2.96× | 2.75–8.58 |
| batch-prepare/mistral | 2495.887 | 92.733 | 26.91× | 25.08–37.55 |
| batch-parse/mistral | 125.227 | 29.614 | 4.23× | 3.95–4.81 |
| cache/hit | 550.894 | 6.884 | 80.02× | 75.16–325.55 |
| http/openai | 1883.703 | 179.192 | 10.51× | 7.07–31.70 |
| http/anthropic | 2057.288 | 191.857 | 10.72× | 6.76–14.74 |
| http/openrouter | 1918.818 | 179.749 | 10.68× | 8.50–11.94 |
| http/google | 4063.130 | 148.400 | 27.38× | 19.59–28.67 |
| http/cohere | 1656.474 | 168.175 | 9.85× | 8.48–30.49 |
| http/mistral | 9265.653 | 167.193 | 55.42× | 42.21–457.53 |
| http/retry | 3924.863 | 341.788 | 11.48× | 11.02–13.31 |
| http-parallel/openai | 3595.863 | 190.075 | 18.92× | 16.24–20.71 |
| http-stream/openai | 4846.208 | 207.817 | 23.32× | 22.26–26.32 |
| http-parallel/anthropic | 2807.710 | 213.109 | 13.17× | 8.89–20.74 |
| http-stream/anthropic | 4240.505 | 204.780 | 20.71× | 18.87–26.90 |
| http-parallel/openrouter | 3605.037 | 216.879 | 16.62× | 8.52–23.39 |
| http-stream/openrouter | 5092.072 | 238.804 | 21.32× | 1.40–54.45 |
| http-decision/typesafe/jev-latest | 1762.729 | 202.675 | 8.70× | 4.12–40.20 |
| http-decision/openrouter/typesafe/jev-1.14 | 1975.854 | 176.938 | 11.17× | 8.65–13.98 |
| http-decision/openai/gpt-6-luna | 2345.639 | 262.470 | 8.94× | 1.89–31.02 |
| http/openai/responses-text | 2502.657 | 210.944 | 11.86× | 2.24–15.90 |
| http-stream/openai/responses-text | 5933.718 | 435.595 | 13.62× | 3.83–25.98 |
| http/openai/responses-tool | 2522.693 | 210.658 | 11.98× | 6.11–17.38 |
| http-stream/openai/responses-tool | 5685.669 | 235.837 | 24.11× | 4.91–28.87 |

In the previous 61-case report, Rust sent `response_format.json_schema` for Cohere v2 and Python sent `response_format.schema`. The 8.86× ratio in that report measures handling the same reply across different request contracts. Its twelve Responses rows shared a transport, with Python submitting both a function and text schema. [Previous 61-case report](https://github.com/567-labs/instructor-rs/blob/678f295119fe5201fbb1e3ca28cbcd31efaeb9ed/benchmarks/recorded/report.json) · [Earlier 49-case report](https://github.com/567-labs/instructor-rs/blob/4328ec17dd5905d25210fb5b39f707768a88c527/benchmarks/recorded/report.json)

## Interpretation and limitations

The fixtures have fixed field types, short strings and predictable chunk boundaries. Partial streams retain all snapshots until the end of each iteration, so their cost grows with the number and size of intermediate models. First-yield measurements start with fragments already in memory. The synchronous and asynchronous cases isolate local work under a single consumer. Applications with different schemas, backpressure or concurrent requests can have different costs.

HTTP timings include the provider SDK on the Python side, the Rust HTTP client, the fixture server and OS scheduling. Both workers reuse their native client stacks. Provider requests can differ in optional metadata and schema representation. The server simulates immediate responses and the measurements exclude remote network latency, model inference and token generation delays. These ratios describe the measured client workflows on this machine. Python also uses native Rust components through Pydantic Core and jiter.

The report measures warmed wall-clock time with synthetic replies in a loopback-only Linux network. The shared cgroup recorded 85.789 ms of CPU throttling during the rounds. CPU frequency, other host activity, allocator state and compiler versions affect the results. Check the range column for variability. A 10 ms calibration target can yield small batches for expensive operations. Memory use, tail latency and concurrent throughput require separate measurements.

HTTP stream timings cover the entire response. Both explicit Responses choices can yield a preview while more deltas are pending. In hybrid mode with automatic tool choice, Rust can hold text until completion while waiting for a matching function. [Choosing a streaming mode](streaming.md#handle-errors-and-cancellation)

The Responses smoke checks exercise three Rust provider configurations sharing Python’s OpenAI-compatible transport. Google uses different SDK protocols across languages. Batch timings cover in-memory preparation and parsing. To measure disk downloads or isolate a specific change, add a dedicated workload and alternate revisions under the same conditions.

## Inspect the dependency graph

For a Linux x86-64 consumer with `instructor-ai` as its only dependency, Cargo 1.100.0 selected the following package versions. The counts include Instructor and its transitive normal and build dependencies. Each distinct package name and version counts once. The consumer's own package and test dependencies are excluded.

| Configuration | Packages | Build dependencies affected |
| --- | ---: | --- |
| Baseline at `e820e17` | 160 | Includes both the legacy SDK and the provider-neutral HTTP client. |
| Defaults | 152 | Provider requests use Reqwest with Rustls 0.23. |
| `features = ["legacy-openai"]` | 158 | Adds `openai-api-rs`, `minreq`, `rustls` 0.21, `rustls-webpki` 0.101, `sct` and `webpki-roots` 0.25. |

To reproduce the counts from a fresh workspace checkout with cached dependencies, use the recorded lockfile. Run the same command at the baseline to compare. The target platform, lockfile and other dependencies in your application affect the counts.

```sh
cp benchmarks/recorded/Cargo.lock Cargo.lock
count_packages() {
  cargo tree --locked --offline -p instructor-ai --edges normal,build \
    --prefix none --format '{p}' "$@" | awk '{print $1, $2}' | sort -u | wc -l
}
count_packages
count_packages --features legacy-openai
```
