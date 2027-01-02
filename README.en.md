# markbrew

[中文](README.md) | **English**

Pour in messy docs. Brew pure Markdown for LLMs.

A pure-Rust, single-binary document-to-Markdown CLI and `stdio` MCP Server with **zero Python** and **zero ONNX** dependencies. Convert office docs, PDFs, web pages, emails, and structured text offline into clean, redacted, chunk-ready Markdown, JSON, or JSONL.

> **Why markbrew (`v0.11.1`)**: **17 offline formats** | **60.1×** faster batch wall clock & **5.0×** lower RSS vs `markitdown 0.1.10` (`v0.1.0`, 14 light samples) | Single binary (`22.68 MiB` default / `4.47 MiB` slim) | Default hidden-content isolation, DOCX tracked-changes markup, repeated-header table splitting, and RAG provenance chunking.

## Install

```sh
# macOS / Linux (installs to ~/.local/bin with SHA-256 verification)
curl -fsSL https://raw.githubusercontent.com/usehaoV/markbrew/main/install.sh | sh
```

```powershell
# Windows x64 (installs to ~\.local\bin with SHA-256 verification)
irm https://raw.githubusercontent.com/usehaoV/markbrew/main/install.ps1 | iex
```

Alternatives: pass `MARKBREW_VARIANT=slim` for the slim build (Windows: `$env:MARKBREW_VARIANT = 'slim'`); with Rust `>= 1.92`, run `cargo install markbrew` (add `--no-default-features` for slim); Official MCP Registry ID: `io.github.usehaoV/markbrew`. On Windows, `install.ps1` hot-swaps busy MCP binaries and cleans unlocked `.bak` files on the next run.

## Quick Start

```sh
# 1) Single file with preset purification (llm / rag / safe; add --frontmatter / --tokens / -o)
markbrew spec.docx --preset safe --tokens -o spec.md

# 2) Concurrent directory batching to streaming RAG chunk JSONL (breadcrumbs + parent-child)
markbrew ./docs --glob "*.pdf" --format jsonl --chunk-tokens 512 --chunk-parent-tokens 1536 --chunk-overlap 64 --chunk-context

# 3) Start a read-only, allowlisted stdio MCP Server (4 tools)
markbrew mcp --allow-root ./docs
```

> `stdout` carries pure output only (JSON-RPC frames in MCP mode). All warnings and token reports go to `stderr`.

### MCP Client Config (Claude Desktop / Cursor / VS Code)

```json
{
  "mcpServers": {
    "markbrew": {
      "command": "markbrew",
      "args": ["mcp", "--allow-root", "/path/to/docs"]
    }
  }
}
```

Exposes 4 read-only tools: `list_files`, `analyze_markdown`, `convert_file`, and `convert_text` (files outside `--allow-root` and symlinks escaping the root are rejected; `hidden_policy="keep"` is blocked unless `--allow-hidden-keep` is passed).

## Core Capabilities

### 17 Offline Formats

| Category | Formats (aliases) | Key Highlights |
| :--- | :--- | :--- |
| Office & E-books | `.docx` `.xlsx` `.pptx` `.epub` `.odt` | ZIP bomb guards, DOCX/PPTX OMML-to-LaTeX math, DOCX tracked changes (`--track-changes`), DOCX/ODT footnotes/endnotes/comments, PPTX notes, EPUB `spine` order |
| PDF | Text-layer `.pdf` (optional `pdf` feature) | `--pages` ranges, multi-column & tables, Latin ligature expansion, fast single-page text-layer sampling, scanned-PDF detection (exit `4`) |
| Tables & Web | `.csv` (`.tsv`) `.html` (`.htm`) | Delimiter detection, script/style stripping, `title` / `author` extraction, hidden-markup isolation |
| Structured & Text | `.json` `.xml` `.eml` `.rtf` `.ipynb` `.yaml` `.toml` `.log` `.txt` (`.md`) | Flat JSON arrays to tables, IPYNB skipping base64 images, ANSI-stripped deduplicated logs, GBK/Big5 auto-decode |

### Purification, Chunking & Safety

**Presets**: `--preset llm` (strip-links + CJK typography cleanup), `rag` (`llm` + frontmatter + `512/64` chunking), `safe` (`llm` + 6-category offline redaction). Passing `--chunk-tokens` explicitly skips the preset `64` overlap unless `--chunk-overlap` is set.

**RAG Chunking (`schema_version = 1` compatible)**: Oversized tables split across chunks by row with repeated headers by default; `--chunk-context` prepends the fixed prefix `[上下文：H1 > H2]` when `heading_path` is non-empty and pre-deducts header, pending-heading, and separator budgets before splitting; `--chunk-parent-tokens` (strictly greater than `--chunk-tokens`) enables strictly nested parent-child chunking. JSONL emits optional `prev_chunk_id`, `next_chunk_id`, `char_start`, `char_end`, `section_labels`, `page_start`, `page_end`, `block_types`, `title`, `author`, plus `chunk_level` / `parent_chunk_id` with same-level sibling links in parent-child mode.

**Human-View Isolation**: Defaults to `--hidden-policy isolate` (isolating spec-confirmed hidden elements such as `display:none`, `visibility:hidden`, `hidden`, Word `vanish`, hidden sheets/rows/cols/slides; DOCX defaults to `--track-changes accept`, while `markup` emits CriticMarkup with redaction active inside delimiters). Heuristic detections -- including DOCX/PDF white/tiny text, inline `opacity:0` / `font-size:0`, and bounded top-level `<style>` `.class` hiding rules -- are reported as suspects under `isolate` and stripped under `--hidden-policy strict`. Add `--fail-on-hidden` to return exit code `5`. MCP blocks caller `hidden_policy="keep"` downgrades unless started with `--allow-hidden-keep`.

### Utilities & Optional OCR

**Inspect & dry-run**: `markbrew inspect report.pdf` (supports `--deep`, `--security`, `--redact`, `--format json`); directory batching accepts `--dry-run` with zero disk writes.

**Ranges, stdin & completions**: `--pages 1,3-5` selects PDF pages; pass `-` for `stdin` (add `--from html` if extensionless); `--format json` outputs `{ meta, markdown, chunks, report }`; `markbrew completions powershell|zsh|bash|fish|elvish` emits shell completions.

**Optional external OCR routing (default-off)**: Default binaries stay 100% offline with zero bundled OCR models. Compile with `--features ocr` to unlock `openai-compat`, `mineru` (light GFM normalization enabled by default), and `cmd` (shell-free executable hook), with `--ocr-dry-run` and local SHA-256 caching. CLI single-file/`stdin` only; `markbrew mcp` is completely isolated. See [docs/guides/ocr-setup.md](docs/guides/ocr-setup.md).

## Default vs Slim Build

Pick the **default build** unless minimal binary size matters more than PDF parsing, exact BPE metering, and MCP.

| Aspect | Default (`22.68 MiB`) | Slim `--no-default-features` (`4.47 MiB`) |
| :--- | :--- | :--- |
| Formats & features | 17 formats, `tokens` + `pdf` + `mcp` enabled | 16 formats (no `.pdf`, exits `3`); no exact BPE or MCP (exits `2`) |
| Purification & chunking | Full (exact `o200k_base` / `cl100k_base`) | Full (deterministic estimate: 1 CJK char ≈ 1 tok) |

## Benchmarks & How to Choose

Windows 10 x64 (8-core), 14 desensitized files (8 PDFs + DOCX/XLSX/PPTX/HTML/CSV/TXT). Methodology in [bench/BENCHMARK.md](bench/BENCHMARK.md) (snapshot `01c18ef`; binary sizes above are `v0.11.0` CI releases).

| Metric | `markbrew` Default | Python `markitdown 0.1.10` |
| :--- | ---: | ---: |
| Batch wall clock (incl. startup) | `116.59 ms` | `7,006.48 ms` (**60.1×** slower) |
| Batch warm runtime | `116.59 ms` | `3,897.06 ms` (**33.4×** slower) |
| Peak RSS memory | `27.76 MiB` | `139.88 MiB` (**5.0×** higher) |

Qualitative positioning (no cross-tool head-to-head runs beyond `markitdown` above):

| Tool | Best At | Role Alongside `markbrew` |
| :--- | :--- | :--- |
| `markitdown` | Python-ecosystem general conversion | `markbrew` is zero-dep, faster, lighter, with hidden isolation & MCP |
| `MinerU` | ML PDF layout analysis & scanned OCR | Run `markbrew` offline daily; upgrade scanned/complex PDFs via `--ocr-provider mineru` |
| `Docling` | Enterprise Python/ML document AI | Prefer `markbrew` for lightweight local CLI, CI batching & `stdio` MCP |
| `Pandoc` | Haskell markup format conversion | Pandoc excels at publishing conversions; `markbrew` focuses on LLM ingestion, chunking & MCP |

### When NOT to Use `markbrew`

- **Scanned or image-only PDFs out of the box**: Default binaries bundle zero OCR models and exit with code `4` (`NeedsOcr`) rather than silently returning empty text. Enable `--features ocr` with an explicit provider, or route scans through an OCR pipeline.
- **Borderless invoices, forms, or heavy visual-layout PDFs**: Text-layer PDF extraction relies on `pdf_oxide` without ML layout detection; sparse borderless invoices, chart-heavy slides, or legacy Symbol-font formulas are better served by `pdfplumber`, `MinerU`, or `Docling`.
- **Browser-grade HTML security boundary**: Static DOM + bounded CSS inspection catches common hidden-text prompt injections (`isolate` / `strict`), but `markbrew` does not execute JavaScript or compute full CSS layouts. Untrusted web pages still need downstream isolation.
- **Legacy binary Office & multimedia**: `.doc`, `.xls`, `.ppt`, audio/video transcription, desktop GUI, and embedded Python/ONNX inference are explicitly out of scope.

## Exit Codes

| Code | Meaning | Typical Cases |
| :--- | :--- | :--- |
| `0` | Success (incl. warnings) | Clean conversion, encoding fallback, oversized single-block warning |
| `1` | Runtime / security error | IO failure, spoofed magic, ZIP bomb, size cap exceeded |
| `2` | Usage / corrupted input | Invalid flag combos, broken PDF, slim `--tokens`/`mcp`, missing `ocr` feature |
| `3` | Unsupported / protected | Legacy `.doc`/`.xls`/`.ppt`, slim `.pdf`, encrypted docs |
| `4` | Needs OCR | Valid PDF with 0 extractable chars and no external OCR configured |
| `5` | Hidden content blocked | `--fail-on-hidden` triggered on hidden or high-risk invisible content |

## Build from Source & Docs

```powershell
cargo test --workspace                        # Default features
cargo test --workspace --no-default-features  # Slim build
cargo build --release --features ocr -p markbrew  # With optional external OCR (Rust >= 1.92)
```

<details>
<summary>Recent Releases: Value at a Glance (<code>v0.8.0</code>--<code>v0.11.1</code>)</summary>

| Version | Pain Point Solved | Core Gain |
| :--- | :--- | :--- |
| `v0.11.1` | Upstream PDF perf regression & heavy inspect sampling, ligature garbling, CSS hiding gaps, context-header budget overrun | `pdf_oxide 0.3.83` + single-page `has_text_layer` inspect; PDF Latin ligature expansion; HTML `<style>` `.class` & inline heuristic hiding; `--chunk-context` budget pre-deduction |
| `v0.11.0` | Lost review revisions & ODT notes; missing RAG page/type/meta filters | DOCX `--track-changes markup` (with redaction guard); ODT footnotes/endnotes/annotations; optional JSONL `section_labels`, `page_start`/`page_end`, `block_types`, `title`/`author` |
| `v0.10.0` | Oversized tables, missing parent-child recall, list/quote/offset bugs | Default row-wise table splitting with repeated headers; opt-in nested parent-child chunking; honest `None` offsets, clean lists/quotes & Chinese overlap |
| `v0.9.0` | Context-blind chunks & fragile offsets | Optional `--chunk-context` breadcrumbs + JSONL neighbor IDs & char spans |
| `v0.8.0` | MinerU HTML tables & dropped DOCX notes | Default light GFM normalization for MinerU v4; DOCX footnotes/endnotes/comments |

</details>

[Docs Index](docs/README.md) · [Architecture (Chinese)](docs/architecture.md) · [MCP Setup (Chinese)](docs/guides/mcp-setup.md) · [OCR Setup (Chinese)](docs/guides/ocr-setup.md) · [markitdown Benchmark](bench/BENCHMARK.md) · [PDF Engine Benchmark](bench/PDF-BENCHMARK.md) · [CHANGELOG](CHANGELOG.md) · [ROADMAP](ROADMAP.md)

## License

**`MITNC-1.1`** (non-OSI source-available, full text in [LICENSE](LICENSE)): grants MIT-equivalent rights for use, modification, redistribution, and commercial use, expressly exempting `User Content` (including via any CLI/IDE/MCP/AI client) and independent benchmarks. Prohibits automated crawling/scraping, model training/fine-tuning/distillation on the Work, and generating synthetic data to replicate model capabilities, and asserts a TDM opt-out under Article 4(3) of EU Directive 2019/790.
