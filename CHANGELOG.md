# Changelog

All notable changes to `markbrew` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.1] - 2027-01-02

**Summary**: Upgrades `pdf_oxide` to `0.3.83` (faster text/table extraction and safer JBIG2/warning bounds), switches `inspect` PDF sampling to single-page `has_text_layer`, expands PDF Latin ligatures, closes HTML CSS heuristic hiding gaps, and pre-deducts `--chunk-context` budgets so chunks stay within token limits.

### Fixed

- **Upstream `pdf_oxide` `0.3.83` & single-page PDF `inspect` sampling**: Bumped `pdf_oxide` minimum pin and lockfile from `0.3.82` to `0.3.83` (recovering CMap/table extraction speed, WinAnsi bullet / ligature / word-gap fixes, JBIG2 bounds, and 1,000-warning cap). Switched `inspect_pdf` sampling (still capped at 5 pages) from full-page `to_markdown` to single-page `has_text_layer`, avoiding whole-document running-artifact scans and layout rendering, propagating encrypted-PDF authentication errors cleanly, and adding regression coverage for empty text objects, whitespace-only, clipped, and off-page PDFs.
- **PDF Latin ligature expansion**: Added zero-allocation fast-path `expand_latin_ligatures` in `pdf.rs` to expand `U+FB00..=U+FB06` Latin ligatures (`ff`/`fi`/`fl`/`ffi`/`ffl`/`st`) while keeping mathematical italic glyphs untouched.
- **HTML heuristic hidden-content coverage**: Added a bounded `64 KiB` top-level `<style>` `.class` rule extractor (skipping `@media`/`@keyframes`/pseudo-classes) plus inline `opacity:0`, `font-size:0`, white-on-white, and off-screen negative-offset checks in `html.rs`, classified as `HiddenBasis::Heuristic` (`KeptSuspect` in `isolate` with inner `SpecRule` still isolated, fully stripped in `strict`).
- **`--chunk-context` budget pre-deduction**: Pre-deducted `[上下文：...]\n\n` breadcrumb headers, multi-paragraph `\n\n` separators, and pending heading blocks upfront in both flat and parent-child chunking (`chunker.rs`) so final `token_count` stays within `--chunk-tokens` / `--chunk-parent-tokens` budgets without changing `schema_version = 1`.

### Changed

- **Build hygiene & docs**: Added `--remap-path-prefix` path remapping to Release builds, hardened `.gitignore` against common private-key files, expanded bilingual README MCP client config and suitability boundaries, and updated `README.md`, `README.en.md`, `docs/architecture.md`, and `ROADMAP.md` for `v0.11.1` (rolling the 5-release value table to `v0.8.0`--`v0.11.1`; Windows x64 binary size labels retain `v0.11.0` CI measurements pending the `v0.11.1` tag build).

## [0.11.0] - 2026-12-29

**Summary**: Adds opt-in DOCX tracked-changes markup (`--track-changes accept|markup`, preserving Human-View by default), aligns ODT footnotes/endnotes/annotations with DOCX, and enriches RAG JSONL chunks with optional provenance and metadata fields (`section_labels`, `page_start`, `page_end`, `block_types`, `title`, `author`) while keeping `schema_version = 1` backward-compatible.

### Added

- **DOCX explicit tracked changes (`--track-changes accept|markup`, default `accept`)**: Added `TrackChangesMode` (`Accept` / `Markup`), `ParseContext::track_changes`, `PipelineOptions::track_changes`, CLI `--track-changes`, and symmetric MCP `track_changes` on `convert_file` and `convert_text`. Default `accept` keeps Human-View isolation unchanged; `markup` renders `w:ins` / `w:del` as CriticMarkup `{++text++}` / `{--text--}` with optional `[author, date]` (shortened ISO `YYYY-MM-DD`) and maps `w:moveFrom` / `w:moveTo` to `{--...--}[移出, ...]` / `{++...++}[移入, ...]`, while skipping `rPr`/`pPr` metadata tags and routing `oMath`/`r`/`hyperlink` cleanly. `CnFormatPass` (`--clean-cn`) protects `{++`, `++}`, `{--`, `--}` delimiters while still formatting inner prose.
- **ODT footnotes, endnotes, and annotations aligned with DOCX**: Extended `OdtParser` to parse `text:note` (`footnote` -> `[^N]`, `endnote` -> `[^eN]`, dedicated `脚注` / `尾注` sections) and `office:annotation` (author, date, and multiline body reusing `docx::format_comment_paragraph`, dedicated `批注` section) with nested depth guards.
- **RAG provenance & metadata filtering (keeps `schema_version = 1`)**: Added optional `section_labels` (deduplicated in appearance order), `page_start` / `page_end` (parsed from `"Page N"` and `"Slide N"` / `"Slide N: ..."` labels, 1-based), and `block_types` (canonical order `["heading", "text", "table", "code", "list", "quote"]`; `SectionBreak` does not tag `heading`) to `Chunk` IR and `JsonlChunkRecord`, plus optional `title` and `author` passthrough from `doc.meta` onto `JsonlChunkRecord`. All new fields use `#[serde(default, skip_serializing_if = ...)]` and are omitted when empty or `None`.

### Fixed

- **Redaction boundary leak inside CriticMarkup**: `match_email` rejected `{++` / `{--` immediately before the local part, and closing `--}` / `++}` were swallowed by `match_email`, `match_jwt`, `match_bearer_token`, and `match_known_api_key`. Added `ends_with_critic_open` and `starts_with_critic_close` guards in `redact.rs` so sensitive values inside revision markup are always redacted.

### Changed

- **Docs**: Updated `README.md`, `README.en.md`, `docs/guides/mcp-setup.md`, `docs/architecture.md`, and `ROADMAP.md` for `v0.11.0` (rolling the 5-release value table to `v0.7.0`--`v0.11.0`; Windows x64 binary size labels retain `v0.10.0` CI measurements pending the `v0.11.0` tag build).

## [0.10.0] - 2026-12-29

**Summary**: Makes chunking trustworthy for real RAG pipelines by eliminating fabricated char offsets and list/quote/overlap formatting bugs, splitting oversized tables across chunks with repeated headers by default, and adding opt-in nested parent-child chunking (`--chunk-parent-tokens` / `chunk_parent_tokens`) while keeping `schema_version = 1` fully backward-compatible.

### Added

- **Parent-child nested chunking (opt-in, keeps `schema_version = 1`)**: Added `ChunkLevel` (`parent` / `child`), optional `Chunk::chunk_level` and `Chunk::parent_index` (`#[serde(default, skip_serializing_if = "Option::is_none")]`), `ChunkOptions::parent_max_tokens`, CLI `--chunk-parent-tokens`, and MCP `chunk_parent_tokens` (requiring `--chunk-tokens` and strictly greater than it; exits `2` on invalid input). Splits parents first (`overlap = 0`) and nests children strictly inside each parent via IR `SourceItem` (preserving table continuation spans and isolating child overlap per parent). `JsonlEmitter` emits optional `chunk_level` and `parent_chunk_id` and switches `prev_chunk_id` / `next_chunk_id` to same-level sibling links when hierarchy mode is active (zero new fields when disabled).
- **Oversized table row splitting with repeated headers (enabled by default)**: Extracted `render_table_parts` in `markdown.rs` as a single source of truth and added `split_oversized_table` in `chunker.rs` covering both `preserve_tables = true` (repeats Markdown header + separator rows) and `preserve_tables = false` (repeats plain header row). Continuation table chunks align `char_start` / `char_end` using raw un-repeated data rows (`span_parts`) so downstream cursors never desync, never leak table rows into overlap, and still warn when a header plus a single row exceeds `max_tokens`.

### Fixed

- **Honest char span alignment on mismatch**: `find_chunk_char_span` now returns `(Option<usize>, Option<usize>)`, emits `(None, None)` instead of fabricated fallback offsets when both exact and non-whitespace matching fail, and advances the cursor to the end to prevent false rematches against earlier repeated fragments and `O(K * N)` rescanning.
- **Line-structured block splitting & overlap suffix hygiene**: Generalized `split_oversized_list` into `split_oversized_lines` covering both `Block::List` and `Block::Quote` (preserving `\n` / `\n\n` and forcing chunk breaks between split atoms so items/quotes never glue together or gain spurious blank lines). Fixed `extract_overlap_suffix` to block non-first-line Markdown tables, stop inserting ASCII spaces between Chinese sentences, preserve `\n` across multi-line lists/quotes, and avoid cutting mid-ASCII-word or emitting bare Markdown markers in fallback tail slicing.

### Changed

- **Docs**: Updated `README.md`, `README.en.md`, `docs/architecture.md`, and `ROADMAP.md` for `v0.10.0` (rolling the 5-release value table to `v0.6.0`--`v0.10.0`; Windows x64 binary size labels retain `v0.9.0` CI measurements pending the `v0.10.0` tag build).

## [0.9.0] - 2026-12-29

**Summary**: Addresses context-blind RAG chunks and post-hoc offset tracking by adding opt-in `--chunk-context` breadcrumb headers (off by default, including `--preset rag`) and JSONL navigation metadata (`prev_chunk_id`, `next_chunk_id`, `char_start`, `char_end` aligned to rendered Markdown) while keeping `schema_version = 1` and full CLI/MCP parity.

### Added

- **Optional `--chunk-context` breadcrumb header injection (zero new dependencies)**: Added `ChunkOptions::inject_context` / `PipelineOptions::chunk_context` and CLI flag `--chunk-context` (also accepted symmetrically as `chunk_context` in MCP `convert_file` and `convert_text`). When enabled alongside `--chunk-tokens` (or `--preset rag`), prepends `[上下文：H1 > H2]\n\n` after chunking when `heading_path` is non-empty (leaving empty `heading_path` chunks untouched) and recomputes `token_count` on the final content for both exact BPE (`tokens`) and slim estimator builds. `--preset rag` keeps `--chunk-context` off by default for backward compatibility; using `--chunk-context` without `--chunk-tokens` exits with code `2`.
- **JSONL & `Chunk` IR navigation metadata (keeps `schema_version = 1`)**: Added optional `char_start` and `char_end` (Unicode scalar half-open `[start, end)` indices) to `Chunk` IR (`#[serde(default, skip_serializing_if = "Option::is_none")]`), aligned monotonically against the frontmatter-free rendered Markdown `base_body` (excluding both overlap prefixes and breadcrumb headers; falls back to non-whitespace alignment if sentence splitting alters whitespace). Added optional `prev_chunk_id`, `next_chunk_id`, `char_start`, and `char_end` to `JsonlChunkRecord` while omitting `prev_chunk_id`/`next_chunk_id` on single-chunk documents and missing offsets.

### Changed

- **Docs**: Updated `README.md`, `README.en.md`, `docs/guides/mcp-setup.md`, and `ROADMAP.md` for `v0.9.0` (`--chunk-context`, JSONL navigation fields, and MCP `chunk_context` passthrough; `default = ["tokens", "pdf", "mcp"]`, default-off `ocr`, and MCP network/OCR isolation remain unchanged; Windows x64 binary size labels retain the `v0.8.0` CI measurements pending the `v0.9.0` tag build).

## [0.8.0] - 2026-12-29

**Summary**: Normalizes flat inline HTML tables and escaped lists in MinerU v4 OCR output into clean GFM by default (preserving raw HTML for spans/nesting/oversized tables), and recovers previously dropped DOCX footnotes, endnotes, and comments under existing Human-View hidden-content safeguards.

### Added

- **MinerU v4 Markdown light normalization (zero new dependencies, enabled by default)**: Added and exported `normalize_ocr_markdown` in `markbrew-core` (reusing always-on `htmd` and `compact_html_markdown`, wired into `mineru.rs` ZIP extraction). Unescapes leading `\- ` list markers to `- ` and converts flat inline HTML `<table>...</table>` blocks (including headerless `<tr><td>` tables by promoting the first row to `<th>`) into compact GFM pipe tables so they enter `Document` IR as first-class `Block::Table` and `Block::List`. Protects fenced code blocks (`` ``` `` / `~~~`), ignores `colspan=` text inside cell prose, and safely preserves raw HTML on `colspan`/`rowspan`, nested `<table>`, unclosed tags, or blocks exceeding `256 KiB`.
- **DOCX footnotes, endnotes, and comments parsing (reuses `DocxParseState`)**: Extended `DocxParser` to parse optional `word/footnotes.xml`, `word/endnotes.xml`, and `word/comments.xml` (plus optional `.rels`), skipping `separator` / `continuationSeparator` / `continuationNotice` entries and enforcing a `512`-entry cap per part and `128`-level XML depth guard. Footnotes and endnotes emit collision-free `[^1]` / `[^e1]` anchors only when the target has visible content and append dedicated `脚注` / `尾注` sections; comments append a dedicated `批注` section with lightweight `[批注 #1 | Author, Date]：` prefixes (only present fields shown) flowing through `--redact` and transform passes. All three reuse the main document `HiddenPolicy` (`w:vanish` / `w:del` filtering and `pending_hidden` accounting with scoped locations), while keeping revision handling at the Human-View default.

### Changed

- **Docs**: Updated `README.md`, `README.en.md`, `docs/guides/ocr-setup.md`, and `ROADMAP.md` to reflect `v0.8.0` MinerU light normalization and DOCX footnote/endnote/comment support (`ocr` remains default-off and `markbrew mcp` isolation is unchanged; Windows x64 release size labels retain the `v0.7.0` CI measurements pending the `v0.8.0` tag build).

## [0.7.0] - 2026-12-29

**Summary**: Unblocks scanned PDFs via opt-in BYOK external OCR routing (`--features ocr`, default-off) with cost caps, local SHA-256 caching, and zero-request dry runs while keeping default binaries 100% offline and `markbrew mcp` completely isolated from external calls.

### Added

- **Optional external OCR routing (`--features ocr`, default-off)**: Kept `default = ["tokens", "pdf", "mcp"]` unchanged and zero bundled OCR models/ONNX/Python dependencies; enabling `--features ocr` from source unlocks per-page BYOK OCR routing for scanned PDFs in CLI single-file and `stdin` modes only (`markbrew mcp` never exposes or invokes external OCR).
- **Zero-new-dependency PDF main image extraction (`markbrew-core`)**: Added `OcrProvider`, `OcrPageRequest`, `OcrDryRunReport`, `PdfOcrOptions`, `DocMeta::ocr_pages` (omitted when empty), and main-image extraction via `pdf_oxide` (`DCTDecode` JPEG pass-through or decoded PNG).
- **Top 3 OCR adapters (`markbrew-cli`)**:
  - **`openai-compat`**: Supports any `/chat/completions`-compatible VLM endpoint (e.g., Zhipu BigModel `glm-4v-flash`, local Ollama, or compatible gateways) with a built-in anti-hallucination Markdown prompt (`--ocr-prompt` override) and default `OPENAI_API_KEY`.
  - **`mineru`**: Implements MinerU API v4 async batch workflow (`POST /file-urls/batch` -> bare `PUT` without `Authorization` -> poll `GET /extract-results/batch/{batch_id}` -> download ZIP without `Authorization` and extract `full.md` or first `.md`), defaulting to `https://mineru.net/api/v4`, `vlm`, and `MINERU_API_KEY` with ZIP entry/size safety limits.
  - **`cmd`**: Shell-free local executable hook (`--ocr-cmd`, repeatable `--ocr-cmd-arg` with `allow_hyphen_values = true`), supporting `{input}` / `{page}` / `{mime}` placeholders, `MARKBREW_OCR_*` env vars, RAII temp cleanup, bounded stdout/stderr draining, and 60s timeout kill+wait.
- **Cost, caching, and security guardrails**: Composite scanned-page trigger (`--ocr-min-chars`, default `30`, requiring an embedded image object), `--ocr-max-pages` (default `20`), concurrency `2`, zero-request `--ocr-dry-run`, local OS cache keyed by `sha256(pdf) + page + provider + model` (`--ocr-cache-dir` / `--no-ocr-cache`), no-redirect HTTP agent, public plaintext `http://` rejection, and fail-fast page errors. Uses `ureq` (`rustls-no-provider`, `platform-verifier`) + `rustls` (`aws-lc-rs`) and scopes `CDLA-Permissive-2.0` strictly to `webpki-root-certs` in `deny.toml`.
- **Offline integration tests**: Added `crates/markbrew-cli/tests/ocr.rs` covering mock HTTP (`openai-compat`, `mineru` v4), shell-free fake CLI (`cmd`), caching, dry-run, and security guards (excluded from the crates.io package alongside `tests/cli.rs`).

### Changed

- **Scope & docs**: Updated `AGENTS.md`, `docs/architecture.md`, `docs/guides/mcp-setup.md`, `README.md`, and `README.en.md` to distinguish banned bundled OCR models from opt-in external OCR routing, document CLI flags and exit codes `2`/`4`, and reaffirm MCP external OCR isolation.

## [0.6.0] - 2026-12-29

**Summary**: Expands zero-new-dependency offline coverage from 13 to 17 formats (adding `.ipynb`, `.yaml`/`.yml`, `.toml`, and `.log`) with base64/ANSI noise reduction, and cuts macOS Release CI build time from `35m 0s` to `10m 36s` (~3.3x faster).

### Added

- **4 new zero-new-dependency offline formats (13 -> 17)**:
  - **`.ipynb` (Jupyter Notebook, balanced mode)**: Reuses `serde_json` to keep Markdown cells (via `md_blocks` so they flow through `TransformPass`), code cells with kernel/cell language and `In [n]:` labels, ANSI-stripped `stream`/`text/plain` outputs (capped at 80 lines / 4,000 chars), and truncated `error` tracebacks (10 frames / 2,000 chars). Skips `image/*`, `audio/*`, `video/*`, and `application/pdf` base64 payloads with non-hidden warnings and summary counts. Also supports extensionless stdin sniffing when a JSON object contains `nbformat` and a `cells` array (explicit `.json` files stay `JSON`).
  - **`.yaml` / `.yml` (zero-dependency faithful mode)**: Normalizes line endings, trims trailing whitespace and edge blank lines (50,000-line cap), emits fenced `yaml` code blocks, and warns on leading tab indentation or multi-document streams.
  - **`.toml` (zero-dependency faithful mode)**: Normalizes line endings and trims trailing whitespace (50,000-line cap), emits fenced `toml` code blocks, counts table headers (`[...]` / `[[...]]`) while ignoring brackets inside multiline strings, and warns on unclosed headers.
  - **`.log` (lightweight noise reduction)**: Single-pass UTF-8-safe ANSI escape stripper (CSI, OSC, and common 2-byte ESC sequences), collapses consecutive identical non-empty lines with `[... repeated N more times]` (100,000-line cap), emits fenced `log` code blocks, and summarizes removals in `warnings`.
- **Fixtures & E2E tests**: Added synthetic desensitized fixtures `sample.ipynb`, `sample.yaml`, `sample.toml`, and `sample.log` under `tests/fixtures/docs/` with unit, sniffer, and CLI regression coverage.

### Changed

- **Release CI (`release.yml`)**: Switched `Build (macos-darwin)` from slow `macos-15-intel` (`35m 0s` on `v0.5.0`) to Apple Silicon `macos-15` (`aarch64-apple-darwin` native + `x86_64-apple-darwin` cross-compile) and removed `Swatinem/rust-cache@v2` from tag-triggered release jobs (GitHub Actions isolates cache scopes per ref, so `v0.5.0` logged `No cache found.` while wasting ~`90s` uploading a `544 MB` archive future tags could never reuse).

## [0.5.0] - 2026-12-29

**Summary**: Brings OMML-to-LaTeX equation fidelity and duplicate-fallback suppression to PowerPoint decks (zero new deps), and opens one-command ecosystem distribution via `crates.io` and the Official MCP Registry.

### Added

- **PPTX OMML -> LaTeX V2 (zero new dependencies, enabled by default)**: Wired the shared `omml.rs` renderer into `PptxParser` to convert `<m:oMath>` and `<m:oMathPara>` equations (including `<a14:m>` wrappers) into LaTeX (`$...$` inline, single-line `$$...$$` for standalone display equations, and automatic `$...$` fallback inside table cells), with presentation-wide deduplicated warnings for unknown operators and full Human-View hidden-shape isolation.
- **PPTX `mc:AlternateContent` math branch filter**: Added minimal branch tracking so `<mc:Fallback>` is skipped when `<mc:Choice>` contains `<m:oMath>` / `<m:oMathPara>`, preventing duplicate plain-text fallback output while keeping non-math alternate content unchanged.

### Changed

- **Release CI (`release.yml`)**: Raised `Build (macos-darwin)` `timeout-minutes` from `45` to `60` as a safety margin for cold/dual-target macOS builds while measuring warm-cache timing.
- **Distribution prep (`README.md`, `README.en.md`)**: Documented `cargo install markbrew` (`crates.io`) and Official MCP Registry (`io.github.usehaoV/markbrew`) install entry points for `v0.5.0+` releases.

## [0.4.0] - 2026-12-29

**Summary**: Stops Word math formulas from turning into garbled or dropped text by converting DOCX OMML equations to clean LaTeX (`$...$` / `$$...$$`) with math-safe Chinese typography, and halves macOS CI runner contention with a merged dual-target job.

### Added

- **DOCX OMML -> LaTeX V1 (zero new dependencies, enabled by default)**: Added `omml.rs` and wired it into `DocxParser` to convert `m:oMath` and `m:oMathPara` equations into LaTeX (`$...$` inline, single-line `$$...$$` for standalone display equations, and automatic `$...$` fallback inside table cells). Covers runs/symbols (Greek letters and math operators with automatic command-boundary spacing), fractions/binomials (`m:f`), sub/superscripts (`m:sSup`, `m:sSub`, `m:sSubSup`, `m:sPre`), radicals (`m:rad`), n-ary operators (`m:nary`), delimiters (`m:d`), matrices (`m:m`), accents (`m:acc`), over/underbars (`m:bar`), functions/limits (`m:func`, `m:limLow`, `m:limUpp`), aligned equation arrays (`m:eqArr`), and group characters (`m:groupChr`). Enforces 128-level nesting and 16,384-node safety limits and degrades unknown OMML elements to visible text with deduplicated warnings.
- **Chinese typography math protection**: Extended `CnFormatPass` (`--clean-cn`) protected spans to preserve `$...$` and `$$...$$` math verbatim without inserting spaces outside `$` delimiters, while avoiding false matches on currency amounts such as `$50` and `$100`.

### Changed

- **Release CI (`release.yml`)**: Merged `x86_64-apple-darwin` and `aarch64-apple-darwin` into a single `macos-15-intel` build job (`Build (macos-darwin)`, `timeout-minutes: 45`) to share host proc-macro compilation cache, isolate per-target staging directories, and eliminate macOS runner queue contention.
- **MCP Registry publishing prep (`release.yml`)**: Added pinned, SHA-256-verified `mcp-publisher` (`v1.8.47`) installation inside `publish-mcp-registry` while keeping both `PUBLISH_CRATES` and `PUBLISH_MCP_REGISTRY` disabled by default.

## [0.3.0] - 2026-12-28

**Summary**: Mitigates indirect prompt-injection risk from hidden document text via default-on Human-View isolation (`--fail-on-hidden`, exit `5`) and hardened MCP defaults, adds Windows lock-safe hot-swap upgrades, and upgrades licensing to `MITNC-1.1` with explicit AI-client and benchmark permissions.

### Added

- Human-View hidden-content isolation and auditing pipeline (`HiddenPolicy`: `keep` / `isolate` / `strict`, defaulting to `isolate`), `HiddenSummary` with accounting-closed omitted counters and optional `body_filtering` (`audit_only`), `ParseContext` / `FormatParser::parse_with_context`, and `CoreError::HiddenContentDetected` mapped to exit code `5` (CLI single-file, non-`--fail-fast` batch when all failures are hidden-content blocks, and `inspect --security --fail-on-hidden` while still emitting JSON).
- CLI options `--hidden-policy`, `--fail-on-hidden`, `--show-hidden`, and `--exclude-notes` (explicit flags override `--preset`; `--preset safe` keeps `isolate`). Hidden summaries go to `stderr` for non-JSON output and never echo raw hidden text.
- Format visibility isolation & auditing:
  - **XLSX**: Hidden/veryHidden sheets skip `worksheet_range` under `isolate`/`strict` (`char_count=0`); hidden rows/columns only report when containing non-empty cells and do not consume `max_table_rows`/`max_table_cols` quotas.
  - **HTML / EPUB**: Switched HTML parsing to `htmd/rcdom` + `html5ever 0.40` + `markup5ever_rcdom 0.40.1+unofficial` (fast path preserved when no `hidden`/`style` attributes exist), isolating `hidden` (including `hidden="false"`) and inline `display:none`/`visibility:hidden|collapse` while retaining `aria-hidden`; EPUB propagates `ParseContext` and prefixes chapter paths in `location`.
  - **DOCX**: Isolates `w:vanish` (SpecRule) and `w:webHidden`, white text (`FFFFFF`), and tiny font (`w:sz <= 2`) (Heuristic) with `pPr/rPr` defaults, non-white shading exclusion, paragraph-level aggregation, explicit `w:del` filtering, and empty hyperlink cleanup.
  - **PPTX**: Tracks `p:sldSz`, `p:sld show="0"` (preserving physical slide numbers), `p:cNvPr hidden="1"` (cascading `p:grpSp`), out-of-bounds `OffSlideText` and `TinyFontText` (`sz < 150`), and `--exclude-notes` warning.
  - **PDF (`audit_only` branch)**: Audits `extract_spans` per page without regressing tables, two-column reading order, links, or headings -- reports `PdfClippedText` (`Isolated`, omitted by `pdf_oxide` default `ClippedText::Omit`), `PdfInvisibleMode` (`render_mode` 3/7, `KeptSuspect` + `mode=audit_only` under `isolate`/`strict`), and pure white text (`WhiteFontText`, Heuristic).
- MCP hardening: `convert_file` and `convert_text` support `hidden_policy`, `fail_on_hidden`, and `exclude_notes`, emit summary counts in a second text content block, return compact JSON error blocks (`error_code="hidden_content_blocked"`), and refuse caller downgrades to `hidden_policy="keep"` unless the server starts with `markbrew mcp --allow-hidden-keep`.
- Packaging & distribution prep: Added `scripts/build_mcpb.py` (MCPB v0.4) and `scripts/gen_server_json.py` (MCP Registry schema `2025-12-11`), updated `.github/workflows/release.yml` (external publish jobs gated behind default-off repository vars), added `rust-version = "1.92"` and crates.io metadata (`exclude = ["tests/cli.rs"]`).

### Changed

- **License**: Upgraded from `MITNC-1.0` (`NO CLAUDE`) to `MITNC-1.1` (`No Training & No Crawling`, `LicenseRef-MITNC-1.1`), exempting `User Content`, expressly permitting end-user runtime across all CLI/IDE/MCP/AI clients and independent/open-community benchmarks, narrowing §2(b)(iii) to producing datasets/prompts/examples using the Work, and preserving EU Directive 2019/790 Art. 4(3) opt-out and compliant downstream recipient protection.
- **CLI package rename**: Renamed Cargo package `markbrew-cli` to `markbrew` (directory stays `crates/markbrew-cli/`), updated `deny.toml` license exceptions to `LicenseRef-MITNC-1.1`, and synced documentation.

### Fixed

- `docx`: Replaced single `cur_para` with `ParaFrame` + `txbx_stack` for nested text boxes, switched to `NsReader` supporting Transitional and Strict OOXML URIs, added deterministic `mc:AlternateContent` branch selection, isolated `m:oMath` extraction without corrupting outer paragraph state, and added `>= 128` XML nesting guard.
- `pptx`: Switched to `NsReader` supporting Transitional and Strict OOXML URIs, replaced single shape state with `ShapeFrame` stack for nested `p:grpSp`, and added `>= 128` XML nesting guard.

### Improved

- `install.ps1`: Added Windows hot-swap replacement (`Install-BinaryWithHotSwap`) when `markbrew.exe` is locked by running MCP clients (staging in the same directory, renaming the in-use binary to `markbrew.old.<timestamp>.bak`, placing the new binary with rollback on failure, and printing a restart hint) plus silent cleanup (`Remove-StaleBackups`) of unlocked `markbrew*.bak` files on each run.

## [0.2.1] - 2026-12-27

**Summary**: Speeds up day-to-day CLI and Agent preflight workflows with zero-parse `markbrew inspect`, composable `--preset` (`llm` / `rag` / `safe`), shell completions, and batch `--dry-run`, while cleaning PDF edge page-number fences and RTF tables.

### Added

- `markbrew inspect`: Offline preflight command for single files and `stdin` (format sniffing, byte size, `sha256`, ZIP safety/entry stats, OOXML/PDF metadata, and sampled PDF text-layer / `needs_ocr` detection). Supports `--deep` full parsing with outline and token metrics, opt-in `--redact` counts (never echoing raw sensitive text), and `text` / `json` output formats. Always exits `0` once inspection completes.
- `markbrew --preset <llm|rag|safe>`: Additive scenario presets (`llm`: `--strip-links` + `--clean-cn`; `rag`: `llm` + `--frontmatter` + `512/64` chunking; `safe`: `llm` + `--redact`). Made `--chunk-overlap` optional so explicitly overriding `--chunk-tokens` does not inherit the preset `64` overlap and cause conflicts.
- `markbrew completions <SHELL>`: Added `clap_complete` shell completion generation (`bash`, `elvish`, `fish`, `powershell`, `zsh`) for both default and slim builds, with one-line activation examples in `--help` and READMEs.
- Directory batch `--dry-run`: Preview planned input files and output paths without creating `--output-dir` or writing files.
- Promoted `serde_json` to an unconditional `markbrew-cli` dependency so slim builds also support `inspect --format json`.
- Documentation: Added prominent Default vs Slim edition comparison tables (features, sizes, exit codes, and `MARKBREW_VARIANT=slim` install commands) to `README.md` and `README.en.md`, and streamlined the benchmark summary table to 3 columns without empty slim cells.

### Fixed

- `pdf`: Extended `strip_edge_page_number_blocks` to remove standalone edge `Block::CodeBlock` nodes without language tags that strictly match the current physical page number, and added zero-allocation `strip_trailing_glued_page_number_fence` for bold markers glued to opening page-number fences.
- `rtf`: Collapsed `\tab` and literal `\t` in prose to spaces and added single-pass `\trowd` / `\intbl` / `\cell` / `\row` parsing into `Block::Table` with table-limit guards (degrading orphan `\cell` tokens to spaces).

## [0.2.0] - 2026-12-27

**Summary**: Nearly doubles offline format coverage (7 -> 13 formats) with zero heavy dependencies across JSON, XML, EPUB, ODT, EML, and RTF, eliminates 5 duplicate crypto crates, and removes Node.js 20 CI deprecations.

### Added

- Zero-heavy-dependency offline parsers for 6 new formats (expanding support from 7 to 13 formats): `.json` (tabular arrays to Markdown tables, scalar arrays to lists, nested/large objects to `json` code blocks), `.xml` (`quick-xml` well-formed check, comment/declaration stripping, depth & node-count guards), `.epub` (OPF `spine` order, `dc:title`/`dc:creator`/`dc:date` metadata, `zip_guard`, traversal & percent-encoded path escape protection), `.odt` (`meta.xml` metadata, `content.xml` headings/links/lists/tables, trailing empty-column trimming, 128-level nesting guard), `.eml` (RFC 5322 folded headers, RFC 2047 `B`/`Q` encoded words, RFC 2231 `filename*`, `multipart/alternative` plain-text preference with HTML fallback, attachment listing only, MIME depth/part/size guards), and `.rtf` (single-pass O(N) state machine, magic & 128-level depth guards, `\ansicpgN` multi-byte `\'XX` decoding, `\uN` signed/surrogate handling, `info` metadata extraction, noise-destination skipping).
- HTML `<head>` `<meta name="author">` metadata extraction with unordered-attribute and entity decoding support.
- Mermaid-first documentation upgrade across `README.md`, `README.en.md`, `docs/architecture.md`, `docs/guides/mcp-setup.md`, and `docs/README.md` for quick human and AI-Agent onboarding; cleaned stale MVP timeline wording from `AGENTS.md`.

### Changed

- Upgraded workspace `sha2` from `0.10` to `0.11` to align with `pdf_oxide`, eliminating 5 duplicate crypto-stack crates (`sha2`, `digest`, `block-buffer`, `cpufeatures`, `crypto-common`).
- Upgraded GitHub Actions workflows (`ci.yml`, `release.yml`) to `node24`-compatible majors (`actions/checkout@v7`, `actions/upload-artifact@v7`, `actions/download-artifact@v8`, `softprops/action-gh-release@v3`), eliminating all Node.js 20 deprecation warnings.
- Updated `mcp` tool documentation and schema descriptions to clarify that `chunk_tokens` is a soft budget (single oversized code blocks, tables, or paragraphs stay intact with a warning).

### Fixed

- `sniffer`: Fixed a potential panic when slicing leading multi-byte UTF-8 characters during format sniffing.
- `json` emitter: Ensured `JsonEmitter::emit` reflects `report.truncated` and `report.char_count` consistently under `max_output_chars` truncation.

## [0.1.1] - 2026-12-27

**Summary**: Fixes first-install friction on Windows PowerShell 5.1 (`Set-StrictMode` / API rate limits) and eliminates common CJK spacing, unclosed-backtick link stripping, and PDF edge page-number / sentence-heading artifacts.

### Fixed

- `install.ps1`: Resolve `/releases/latest` via `HttpWebRequest` with `AllowAutoRedirect = $false` instead of `Invoke-WebRequest -MaximumRedirection 0`, fixing PowerShell 5.1 `PropertyNotFoundStrict` failures under `Set-StrictMode` and avoiding unauthenticated GitHub API rate limits; guard `Response`, `Headers`, and `tag_name` property lookups.
- `cn_format`: Remove redundant ASCII spaces before closing CJK punctuation (`，。、；：！？）】》”’`) inside prose segments while preserving leading line indentation, newlines, and protected URL trailing spaces.
- `strip_links`: Match same-length inline backtick spans instead of toggling a boolean flag, preventing unclosed backticks from locking the rest of the line and protecting double-backtick spans.
- `pdf`: Conservatively drop high-confidence edge standalone page-number paragraphs (exact current page number, dashed variants, or explicit `第 X 页` / `Page X` / `X / Y` labels) on multi-page PDFs without touching mid-page code line numbers, and demote sentence-like misdetected headings ending with `。`, `；`, or `，`.

## [0.1.0] - 2026-12-27

**Summary**: Delivers the initial pure-Rust, zero-Python, zero-ONNX document-to-Markdown CLI and `stdio` MCP Server across 7 offline formats, running 14 small-sample batches ~60.1x faster incl. process startup (~33.4x warm) with ~5.0x lower peak RSS than Python `markitdown 0.1.10`.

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
