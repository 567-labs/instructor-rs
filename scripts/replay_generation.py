"""Fixed result data and native JSON / SSE envelopes for paired generation."""

import ast
import json
from pathlib import Path

from jsonschema import Draft202012Validator
from referencing import Registry

from paired_live import generation_model


FIXTURES = Path(__file__).parent / "fixtures" / "replay"
# Shared with instructor/tests/providers/complexity.rs.
CASES = json.loads(
    (
        Path(__file__).resolve().parents[1] / "instructor/tests/support/generation.json"
    ).read_text()
)

# Current Rust defaults and the endpoints used by their pinned pytest selectors.
PYTHON_ROUTES = {
    "openai_structured": "openai_chat",
    "openrouter_responses": "openrouter_chat",
    "mistral_responses": "mistral_chat",
    "google_interactions": "google_genai",
}


def first_user_text(provider, body):
    messages = body.get("messages") or body.get("contents") or body.get("input")
    if isinstance(messages, str):
        return messages
    if provider == "cohere" and not body.get("tools"):
        # Python's Cohere handler prepends its schema in a separate user message.
        assert "json schema below" in messages[0]["content"], (
            "missing schema instruction"
        )
        messages = messages[1:]
    for item in messages or []:
        if item.get("role") == "user" or item.get("type") == "user_input":
            content = item.get("content", item.get("parts"))
            if isinstance(content, str):
                return content
            return "".join(block["text"] for block in content)
    raise AssertionError("expected a user prompt")


def generation_response(language, provider, contract, path, body, attempt):
    route, name = contract.split("::")
    if language == "python":
        route = PYTHON_ROUTES.get(route, route)
    case = CASES[name]
    data = case["answer"]
    model = generation_model(provider, name)
    stream = name.endswith("_streaming")
    expected_path = {
        "openai_chat": "/v1/chat/completions",
        "openai_responses": "/v1/responses",
        "openai_structured": "/v1/responses",
        "openrouter_responses": "/api/v1/responses",
        "mistral_responses": "/v1/responses",
        "google_interactions": "/v1/interactions",
        "openrouter_chat": "/api/v1/chat/completions",
        "mistral_chat": "/v1/chat/completions",
        "anthropic_messages": "/v1/messages",
        "google_genai": f"/v1beta/models/{model}:"
        + ("streamGenerateContent" if stream else "generateContent"),
        "cohere_chat": "/v2/chat",
    }[route]
    assert path == expected_path, f"expected {expected_path}, got {path}"
    request = json.dumps(body)
    prompt = first_user_text(provider, body)
    assert prompt == case["prompt"], f"unexpected user prompt {prompt!r}"
    if route != "google_genai":
        assert body["model"] == model, "unexpected model"
        assert (body.get("stream") is True) == stream, "unexpected stream flag"
    if name in {"test_enum_extraction", "test_nested_enum_collection"}:
        assert all(s in request for s in ("packed", "in_transit", "delivered")), (
            "missing enum schema labels"
        )
    if attempt == 2:
        assert "Check both fields against the original text" in request, (
            "missing reask feedback"
        )

    protocol, tool, schema = wire_protocol(provider, route, body)
    Draft202012Validator.check_schema(schema)
    Draft202012Validator(schema, registry=Registry()).validate(data)
    assert schema["type"] == "object" and set(data) <= schema["properties"].keys(), (
        "expected all answer fields in the request schema"
    )

    text = json.dumps(data)
    fragments = []
    if stream:
        fragments = [text[:14], text[14:21], text[21:]]
        if name == "test_iterable_streaming" and route == "mistral_chat":
            # Mistral serves a complete tasks envelope per item in tools mode.
            fragments = [json.dumps({"tasks": [item]}) for item in data["tasks"]]

    fields = {"$model": model, "$name": tool, "$object": data, "$text": text}
    if stream:
        fields.update(zip(("$first", "$second", "$third"), fragments, strict=True))
    reply = wire_reply(protocol, fields, stream)
    return model, prompt, data, reply


def google_schema(node):
    """Translate the generateContent fixture's OpenAPI types and nullability."""
    schema = dict(node)
    if "type" in schema:
        schema["type"] = node["type"].lower()
    if "properties" in schema:
        schema["properties"] = {
            k: google_schema(v) for k, v in node["properties"].items()
        }
    if "items" in schema:
        schema["items"] = google_schema(node["items"])
    if "anyOf" in schema:
        schema["anyOf"] = [google_schema(v) for v in node["anyOf"]]
    if schema.pop("nullable", False):
        return {"anyOf": [schema, {"type": "null"}]}
    return schema


def wire_protocol(provider, route, body):
    if route == "google_interactions":
        assert body["store"] is False, "expected stateless interaction"
        output = body["response_format"]
        assert output["type"] == "text" and output["mime_type"] == "application/json"
        return route, None, output["schema"]
    if route in PYTHON_ROUTES:
        output = body["text"]["format"]
        assert output["type"] == "json_schema" and output["strict"] is True
        return "responses_text", None, output["schema"]
    tools = body.get("tools")
    if provider == "cohere" and not tools:
        # The paired Python selector writes the schema as a Python dictionary.
        schema = ast.literal_eval(body["messages"][0]["content"].splitlines()[1])
        return "cohere_text", None, schema
    if provider == "google" and not tools:
        schema = google_schema(body["generationConfig"]["responseSchema"])
        return "google_text", None, schema
    tool = tools[0]
    if route == "openai_responses":
        return route, tool["name"], tool["parameters"]
    if provider == "anthropic":
        return provider, tool["name"], tool["input_schema"]
    if provider == "google":
        declarations = tool.get("functionDeclarations") or tool["function_declarations"]
        return (
            "google_tool",
            declarations[0]["name"],
            google_schema(declarations[0]["parameters"]),
        )
    protocol = "cohere_tool" if provider == "cohere" else "chat"
    return protocol, tool["function"]["name"], tool["function"]["parameters"]


def wire_reply(protocol, fields, stream):
    """Each JSONL file holds one completion followed by its ordered SSE data frames.

    Only entire field values are substituted. JSON encoding and SSE framing
    happen afterward, so quotes and newlines in the payload stay literal.
    """

    def fill(record):
        return {
            key: fields[value]
            if isinstance(value, str) and value.startswith("$")
            else value
            for key, value in record.items()
        }

    path = FIXTURES / (protocol + ".jsonl")
    completion, *events = path.read_text().splitlines()
    if stream:
        if not events:
            raise ValueError(f"no streaming fixture for {protocol}")
        return [json.loads(line, object_hook=fill) for line in events]
    return json.loads(completion, object_hook=fill)
