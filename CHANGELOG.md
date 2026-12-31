# Changes

One section per version of the desktop app; `release.yml` puts it into the release's description.

## 0.1.1

- Linux: the window no longer stays black on some computers with a real graphics card. Kinora now leaves it to the
  system whether pages are drawn with the graphics card, which can take more memory. Starting it with `KINORA_GPU=0`
  turns that off, as in 0.1.0. Thanks to [NIXKnight](https://github.com/NIXKnight) for finding and fixing it.

Nothing has changed for Windows and macOS.

## 0.1.0

The first version. Kinora makes presentations with AI on your own computer: a Rust rewrite of
[Presenton](https://github.com/presenton/presenton) that needs no Python, Node or Chromium.

- Standard decks from templates and freely designed Smart decks, from a prompt or from your documents
- 16 AI providers, among them Ollama and LM Studio on your own machine
- Editor with charts, infographics, tables, equations and a chat that changes slides
- Export to PowerPoint, with charts that stay editable, and to PDF

This is an early version. The automatic tests use a stand-in for the AI and pass on all three systems, but the
app has not been tried with every AI provider, and its exports have not been opened in PowerPoint itself.
