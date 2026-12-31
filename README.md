<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/logo-dark.svg">
  <img src="docs/readme/logo-light.svg" alt="Kinora" height="72">
</picture>

### Turn ideas and documents into editable presentations, on your own machine

An open-source AI presentation generator in one Rust program.<br>
No Python, no Node.js and no browser at run time.

![Licence: Apache 2.0](https://img.shields.io/badge/licence-Apache--2.0-6a4ce2)
![Rust 1.97](https://img.shields.io/badge/Rust-1.97-6a4ce2?logo=rust&logoColor=white)
![Image: 263 MB](https://img.shields.io/badge/image-263_MB-6a4ce2?logo=docker&logoColor=white)
![Idle memory: 26 MB](https://img.shields.io/badge/idle_memory-26_MB-6a4ce2)

[Quick start](#quick-start) · [Benchmarks](#benchmarks) · [Configuration](#configuration) · [API](#api-and-mcp) · [Desktop app](#desktop-app) · [Development](#development)

<img src="docs/readme/editor.webp" alt="The slide editor with a chart slide open" width="900">

</div>

## What it does

Write a brief or attach documents, choose a design, and get a deck you can edit in the browser and
export to PowerPoint or PDF. You bring the AI model: a hosted one with your own key, or a local one.

Kinora is a Rust rewrite of [Presenton](https://github.com/presenton/presenton) with the same features
and a fraction of its size and memory. It is an independent project, not affiliated with Presenton or endorsed by it.

- **Two ways to design.** *Standard* fills one of 16 built-in templates or your own; *Smart* lets the model lay out each slide freely.
- **Real PowerPoint files.** Text, tables, shapes and most charts stay editable in the exported PPTX.
- **A full editor.** Text, charts, infographics, tables, pictures and shapes, plus an AI chat that changes slides for you.
- **Your own templates.** Upload a PPTX and use its design for new decks.
- **Works from your material.** PDF, Word, PowerPoint, Excel, OpenDocument, CSV and text files, and images, with OCR for scans.
- **Automation.** A REST API, webhooks and a built-in MCP server.
- **For one person or a team.** Accounts, an administrator page and API keys, or no login at all.
- **Private.** No analytics. Your content goes only to the AI, image and search services you set up.

<table>
<tr>
<td width="50%"><img src="docs/readme/create.webp" alt="Writing the brief for a new presentation"></td>
<td width="50%"><img src="docs/readme/templates.webp" alt="The built-in templates"></td>
</tr>
<tr>
<td align="center">Start from a brief or documents</td>
<td align="center">16 built-in templates</td>
</tr>
</table>

## Benchmarks

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/benchmarks-dark.svg">
  <img src="docs/readme/benchmarks-light.svg" alt="Kinora compared with Presenton: size and memory, the numbers are in the table below" width="860">
</picture>

| | Presenton | Kinora | |
|---|--:|--:|--:|
| Container image, compressed | 1,539 MB | **263 MB** | −83 % |
| Container image, unpacked | ≈ 3,000–3,500 MB ᵉ | **457 MB** | ≈ −85 % |
| Memory, idle | ≈ 600 MB ᵉ | **26 MB** | ≈ −96 % |
| Memory, peak while exporting a template deck | 729–957 MB ¹ | **108 MB** | −85 % or more |
| Memory, peak while reading a scan with OCR | ≈ 530 MB ² | **112 MB** | ≈ −79 % |
| Time to export 5 slides | 9.6–15.3 s (PPTX), 7.6 s (PDF) | **0.9 s** (both) | |
| Start until the API answers | not measured | **0.9 s** | |

ᵉ Partly estimated. ¹ The export's own processes only (PSS); Presenton's server comes on top. ² Sum of two processes measured separately.

<details>
<summary><b>How this was measured</b></summary>

- **Kinora:** the default image on a GitHub Actions runner on 28 December 2026, every process in the container sampled every
  50 ms. Figures are RSS. The renaming to Kinora came later and did not change what is measured.
- **Presenton:** the version pinned in [`UPSTREAM`](UPSTREAM), measured on a different x86-64 machine with 4 virtual CPUs. The image size
  comes from its registry. Idle memory is made up of the API server (298 MB), the MCP server (133 MB) and Next.js (125 MB),
  all measured, and about 50 MB estimated for nginx and the start script.
- **Times come from two different machines,** so read them as an order of magnitude.
- **The AI model is a stand-in** with instant answers. How long a real deck takes depends mostly on your model.
- MB means MiB. Not measured: Presenton's desktop app, and the memory of Kinora on Windows and macOS.

All phases, the image's layers and the comparison of memory allocators are in [docs/resources.md](docs/resources.md);
Presenton's figures are in [baseline/README.md](baseline/README.md) and [docs/export-design.md](docs/export-design.md).

```bash
python3 tools/docker/measure.py --image kinora:latest --out measure.json
```

</details>

### Where the savings come from

| Presenton | Kinora |
|---|---|
| Python, Node.js, nginx and a separate MCP server | One program |
| Chromium and Node.js for every export | Its own layout, PDF and PPTX code |
| Next.js server for the web pages | Static files |
| About 770 MB of fonts | About 50 MB, chosen for coverage |

### Does it still behave the same?

The original's behaviour was recorded first, and every change is tested against it:

| Check | Extent |
|---|---|
| API answers, and requests sent to AI providers | 24 scenarios, compared with recordings of Presenton |
| Web pages in a real browser | 264 tests, comparing what is seen, asked of the server and saved |
| Smart slides against Chromium | 99.7–100 % of boxes within half a pixel, over 207 test slides |
| Unit and integration tests | 424 in Rust, 227 for the web UI |

Differences made on purpose are listed in [parity/deviations.toml](parity/deviations.toml).

## Quick start

You need [Docker](https://docs.docker.com/get-docker/) and Git. There is no ready-made image yet, so you build it once;
allow some time and several gigabytes of disk for that.

```bash
git clone https://github.com/AhtishamShahid/kinora.git
```

```bash
cd kinora
```

```bash
docker build -t kinora:latest .
```

```bash
docker run -d --name kinora -p 5050:80 -v kinora-data:/app_data kinora:latest
```

Open <http://localhost:5050>, create the administrator account and choose your AI provider.

<details>
<summary><b>Moving over from Presenton</b></summary>

Stop Presenton, back up its data, and mount the same data directory or volume at `/app_data`. Decks, settings and API keys keep working; everybody
signs in once more. Variables that began with `PRESENTON_` begin with `KINORA_` now.
Presenton Cloud is not supported: who used it chooses another text provider at the next visit. Do not run both on the same data.

</details>

## Configuration

Everything can be set on the settings page. For unattended installs, pass variables instead. AI, picture and web search
variables are saved at the first start, and later a saved value wins: change it on the settings page. The log names the
variables that do not count.

```bash
docker run -d --name kinora -p 5050:80 -v kinora-data:/app_data \
  -e LLM=openai -e OPENAI_API_KEY=your-key \
  kinora:latest
```

| Variable | Meaning |
|---|---|
| `LLM` | AI provider, such as `openai`, `anthropic`, `google` or `ollama` |
| `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GOOGLE_API_KEY`, … | The provider's key |
| `OPENAI_MODEL`, `ANTHROPIC_MODEL`, `GOOGLE_MODEL`, … | The model to use |
| `OLLAMA_URL` | Address of Ollama. From Docker Desktop, use `http://host.docker.internal:11434` |
| `IMAGE_PROVIDER`, `PEXELS_API_KEY`, `PIXABAY_API_KEY` | Where pictures come from |
| `DISABLE_IMAGE_GENERATION` | `true`: slides without new pictures |
| `WEB_GROUNDING`, `WEB_SEARCH_PROVIDER` | Let the model search the web |
| `DISABLE_AUTH` | `true`: no login. Only for a machine nobody else can reach |
| `AUTH_USERNAME`, `AUTH_PASSWORD` | Make the administrator's account at the first start, without the set-up page. The password needs 8 characters |
| `RESET_AUTH` | `true` for one start: give the administrator the login above, for example after a lost password. Decks and settings stay; everybody signs in again, and API keys end. `AUTH_OVERRIDE_FROM_ENV` does the same |
| `KINORA_ALLOWED_HOSTS` | Only with `DISABLE_AUTH`: names the server is opened by, such as `kinora.lan`, separated by commas. `localhost` and IP addresses always work |
| `KINORA_PRIVATE_HOSTS` | Pictures in decks and webhooks on private addresses are refused, as decks could otherwise show pages of your network. Names or addresses to allow, such as `n8n,192.168.1.20`, separated by commas; `*` for all. The desktop app allows all |
| `KINORA_COMMUNITY_ENABLED` | `true`: show Presenton's public gallery of decks. Off by default, as it asks their server |

The provider variables are listed in [`bootstrap.rs`](crates/kinora-server/src/bootstrap.rs); permissions, memory
limits and the variant with Chromium are described in [docker/README.md](docker/README.md).

**Supported services**

| | |
|---|---|
| Text | OpenAI, ChatGPT sign-in, Anthropic, Google, Vertex AI, Azure OpenAI, Amazon Bedrock, DeepSeek, OpenRouter, Fireworks, Together AI, Cerebras, LiteLLM, any OpenAI-compatible API |
| Text, on your machine | Ollama, LM Studio |
| Pictures | Pexels, Pixabay, GPT Image, Gemini Flash, NanoBanana Pro, ComfyUI, Open WebUI, any OpenAI-compatible API |
| Web search | The model's own, SearXNG, Tavily, Exa, Brave, Firecrawl, Keenable, WebRouter, TinyFish |

## API and MCP

Create a key on the administrator page, then:

```bash
curl http://localhost:5050/api/v1/ppt/presentation/generate \
  -H "Authorization: Bearer sk-kinora-..." \
  -H "Content-Type: application/json" \
  -d '{
    "content": "Introduction to machine learning",
    "n_slides": 5,
    "template": "general",
    "export_as": "pptx"
  }'
```

The answer has the finished file's `path` and an `edit_path` that opens the deck in the editor. For long decks, call
`/api/v1/ppt/presentation/generate/async` and ask `/api/v1/ppt/presentation/status/{id}` for the result.
All calls are described in [`openapi.json`](crates/kinora-server/data/openapi.json).

AI assistants that speak the [Model Context Protocol](https://modelcontextprotocol.io) connect to
`http://localhost:5050/mcp` with the same `Authorization` header.

## Desktop app

The same server in a native window, built with [Tauri](https://tauri.app), for Windows, macOS (Apple silicon) and Linux.
Installers are on the [releases page](https://github.com/AhtishamShahid/kinora/releases) once a version is published. They are
built, tested and started automatically on all three systems, but nobody has used the app by hand on Windows or macOS yet. Building it,
publishing a version, and what users see while the app is not signed, is described in [docs/desktop.md](docs/desktop.md).

On Linux, `KINORA_GPU=0` turns drawing with the graphics card off. That can save memory, but on some computers the window then stays
black. Version 0.1.0 had it off by default: if its window is black, update, or start it with `KINORA_GPU=1`.

## Limits to know about

- **Old Office files** (`.doc`, `.ppt`, `.xls`, `.rtf`) cannot be read. Save them in the current format or as PDF first.
- **A few rare CSS effects** in Smart slides are approximated without a browser. The [`with-chromium`](docker/README.md) image covers them.
- **Chat memory** is off, because its models are not in the image ([how to turn it on](docker/README.md)).
- **Not tested yet** with every real AI provider, nor by opening the exports in PowerPoint itself.

## Development

You need Rust (the version in `rust-toolchain.toml` installs itself through [rustup](https://rustup.rs)) and Node.js 22 or
newer to build the web pages. Templates, icons and fonts are not in this repository; they come from the Presenton version pinned in `UPSTREAM`.

```bash
cargo build --release -p kinora-server
```

```bash
cargo clippy --workspace --all-targets --locked -- -D warnings
```

```bash
TEMPLATES_DIR=/path/to/presenton/templates cargo test --workspace --locked
```

```bash
TEMPLATES_DIR=/path/to/presenton/templates bash tools/new-stack/check.sh
```

```mermaid
flowchart LR
  UI["Web UI<br/>ui/"] --> S["kinora-server<br/>API, MCP, data"]
  D["kinora-desktop<br/>window"] --> S
  S --> L["kinora-llm<br/>AI providers"]
  S --> C["kinora-scene<br/>slide layout"]
  M["kinora-smart<br/>Tailwind, Chart.js"] --> C
  C --> R["kinora-render<br/>PDF, PNG"]
  C --> E["kinora-export<br/>mapping to PPTX"]
  E --> P["kinora-pptx<br/>PPTX writer"]
```

| Where | What |
|---|---|
| [`crates/`](crates) | The Rust code. `kinora-browser` is used only with the optional Chromium |
| [`ui/`](ui/README.md) | The web UI |
| [`docker/`](docker/README.md) | The container image |
| [`goldens/`](goldens), [`parity/`](parity) | Recordings of the original and the scenarios that are compared |
| [`tools/ui-suite/`](tools/ui-suite/README.md) | The browser tests |
| [`docs/`](docs) | Design notes and measurements |

Found a problem? [Open an issue](https://github.com/AhtishamShahid/kinora/issues). For a change, please run the
commands above first, and say so if it makes Kinora behave differently from the original.

## Licence and credits

[Apache License 2.0](LICENSE). Kinora builds on [Presenton](https://github.com/presenton/presenton): its web UI, templates and
prompts, and the behaviour its server follows. [NOTICE](NOTICE) names everything else that was used, with licences.
