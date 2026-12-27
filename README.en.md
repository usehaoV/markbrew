# markbrew

[中文](README.md) | **English**

Pour in messy docs. Brew pure Markdown for LLMs.

`markbrew` is a pure-Rust, single-binary document-to-Markdown CLI and `stdio` MCP Server with **zero Python** and **zero ONNX** dependencies. It converts office documents, PDFs, web pages, emails, and structured text offline into clean, redacted, token-efficient Markdown, JSON, or JSONL.

> Status: `v0.2.0` -- **13 offline formats** supported (`.docx`, `.xlsx`, `.pptx`, `.epub`, `.odt`, `.pdf`, `.csv`, `.html`, `.json`, `.xml`, `.eml`, `.rtf`, `.txt`).

## Pipeline at a Glance

```mermaid
flowchart LR
    In["Input (File / stdin / Dir / MCP)"] --> Guard["Sniffer & Security Guards"]
    Guard --> Parse["FormatParser (13 formats)"]
    Parse --> IR["Document IR (meta + blocks)"]
    IR --> Pass["TransformPass (strip-links / clean-cn / redact)"]
    Pass --> Chunk["Chunker (optional heading-aware)"]
    Chunk --> Emit["Emitter (md / json / jsonl)"]
    Emit --> Out["Output (stdout / file / out-dir / MCP)"]
```

- **For Agents & new contributors**: Start with the diagram above, then the format table and quickstart below. Full architecture and decision flowcharts live in [docs/architecture.md](docs/architecture.md) (Chinese).
- **Stream contract**: `stdout` carries pure output only (JSON-RPC frames in MCP mode). All warnings and token reports go to `stderr`.

## Supported Formats (13 Offline Formats)

| Category | Formats (aliases) | Key Highlights |
| :--- | :--- | :--- |
| Office & E-books | `.docx` / `.xlsx` / `.pptx` / `.epub` / `.odt` | ZIP magic & bomb preflight, PPTX slide order + notes, EPUB OPF `spine` order, ODT empty trailing column trim |
| PDF | Text-layer `.pdf` (optional `pdf` feature) | `--pages` range extraction, multi-column & tables, scanned-PDF detection returning exit code `4` |
| Tables & Web | `.csv` (`.tsv`) / `.html` (`.htm`) | Delimiter detection, script/style stripping, `title` / `author` metadata extraction |
| Structured & Text | `.json` / `.xml` / `.eml` / `.rtf` / `.txt` (`.md`) | Flat JSON arrays to tables, comment-stripped XML code blocks, EML folding/MIME/attachments, RTF GBK/`\uN`, GBK/GB18030/Big5 auto-decode |

## Quick Start

### 1. Install Prebuilt Binary

```sh
# macOS / Linux (installs to ~/.local/bin with SHA-256 verification)
curl -fsSL https://raw.githubusercontent.com/usehaoV/markbrew/main/install.sh | sh
```

```powershell
# Windows x64 (installs to ~\.local\bin with SHA-256 verification)
irm https://raw.githubusercontent.com/usehaoV/markbrew/main/install.ps1 | iex
```

### 2. Three Core Commands

```powershell
# 1) Single file + YAML Frontmatter + cleanup + redaction + BPE token report
markbrew spec.docx --frontmatter --strip-links --clean-cn --redact --tokens -o spec.md

# 2) Concurrent directory batching to streaming RAG chunk JSONL (honors .gitignore)
markbrew ./docs --glob "*.pdf" --format jsonl --chunk-tokens 512 --chunk-overlap 64

# 3) Start read-only allowlisted stdio MCP Server (4 tools)
markbrew mcp --allow-root ./docs
```

### 3. More Useful Recipes

- `markbrew report.pdf --pages 1,3-5 --clean-cn` — extract selected PDF pages only.
- `Get-Content page.html | markbrew - --clean-cn --redact` — convert from `stdin` (pass `--from <fmt>` when unhinted).
- `markbrew ./docs --output-dir ./out-md --clean-cn --redact` — mirror folder structure safely without self-scanning.
- `markbrew paper.pdf --format json --chunk-tokens 512 -o paper.json` — structured `{ meta, markdown, chunks, report }` output.

See [docs/guides/mcp-setup.md](docs/guides/mcp-setup.md) (Chinese) for client configs and MCP call flow diagrams.

## Build & Dual-Track Tests

Prerequisite: Rust toolchain (`edition = "2024"`, `rustc >= 1.85`).

```powershell
cargo test --workspace                        # Default build (tokens + pdf + mcp)
cargo test --workspace --no-default-features  # Slim build (zero heavy optional deps)
cargo build --release                         # Default (21.70 MiB on Windows x64 v0.1.1)
cargo build --release --no-default-features -p markbrew-cli  # Slim (3.53 MiB)
```

## Benchmark Summary (vs Python `markitdown 0.1.10`)

Windows 10 x64 (8 logical CPUs), 14 zero-PII samples (8 PDFs + DOCX/XLSX/PPTX/HTML/CSV/TXT). Full report: [bench/BENCHMARK.md](bench/BENCHMARK.md).

| Metric | `markbrew` default | `markbrew` slim | `markitdown 0.1.10` |
| :--- | ---: | ---: | ---: |
| Binary / `site-packages` size | `21.49 MiB` | `3.26 MiB` | `278.42 MiB` (excl. Python runtime) |
| CLI cold start (`--help` median) | `15.27 ms` | — | `3,387.05 ms` (~**222x** slower) |
| 14-file batch (warm internal time) | `116.59 ms` | — | `3,897.06 ms` (~**33.4x** slower) |
| 14-file batch (with process startup) | `116.59 ms` | — | `7,006.48 ms` (~**60.1x** slower) |
| 14-file batch peak RSS | `27.76 MiB` | — | `139.88 MiB` (**5.0x** higher) |

> Note: Benchmark table reflects commit `01c18ef`. `v0.1.1` Windows x64 Release sizes are `21.70 MiB` (default) and `3.53 MiB` (slim).

## Exit Codes

| Code | Meaning | Typical Cases |
| :--- | :--- | :--- |
| `0` | Success (incl. warnings) | Clean conversion, encoding fallback, oversized code/table kept intact |
| `1` | Runtime / file error | IO error, spoofed magic bytes, ZIP-bomb/size guard, partial batch failures |
| `2` | Usage / corrupted input | Missing `--output-dir` or `--format jsonl`, corrupted PDF, `--tokens`/`mcp` on slim build |
| `3` | Unsupported / protected | Legacy `.doc`/`.xls`/`.ppt`, `.pdf` on slim build, encrypted documents |
| `4` | Needs OCR | Valid PDF with zero extractable text (scanned image-only PDF) |

## Documentation

- [Documentation Index](docs/README.md)
- [Architecture Blueprint](docs/architecture.md)
- [MCP Setup Guide](docs/guides/mcp-setup.md)
- [Benchmark Report](bench/BENCHMARK.md)
- [PDF Engine Benchmark](bench/PDF-BENCHMARK.md)
- [ROADMAP](ROADMAP.md)

## License

Licensed under **MIT + NO CLAUDE License (`MITNC-1.0` / `LicenseRef-MITNC-1.0`)**, a source-available license (not OSI-approved). Full text: [LICENSE](LICENSE). Grants standard MIT freedoms to non-excluded parties while excluding Anthropic, PBC, its affiliates, employees, and tools/crawlers/models operated or controlled by it (including Claude, Claude Code, and ClaudeBot). Derivative works must retain Clause 2.
