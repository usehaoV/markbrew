# Changelog

All notable changes to `markbrew` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-12-27

### Added

- Pure-Rust 2-crate workspace (`markbrew-core` + `markbrew-cli`) with zero Python and zero ONNX dependencies.
- Offline parsing for `.docx`, `.xlsx`, `.pptx`, text-layer `.pdf`, `.csv` / `.tsv`, `.html`, and `.txt` / `.md`, with automatic GBK / GB18030 / Big5 legacy Chinese encoding detection (`encoding_rs` + `chardetng`).
- PDF page-range extraction (`--pages` CLI flag and MCP `pages` argument).
- Native document metadata (`title`, `author`, `created_at`, `page_count`, `sha256`) across DOCX / XLSX / PPTX / PDF / HTML, with opt-in `--frontmatter` YAML output and metadata included in JSON / JSONL by default.
- Composable LLM cleanup pipeline (`--strip-links`, `--clean-cn`, `--redact`, `--tokens`).
- Heading-aware semantic chunking with code-block and table preservation, plus `md` / `json` / `jsonl` emitters (`schema_version`, `chunk_id`, `sha256`, and `doc_sha256` incremental contract in JSONL).
- `ripgrep`-style concurrent directory batching (`ignore` + `rayon`).
- `rmcp`-based `stdio` MCP Server (`list_files`, `convert_file`, `convert_text`, `analyze_markdown`) with `pages`, default-on `outline`, and strict `RootGuard` path validation.
- Cross-platform 6-target Release workflow, `install.sh` / `install.ps1` one-line installers, Homebrew / Scoop manifest templates, `cargo-deny` CI audit, multi-format regression fixtures, and benchmark report vs Python `markitdown 0.1.10`.

### Fixed

- Prevent emails immediately followed by a trailing sentence period (e.g., `dev@example.com.`) from bypassing `redact` detection.
- Allow internal workspace path dependencies in `deny.toml` (`allow-wildcard-paths = true`).
