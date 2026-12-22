# presenton-llm

LLM provider clients for Presenton. This crate is a Rust port of the public
behaviour of the Python package `llmai` 0.3.17 (Apache-2.0, see `NOTICE`)
that the Presenton backend uses. For a given call, the requests it sends are
content-equivalent to what llmai and the provider SDKs send.

## Providers

`ProviderConfig` has one variant per llmai `*ClientConfig`:

| Variant | Provider | API |
| --- | --- | --- |
| `OpenAi` | OpenAI, and any OpenAI-compatible server (Ollama, custom) | Chat Completions or Responses (`ApiType`) |
| `Azure` | Azure OpenAI | Responses |
| `DeepSeek` | DeepSeek | Chat Completions, with the strict `/beta` tool mode |
| `OpenRouter`, `Cerebras`, `Fireworks`, `Together`, `LmStudio`, `LiteLlm` | OpenAI-compatible flavours | Chat Completions, with each provider's own quirks |
| `Anthropic` | Anthropic | Messages API |
| `Google`, `Vertex` | Gemini Developer API and Vertex AI | `generateContent`; Vertex authenticates with an API key or ADC (service account JWT, authorized user, metadata server) |
| `Bedrock` | AWS Bedrock | Converse / ConverseStream; Bearer API key or a hand-rolled SigV4 (static keys or a named profile) |
| `ChatGpt` | ChatGPT subscription (Codex) | Responses over the ChatGPT backend |

For `ChatGpt`, the access token, account id and per-model catalog overrides
are plain inputs. Refreshing credentials is the caller's job.

## API

```rust
use presenton_llm::{Client, GenerateRequest, GenerationDefaults, Message, ProviderConfig};

let transport = presenton_llm::client::reqwest_transport(reqwest::Client::new(), None);
let client = Client::new(ProviderConfig::openai("sk-...", None), GenerationDefaults::default(), transport)?;

let mut req = GenerateRequest::new("gpt-4.1", vec![Message::system("Be brief."), Message::user("Hi")]);
let response = client.generate(&req).await?;      // Response { content, thinking, tool_calls, usage, ... }
let mut events = client.stream(req.clone());        // Stream<Item = Result<StreamEvent>>
```

### `Client`

| Method | llmai equivalent |
| --- | --- |
| `generate(&GenerateRequest)` | `generate(stream=False)`; returns a `Response` |
| `stream(GenerateRequest)` | `generate(stream=True)`; yields `StreamEvent` items: content, thinking, tool argument chunks, span markers, then one `Completion(Response)` |
| `prepare_generation`, `model_capabilities`, `supports_thinking`, `supports_tool_call` | the same names |
| `list_available_models()` | live model listing |
| `provider_name()`, `generation_defaults()`, `session_id()` | |

### `GenerateRequest`

Fields mirror the `generate` keyword arguments:

- `messages`
- `tools`: `LlmTool`, a function tool with a JSON schema
- `tool_choice`
- `response_format`: a `ResponseFormat::JsonSchema` with `strict`, `JsonObject` or `Text`
- `max_tokens` / `max_output_tokens`, `profile`
- `reasoning`: a `ReasoningConfig` (enabled, effort, budget, trace, history)
- `reasoning_effort`, `temperature`, `extra_body`

`Message` covers system, user (text or `ContentPart`s with images),
assistant (content, opaque reasoning items, tool calls) and tool responses.

### Generation policy

- `GenerationDefaults`: a profile (`fast`, `balanced`, `deep`, `model_max`),
  an output-token cap, reasoning defaults, the validation mode and
  capability overrides.
- `generation::prepare_generation` resolves the output limit and the
  reasoning controls against `ModelCapabilities`.
- `generation::get_model_capabilities` builds those capabilities from the
  bundled catalog (`models`, a subset of models.dev gzipped into the binary)
  plus any overrides.

### Errors

Every failure is an `LlmError`:

- `kind`: the llmai class. One of `Llm`, `Configuration`, `Authentication`,
  `RateLimit`, `Connection` or `Tool`.
- `status_code`: an HTTP-like status.
- `message`: safe to show to users.
- `cause`: the transport failure. One of timeout, connect, DNS, TLS,
  decode or status.
- `detection_text`: the raw provider payload, kept so callers can classify
  the error the way Presenton's `normalize_provider_error` does. It is never
  meant for display.

### Transport

All HTTP goes through `http::Transport`.

- `client::reqwest_transport(client, rewrite)` is the production transport.
  The optional `rewrite` hook maps every outgoing URL; the server passes
  `outbound::url`.
- `http::MockTransport` replays canned responses and records what was sent.
  The tests use it.
- Retries follow each SDK's policy: OpenAI/Anthropic retry twice with
  backoff, botocore uses its legacy mode, Google does not retry.

## Tests

`tests/fixtures.rs` replays fixtures captured from the Python llmai package
(`tools/llm/capture_fixtures.py`). For each case it checks:

- the exact request: method, URL, headers and JSON body;
- the parsed response, both streaming and non-streaming;
- the mapped error, for error cases.

The unit tests cover:

- the SigV4 signatures, checked against botocore;
- SSE decoding;
- the schema transforms;
- catalog lookups;
- the Python-compatible JSON output;
- the generation defaults.

The Bedrock event-stream framing is exercised by the streaming fixtures.
