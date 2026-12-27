# markbrew

[中文](README.md) | **English**

Pour in messy docs. Brew pure Markdown for LLMs.

`markbrew` is a lightweight, pure-Rust document-to-Markdown CLI and MCP Server with **zero Python** and **zero ONNX** dependencies. It compiles to a single offline binary that turns office documents, PDFs, HTML, and plain text into clean, token-efficient Markdown or structured JSON / JSONL for LLMs and RAG pipelines.

> Status: `v0.1.0` pre-release ready (7 offline formats, GBK / GB18030 / Big5 auto-detection, PDF `--pages`, native metadata + opt-in `--frontmatter`, JSONL incremental fingerprints, composable LLM cleanup pipeline, heading-aware chunking, concurrent directory batching, 4-tool `stdio` MCP Server, 6-target Release workflow, install scripts, packaging templates, and `cargo-deny` audit).

## Highlights

- **7 offline formats in one binary**: `.docx`, `.xlsx`, `.pptx`, text-layer `.pdf`, `.csv` (plus `.tsv`), `.html`, and `.txt` (plus `.md`), with automatic GBK / GB18030 / Big5 decoding, PDF `--pages` range extraction, single files, concurrent directory batching, and `stdin` pipes.
- **Native metadata & composable LLM cleanup**: Extracts `title`, `author`, `created_at`, `page_count`, and `sha256` (opt-in `--frontmatter` YAML header; included in JSON / JSONL by default), plus `--strip-links`, `--clean-cn`, `--redact` (6 categories of zero-regex O(N) redaction), and `--tokens`.
- **Heading-aware chunking & structured emitters**: `--chunk-tokens` / `--chunk-overlap` tracks H1--H6 breadcrumbs and sheet/slide/page breaks while never splitting code blocks or tables mid-structure; outputs `--format md | json | jsonl` (JSONL includes `schema_version`, `chunk_id`, `sha256`, and `doc_sha256`).
- **`ripgrep`-style concurrent directory batching**: Powered by `ignore` + `rayon`, respects `.gitignore` / `.ignore`, supports `--glob`, `--no-ignore`, and `--fail-fast`, and requires `--output-dir <DIR>` or `--format jsonl`.
- **Safe & modular builds**: Magic-byte sniffing, ZIP-bomb preflight, scanned-PDF detection (exit code `4` advising external OCR), linear O(N) scanning, and optional Cargo features (`tokens`, `pdf`, `mcp`).
- **Native `stdio` MCP Server**: `markbrew mcp --allow-root <DIR>` exposes 4 read-only tools (`list_files`, `convert_file`, `convert_text`, `analyze_markdown`) with `pages`, default-on `outline`, and canonicalized root-allowlist path enforcement. See [MCP Setup Guide](docs/guides/mcp-setup.md) (Chinese).

## Benchmark Summary (vs Python `markitdown 0.1.10`)

Measured on Windows 10 x64 (8 logical CPUs) across 14 zero-PII samples (8 PDFs + DOCX/XLSX/PPTX/HTML/CSV/TXT), comparing `markbrew 0.1.0` (`panic = "abort"`, `lto = "thin"`, `strip = true`) against `markitdown[pdf,docx,pptx,xlsx]` (which transitively pulls `magika`, `onnxruntime 1.32.0`, `numpy`, and `pandas`). Full methodology and per-file numbers: [bench/BENCHMARK.md](bench/BENCHMARK.md).

| Metric | `markbrew` default | `markbrew` slim | `markitdown 0.1.10` |
| :--- | ---: | ---: | ---: |
| Binary / `site-packages` size | `21.49 MiB` | `3.26 MiB` | `278.42 MiB` (excl. Python runtime) |
| CLI cold start (`--help` median) | `15.27 ms` | — | `3,387.05 ms` (~**222x** slower) |
| 14-file batch (warm internal time) | `116.59 ms` | — | `3,897.06 ms` (~**33.4x** slower) |
| 14-file batch (with process startup) | `116.59 ms` | — | `7,006.48 ms` (~**60.1x** slower) |
| 14-file batch peak RSS | `27.76 MiB` | — | `139.88 MiB` (**5.0x** higher) |

> Note: Table reflects the benchmark snapshot at `01c18ef`. After adding `encoding_rs` / `chardetng` legacy Chinese encoding detection and MCP enhancements, current default / slim Release binary sizes are `21.68 MiB` / `3.53 MiB`.

## Quick Start

One-line installers (available once `v0.1.0` is published):

```sh
# macOS / Linux (installs to ~/.local/bin with SHA-256 verification)
curl -fsSL https://raw.githubusercontent.com/usehaoV/markbrew/main/install.sh | sh
```

```powershell
# Windows x64 (installs to ~\.local\bin with SHA-256 verification)
irm https://raw.githubusercontent.com/usehaoV/markbrew/main/install.ps1 | iex
```

Source build prerequisite: Rust toolchain (`edition = "2024"`, `rustc >= 1.85`).

```powershell
# Run tests (default full-featured build)
cargo test --workspace

# Run tests (slim build without tokens / pdf / mcp)
cargo test --workspace --no-default-features

# Build default Release binary (21.68 MiB on Windows x86_64)
cargo build --release

# Build slim Release binary (3.53 MiB on Windows x86_64)
cargo build --release --no-default-features -p markbrew-cli
```

## CLI Recipes

```powershell
# Convert a single file to stdout
markbrew report.pdf

# Full LLM cleanup pipeline + optional YAML Frontmatter + BPE token report
markbrew spec.docx --frontmatter --strip-links --clean-cn --redact --tokens -o spec.md

# Extract selected PDF pages only
markbrew report.pdf --pages 1,3-5 --clean-cn

# Convert HTML or text from stdin
Get-Content page.html | markbrew - --clean-cn --redact

# Heading-aware semantic chunking to JSON or streaming JSONL
markbrew paper.pdf --format json --chunk-tokens 512 --chunk-overlap 64 -o paper.json
markbrew paper.pdf --format jsonl --chunk-tokens 512 --clean-cn --redact

# Concurrent directory batching mirroring folder layout
markbrew ./docs --output-dir ./out-md --clean-cn --redact

# Start stdio MCP Server restricted to allowlisted roots
markbrew mcp --allow-root ./docs
```

## Exit Codes

- `0`: Success (including non-fatal warnings).
- `1`: Runtime or file-level error (IO failure, invalid magic bytes, ZIP-bomb/size guard, partial batch failures).
- `2`: Invalid CLI arguments or corrupted document (e.g., truncated PDF, missing `--output-dir` / `--format jsonl` in batch mode, `--tokens` / `mcp` on slim build).
- `3`: Unsupported format (legacy `.doc`/`.xls`/`.ppt`, PDF without `pdf` feature) or encrypted/protected file.
- `4`: Valid PDF with no extractable text layer (scanned image-only PDF requiring external OCR).

## Documentation

- [Documentation Index](docs/README.md)
- [Architecture Blueprint](docs/architecture.md)
- [MCP Setup Guide](docs/guides/mcp-setup.md)
- [Benchmark Report](bench/BENCHMARK.md)
- [PDF Engine Benchmark](bench/PDF-BENCHMARK.md)
- [ROADMAP](ROADMAP.md)

## License

Licensed under **MIT + NO CLAUDE License (`MITNC-1.0` / `LicenseRef-MITNC-1.0`)**, a source-available license (not OSI-approved). Full text: [LICENSE](LICENSE) (upstream: `the-shop/mitnc` `v1.0`).

- Grants standard MIT freedoms (use, modify, distribute, commercial use) to all non-excluded parties.
- Explicitly excludes Anthropic, PBC, its affiliates, employees, and tools/crawlers/models operated or controlled by it (including Claude, Claude Code, and ClaudeBot), reserving all copyright and TDM rights. Derivative works must retain Clause 2.
- `Cargo.toml` uses `license-file = "LICENSE"`.
