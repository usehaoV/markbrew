# markbrew

[中文](README.md) | **English**

Pour in messy docs. Brew pure Markdown for LLMs.

`markbrew` is a pure-Rust, single-binary document-to-Markdown CLI and `stdio` MCP Server with **zero Python** and **zero ONNX** dependencies. It converts office documents, PDFs, web pages, emails, and structured text offline into clean, redacted, token-efficient Markdown, JSON, or JSONL.

> **Value Anchor (`v0.1.0`, 14 small samples vs `markitdown 0.1.10`)**: **60.1×** faster batch wall clock incl. startup (**33.4×** warm) | **5.0×** lower peak RSS | Zero Python / zero ONNX single offline binary.

> Status: `v0.10.0` -- **17 offline formats** supported (`.docx`, `.xlsx`, `.pptx`, `.epub`, `.odt`, `.pdf`, `.csv`, `.html`, `.json`, `.xml`, `.eml`, `.rtf`, `.ipynb`, `.yaml`, `.toml`, `.log`, `.txt`), with Human-View hidden-content isolation, DOCX / PPTX OMML-to-LaTeX math, DOCX footnotes/endnotes/comments, and oversized table row splitting with repeated headers enabled by default, opt-in `--chunk-context` breadcrumbs + `--chunk-parent-tokens` parent-child chunking + JSONL navigation metadata (`schema_version = 1`), and optional default-off `--features ocr` external OCR routing (`mineru` output is lightly normalized by default).

## Pipeline at a Glance

```mermaid
flowchart LR
    In["Input (File / stdin / Dir / MCP)"] --> Guard["Sniffer & Security Guards"]
    Guard --> Parse["FormatParser (17 formats)"]
    Parse --> IR["Document IR (meta + blocks)"]
    IR --> Pass["TransformPass (strip-links / clean-cn / redact)"]
    Pass --> Chunk["Chunker (optional heading-aware)"]
    Chunk --> Emit["Emitter (md / json / jsonl)"]
    Emit --> Out["Output (stdout / file / out-dir / MCP)"]
```

- **For Agents & new contributors**: Start with the diagram above, then the format table and quickstart below. Full architecture and decision flowcharts live in [docs/architecture.md](docs/architecture.md) (Chinese).
- **Stream contract**: `stdout` carries pure output only (JSON-RPC frames in MCP mode). All warnings and token reports go to `stderr`.
- **Optional external OCR routing (default-off)**: Default builds stay 100% offline with zero bundled OCR models. Compiling with `--features ocr` enables per-page external OCR routing (`openai-compat` / `mineru` / `cmd`) for CLI single-file and `stdin` modes only; `markbrew mcp` never exposes or invokes external OCR.

## Supported Formats (17 Offline Formats)

| Category | Formats (aliases) | Key Highlights |
| :--- | :--- | :--- |
| Office & E-books | `.docx` / `.xlsx` / `.pptx` / `.epub` / `.odt` | ZIP magic & bomb preflight, DOCX / PPTX OMML-to-LaTeX math (`$...$`/`$$...$$`), DOCX footnotes/endnotes/comments, PPTX slide order + notes, EPUB OPF `spine` order, ODT empty trailing column trim |
| PDF | Text-layer `.pdf` (optional `pdf` feature) | `--pages` range extraction, multi-column & tables, scanned-PDF detection returning exit code `4` |
| Tables & Web | `.csv` (`.tsv`) / `.html` (`.htm`) | Delimiter detection, script/style stripping, `title` / `author` metadata extraction |
| Structured & Text | `.json` / `.xml` / `.eml` / `.rtf` / `.ipynb` / `.yaml` (`.yml`) / `.toml` / `.log` / `.txt` (`.md`) | Flat JSON arrays to tables, comment-stripped XML code blocks, EML folding/MIME/attachments, RTF GBK/`\uN`, IPYNB balanced outputs skipping base64 images, faithful YAML/TOML fences, ANSI-stripped deduplicated logs, GBK/GB18030/Big5 auto-decode |

## Recent Releases: Value at a Glance (`v0.6.0`--`v0.10.0`)

| Version | Pain Point Solved | Direct Gain / Value |
| :--- | :--- | :--- |
| `v0.10.0` | Oversized tables blew budgets, missing parent-child recall, list/quote/offset bugs | Default row-wise table splitting with repeated headers; opt-in `--chunk-parent-tokens` / `chunk_parent_tokens` (`schema_version = 1` compatible); honest `None` offsets on mismatch, preserved list/quote newlines, clean Chinese overlap |
| `v0.9.0` | Context-blind RAG chunks and fragile offset tracking | Optional `--chunk-context` breadcrumb headers with recomputed tokens; optional JSONL neighbor IDs and char spans (`schema_version = 1`) |
| `v0.8.0` | HTML tables in MinerU output & dropped DOCX notes | Default light GFM normalization for MinerU v4 output; recovers DOCX footnotes, endnotes, and comments under Human-View guards |
| `v0.7.0` | Scanned PDFs blocked without risking silent network calls | Opt-in `--features ocr` routing (3 providers, caching, `--ocr-dry-run`); default binaries stay offline and MCP stays isolated |
| `v0.6.0` | Dev notebooks/configs/logs needed ad-hoc cleanup scripts | Offline formats expanded `13 -> 17` (`.ipynb`/`.yaml`/`.toml`/`.log`); macOS Release CI cut `35m -> 10m 36s` (~**3.3×** faster) |

## Which Edition: Default vs Slim

If unsure, **pick the default build**. Choose the slim build only when binary size matters most and you do not need PDF parsing, exact BPE metering, or MCP.

| Feature | Default (`default`) | Slim (`slim` / `--no-default-features`) |
| :--- | :--- | :--- |
| Cargo features enabled | `tokens` + `pdf` + `mcp` | None |
| Windows x64 binary (`v0.9.0`) | `22.62 MiB` | `4.44 MiB` |
| Formats | 17 (incl. text-layer `.pdf`) | 16 (no `.pdf`; PDF exits with code `3`) |
| Transform passes (strip-links / clean-cn / redact / frontmatter) | All included | All included |
| `--preset` / `inspect` / `completions` | All included | All included (`inspect` on PDF exits `0` with `feature_enabled: false`) |
| `--chunk-tokens` semantic chunking | Exact BPE counts | Deterministic estimate (1 CJK char ≈ 1 tok, 4 non-CJK chars ≈ 1 tok) |
| `--tokens` exact BPE & cost estimates | `o200k_base` / `cl100k_base` | Disabled (exits `2`; `inspect --deep` omits `tokens`) |
| `markbrew mcp` stdio MCP Server | Included (4 read-only tools) | Disabled (exits `2`) |
| Best for | Daily desktop use, Agent / MCP integration, PDF & RAG pipelines | Containers / CI / constrained hosts, lightweight Office/HTML/text batching |

## Quick Start

### 1. Install Prebuilt Binary

```sh
# macOS / Linux (installs default build to ~/.local/bin with SHA-256 verification)
curl -fsSL https://raw.githubusercontent.com/usehaoV/markbrew/main/install.sh | sh

# Install slim build instead:
curl -fsSL https://raw.githubusercontent.com/usehaoV/markbrew/main/install.sh | MARKBREW_VARIANT=slim sh
```

```powershell
# Windows x64 (installs default build to ~\.local\bin with SHA-256 verification)
irm https://raw.githubusercontent.com/usehaoV/markbrew/main/install.ps1 | iex

# Install slim build instead:
$env:MARKBREW_VARIANT = 'slim'; irm https://raw.githubusercontent.com/usehaoV/markbrew/main/install.ps1 | iex
```

> Windows hot-swap upgrade: If a running MCP client locks `markbrew.exe`, `install.ps1` automatically renames the old binary to `markbrew.old.<timestamp>.bak` and replaces it in place without interrupting the active session. Unlocked `.bak` files are cleaned up silently on the next install after clients restart.

Beyond prebuilt release archives, two ecosystem channels are provided starting with `v0.5.0`:

```sh
# crates.io (requires Rust >= 1.92; add --no-default-features for the slim build)
cargo install markbrew
```

- **Official MCP Registry**: Listed as `io.github.usehaoV/markbrew` (`stdio` transport, linking platform `.mcpb` bundles with SHA-256 checksums).

### 2. Three Core Commands

```powershell
# 1) Single file using a preset (llm / rag / safe) + optional extra flags
markbrew spec.docx --preset safe --frontmatter --tokens -o spec.md

# 2) Concurrent directory batching to streaming RAG chunk JSONL (honors .gitignore; add --chunk-context / --chunk-parent-tokens)
markbrew ./docs --glob "*.pdf" --format jsonl --chunk-tokens 512 --chunk-overlap 64 --chunk-context

# 3) Start read-only allowlisted stdio MCP Server (4 tools)
markbrew mcp --allow-root ./docs
```

### 3. More Useful Recipes & Subcommands

- `markbrew spec.docx --preset llm` / `--preset rag` / `--preset safe` — `llm` (strip-links + clean-cn), `rag` (`llm` + frontmatter + `512/64` chunking), `safe` (`llm` + redaction). Flags compose additively; overriding `--chunk-tokens` skips the preset `64` overlap unless `--chunk-overlap` is passed explicitly. Adding `--chunk-context` (with `--chunk-tokens` or `--preset rag`) prepends the fixed Chinese prefix `[上下文：H1 > H2]` post-chunking when `heading_path` is non-empty and recomputes `token_count` (final `token_count` may exceed `--chunk-tokens`); adding `--chunk-parent-tokens` (strictly greater than `--chunk-tokens`) enables nested parent-child chunking, while oversized tables split across chunks by row with repeated headers by default; `--format jsonl` (`schema_version = 1`) emits optional `prev_chunk_id`, `next_chunk_id`, `char_start`, `char_end`, plus `chunk_level` / `parent_chunk_id` with same-level sibling links in parent-child mode.
- `markbrew spec.docx --hidden-policy isolate --fail-on-hidden` — default policy is `isolate` (isolates spec-defined hidden content; keeps heuristic suspects with warnings). Supports `strict` and `keep`; `--fail-on-hidden` exits `5`; `--show-hidden` adds previews to JSON output only (always redacted when `--redact` is on); `--exclude-notes` warns without recording hidden findings.
- `markbrew inspect report.pdf --security` — scans hidden content (combines with `--show-hidden`, `--redact`, and `--fail-on-hidden`, which still emits full JSON/text before exiting `5`).
- `markbrew mcp --allow-root ./docs` — MCP refuses caller downgrades to `hidden_policy="keep"` by default; pass `--allow-hidden-keep` explicitly if needed.
- `markbrew inspect report.pdf` — offline preflight (format, size, `sha256`, ZIP safety counts, PDF page count & text-layer sampling). Add `--deep` for full parse & outline (`--redact` reports counts only, never raw text) and `--format json` for scripts. Always exits `0` when inspection completes.
- `markbrew completions bash` — generate shell completion scripts (`bash`, `elvish`, `fish`, `powershell`, `zsh`). One-line setup: `powershell | Out-String | Invoke-Expression`, `zsh > "${fpath[1]}/_markbrew"`, `bash > ~/.local/share/bash-completion/completions/markbrew`, `fish > ~/.config/fish/completions/markbrew.fish`.
- `markbrew ./docs --output-dir ./out-md --dry-run` — preview planned batch conversions without creating `--output-dir` or writing files.
- `markbrew report.pdf --pages 1,3-5 --clean-cn` — extract selected PDF pages only.
- `Get-Content page.html | markbrew - --clean-cn --redact` — convert from `stdin` (pass `--from <fmt>` when unhinted).
- `markbrew ./docs --output-dir ./out-md --clean-cn --redact` — mirror folder structure safely without self-scanning.
- `markbrew paper.pdf --format json --chunk-tokens 512 -o paper.json` — structured `{ meta, markdown, chunks, report }` output.

See [docs/guides/mcp-setup.md](docs/guides/mcp-setup.md) (Chinese) for client configs and MCP call flow diagrams.

### 4. Optional External OCR Routing (`--features ocr`, Default-Off)

Default releases stay fully offline without the `ocr` feature. Enable it from source when you need scanned-PDF OCR routing (`cargo build --release --features ocr -p markbrew`).

- **Top 3 providers**: `openai-compat` (any `/chat/completions`-compatible VLM endpoint; defaults to `OPENAI_API_KEY`), `mineru` (MinerU v4 async batch API; defaults to `https://mineru.net/api/v4`, `vlm`, `MINERU_API_KEY`; lightly normalizes HTML `<table>` and escaped `\- ` lists by default since `v0.8.0`), and `cmd` (shell-free local subprocess supporting `{input}`, `{page}`, `{mime}` placeholders and `MARKBREW_OCR_*` env vars).
- **Cost & security defaults**: Only pages with `< --ocr-min-chars` (default `30`) non-whitespace chars **and** an embedded image object trigger OCR; default `--ocr-max-pages 20`, concurrency `2`, and zero-request `--ocr-dry-run` cost/size estimation. Results are cached under the OS user cache dir keyed by `sha256(pdf) + page + provider + model` (`--ocr-cache-dir` / `--no-ocr-cache`). Redirects are disabled, public plaintext `http://` URLs are rejected (only `https://` and loopback/private/link-local hosts allowed), and any page error fails fast.
- **Scope boundary**: CLI single-file and `stdin` modes only (directory batching is not yet supported). Markdown output stays comment-free; OCR page numbers are recorded in `meta.ocr_pages` and `warnings`. `markbrew mcp` neither exposes nor invokes external OCR.

```powershell
# 1) Estimate scanned pages and image bytes with zero network requests
markbrew scan.pdf --ocr-dry-run

# 2) OpenAI-compatible VLM (e.g., local Ollama or compatible gateway)
markbrew scan.pdf --ocr-provider openai-compat --ocr-base-url http://localhost:11434/v1 --ocr-model qwen2.5vl:7b

# 3) MinerU v4 API (reads MINERU_API_KEY by default)
markbrew scan.pdf --ocr-provider mineru -o scan.md

# 4) Shell-free local CLI hook (example: tesseract)
markbrew scan.pdf --ocr-provider cmd --ocr-cmd tesseract --ocr-cmd-arg "{input}" --ocr-cmd-arg stdout --ocr-cmd-arg -l --ocr-cmd-arg chi_sim+eng
```

> Full setup guide (Zhipu `glm-4v-flash`, MinerU v4 JWT token note, local Tesseract / Ollama, live latency snapshot, and troubleshooting, in Chinese): [docs/guides/ocr-setup.md](docs/guides/ocr-setup.md).

## Build & Dual-Track Tests

Prerequisite: Rust toolchain (`edition = "2024"`, `rustc >= 1.92`).

```powershell
cargo test --workspace                        # Default build (tokens + pdf + mcp)
cargo test --workspace --no-default-features  # Slim build (zero heavy optional deps)
cargo build --release                         # Default (22.62 MiB on Windows x64 v0.9.0 CI release)
cargo build --release --no-default-features -p markbrew  # Slim (4.44 MiB)
cargo build --release --features ocr -p markbrew         # Default + optional external OCR routing
```

## Benchmark Summary (vs Python `markitdown 0.1.10`)

Windows 10 x64 (8 logical CPUs), 14 zero-PII samples (8 PDFs + DOCX/XLSX/PPTX/HTML/CSV/TXT). Full report: [bench/BENCHMARK.md](bench/BENCHMARK.md).

| Metric | `markbrew` default | `markitdown 0.1.10` |
| :--- | ---: | ---: |
| Binary / `site-packages` size | `21.49 MiB` (slim `3.26 MiB`) | `278.42 MiB` (excl. Python runtime) |
| CLI cold start (`--help` median) | `15.27 ms` | `3,387.05 ms` (~**222x** slower) |
| 14-file batch (warm internal time) | `116.59 ms` | `3,897.06 ms` (~**33.4x** slower) |
| 14-file batch (with process startup) | `116.59 ms` | `7,006.48 ms` (~**60.1x** slower) |
| 14-file batch peak RSS | `27.76 MiB` | `139.88 MiB` (**5.0x** higher) |

> Note: Benchmark table reflects commit `01c18ef`. `v0.9.0` CI Windows x64 Release sizes are `22.62 MiB` (default) and `4.44 MiB` (slim). Because the slim build excludes `.pdf`, it was not included in the 14-file PDF-inclusive timing and RSS runs above.

### Choosing by Scenario (vs Peer Tools)

Scope comparison only -- no fabricated competitor benchmarks (measured numbers above apply strictly to `markitdown 0.1.10`):

| Tool | Core Strength | Boundary / When to Combine |
| :--- | :--- | :--- |
| `markitdown` | Microsoft's flexible Python general-purpose converter ecosystem | Requires Python runtime; `markbrew` focuses on a zero-dependency single binary, faster/lighter batching, hidden-content guards, and native MCP |
| `MinerU` | Heavy-duty visual layout analysis and OCR for complex/scanned PDFs | Requires heavy models or cloud APIs; run `markbrew` for fast offline/MCP workflows and escalate scanned/complex PDFs via `--ocr-provider mineru` |
| `Docling` | Python/ML document understanding pipeline for enterprise document AI | Heavier deployment footprint; `markbrew` fits lightweight CLIs, CI batching, and local `stdio` MCP servers |
| `Pandoc` | Mature Haskell single-binary markup converter across publishing/typesetting formats | Also fast and zero-Python, but lacks native PDF/XLSX/PPTX input and focuses on format conversion; `markbrew` focuses on LLM/RAG ingestion, cleanup, redaction, chunking, hidden-content isolation, and MCP |

> **Combo workflow**: Use `markbrew` as the fast offline front door for text-layer docs, repos, and MCP tool calls. Because `markbrew`'s default text-layer `pdf_oxide` engine is not suited for complex multi-column slide cards or merged tables, escalate scanned or complex-layout PDFs per page via `--features ocr` + `--ocr-provider mineru` with automatic GFM normalization.

## Exit Codes

| Code | Meaning | Typical Cases |
| :--- | :--- | :--- |
| `0` | Success (incl. warnings) | Clean conversion, encoding fallback, oversized code/table kept intact |
| `1` | Runtime / file error | IO error, spoofed magic bytes, ZIP-bomb/size guard, partial batch failures |
| `2` | Usage / corrupted input | Missing `--output-dir` or `--format jsonl`, corrupted PDF, `--tokens`/`mcp` on slim build, `--ocr-provider`/`--ocr-dry-run` without `ocr` feature |
| `3` | Unsupported / protected | Legacy `.doc`/`.xls`/`.ppt`, `.pdf` on slim build, encrypted documents |
| `4` | Needs OCR | Valid PDF with zero extractable text (scanned image-only PDF without `--ocr-provider`) |
| `5` | Hidden content blocked | `--fail-on-hidden` triggered by hidden or suspect invisible content (also returned by batch without `--fail-fast` when all failures are hidden-content blocks) |

## Documentation

- [Documentation Index](docs/README.md)
- [Architecture Blueprint](docs/architecture.md)
- [MCP Setup Guide](docs/guides/mcp-setup.md)
- [Benchmark Report](bench/BENCHMARK.md)
- [PDF Engine Benchmark](bench/PDF-BENCHMARK.md)
- [ROADMAP](ROADMAP.md)

## License

Licensed under **MIT + No Training & No Crawling License (`MITNC-1.1` / `LicenseRef-MITNC-1.1`)**, a source-available license (not OSI-approved). Full text: [LICENSE](LICENSE). Grants standard MIT freedoms, expressly exempts `User Content` (input documents and converted outputs), expressly permits running the Work via any CLI, IDE, MCP host, or AI client (including Claude, Claude Code, Codex, Cursor, and Gemini CLI) and independent/open-community model evaluation benchmarks, while prohibiting automated crawling, training, fine-tuning, distilling, or replicating model capabilities using the Work itself (including an express EU Directive 2019/790 Art. 4(3) TDM opt-out).
