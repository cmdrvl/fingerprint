# fingerprint

![fingerprint: deterministic file classification. A painterly dashboard listing twelve unknown files on the left and four versioned fingerprint definitions in the middle (argus_dcf_v1, 10K_filing_v2, rent_roll_v3, lease_abstract_v1). Classification results on the right map nine files to a definition with a checkmark and stamp three as Unknown in amber. The expanded argus_dcf_v1 detail shows three exact-match assertions. Attestation reads: Deterministic. Binary. Reproducible. On the record.](docs/images/fingerprint.webp)

> *Either the file matches the definition, or it doesn't. No probabilities.*

<div align="center">

[![CI](https://github.com/cmdrvl/fingerprint/actions/workflows/ci.yml/badge.svg)](https://github.com/cmdrvl/fingerprint/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)
[![GitHub release](https://img.shields.io/github/v/release/cmdrvl/fingerprint)](https://github.com/cmdrvl/fingerprint/releases)

**Know what your files are, not just that they exist.**

```bash
brew install cmdrvl/tap/fingerprint
```

</div>

> **Try `fingerprint` offline in your browser:** Walk through the interactive 4-step demo and copy-ready Claude Artifact prompt at **[cmdrvl.com/tools/fingerprint/](https://cmdrvl.com/tools/fingerprint/)** (zero uploads, works offline) · Browse all 17 interactive CLI demos at **[cmdrvl.com/tools/](https://cmdrvl.com/tools/)**.

---

You have 100,000 files in a data room. You've hashed them — you know the bytes are identical to yesterday. But *what kind* of file is `model_v3_FINAL.xlsx`? Is it an Argus DCF model, a rent roll, a debt schedule, or a blank template someone forgot to delete? The filename doesn't tell you. The extension doesn't tell you. The hash tells you the bytes haven't changed, but not what those bytes mean.

**fingerprint opens each file, runs versioned assertions against its structure, and tells you exactly what it is — or tells you it doesn't know.**

A fingerprint is a set of deterministic assertions that encode domain knowledge. "This file has a worksheet called Assumptions. Cell A3 says Market Leasing Assumptions. The data range A3:D10 is fully populated. Therefore: this is an Argus model, version 1." That knowledge is versioned, testable, and compiled to Rust. Match or no match — never "87% confident."

Spreadsheet fingerprints use `format: xlsx` for both modern `.xlsx` and legacy `.xls` Excel workbooks.

For messy CSV exports, `fingerprint peek` gives downstream profile tooling a safe look at row shape without exposing cell content:

```bash
fingerprint peek vendor-export.csv --json --suggest
```

The output is a single `fingerprint.peek.v0` JSON object with row indexes, column counts, type counts, length buckets, delimiter confidence, and optional pre-parse suggestions. It never emits raw cell values; witness records contain metadata and hashes only.

---

## What makes this different

### It learns from your documents

Point fingerprint at a folder of example files and it writes the assertions for you.

```bash
fingerprint infer ./cbre-appraisals/ --format markdown \
  --id cbre-appraisal.v1 --out cbre.fp.yaml
```

The infer engine observes structural facts across every document in the corpus — which headings always appear, which tables are always present, which text patterns recur — then emits a `.fp.yaml` definition with confidence annotations. It uses hybrid BM25 + semantic search (384-dim hash embeddings, deterministic, fully local, no GPU) to find invariant patterns and deduplicate boilerplate.

Same inputs, same frankensearch version, same output. Every time.

If you already know what fields you need but have only one example document, use **schema-driven infer** instead:

```bash
fingerprint infer-schema --doc appraisal.md \
  --fields fields.yaml --id cbre-appraisal.v1 --out cbre.fp.yaml
```

Where `fields.yaml` is:
```yaml
- name: as_of_date
  value: "June 15, 2024"
- name: cap_rate
  value: "6.25%"
- name: net_sf
  value: "125,000 SF"
```

Fingerprint locates each field value via hybrid search, finds the nearest stable anchor (heading, label, table header), and generates both the assertion and the extraction rule. One document in, production fingerprint out. For PDF inputs, pass pre-extracted markdown with `--text-path appraisal.md`.

### Chained fingerprints and routed families

The shipped HTML rollout uses chaining to resolve mutually exclusive document families under one structural parent. A BDC filing's schedule of investments is always "a schedule of investments", but the family-specific layout still matters for extraction, content hashing, and downstream routing.

Chained fingerprints model this directly:

```yaml
# Parent: identifies the shared schedule family
fingerprint_id: bdc-soi.v1
format: html
assertions:
  - heading_exists: "Schedule of Investments"
  - dominant_column_count: { count: 5, tolerance: 1 }
  - header_token_search:
      tokens: ["(?i)cost", "(?i)fair value"]
      min_matches: 1

---
# Child: Ares-like schedule family
fingerprint_id: bdc-soi-ares.v1
parent: bdc-soi.v1
format: html
assertions:
  - dominant_column_count: { count: 6, tolerance: 1 }
  - header_token_search:
      tokens: ["(?i)investment", "(?i)business description", "(?i)coupon"]
      min_matches: 2
extract:
  - name: opening_schedule
    type: table
    anchor_heading: "(?i)schedule of investments"
content_hash:
  algorithm: blake3
  over: [opening_schedule]

---
# Child: BlackRock-like schedule family
fingerprint_id: bdc-soi-blackrock.v1
parent: bdc-soi.v1
format: html
assertions:
  - dominant_column_count: { count: 6, tolerance: 1 }
  - header_token_search:
      tokens: ["(?i)issuer", "(?i)instrument", "(?i)amortized cost"]
      min_matches: 2
```

```bash
# Parent first, then routed children in deterministic order
printf '%s\n' '{"version":"hash.v0","path":"tests/fixtures/html/bdc_soi_ares_like.html","extension":".html","bytes_hash":"blake3:test","tool_versions":{"hash":"0.1.0"}}' \
  | FINGERPRINT_DEFINITIONS=rules fingerprint --no-witness \
      --fp bdc-soi.v1 \
      --fp bdc-soi-ares.v1 \
      --fp bdc-soi-blackrock.v1 \
      --fp bdc-soi-bxsl.v1 \
      --fp bdc-soi-pennant.v1 \
      --fp bdc-soi-golub.v1
```

Run mode still applies **first-match-wins** at the root fingerprint level in CLI order. For routed HTML families, put the shared parent first and then list all children in a stable order so `--diagnose` output and family-matrix artifacts stay deterministic. Child order does **not** break ties: if multiple children match, the record is marked `child_routing.status = "ambiguous"` and the process returns exit `1` so routing drift is visible instead of silently picking a winner.

Every evaluated child still appears in the `children` array. The parent payload also includes a `child_routing` summary with `selected`, `no_child_match`, or `ambiguous`, plus `matched_child_fingerprint_ids` and `selected_child_fingerprint_id` when exactly one family route wins.

HTML support and the four HTML-only assertions land in the `v0.5.x` release line. Older binaries reject these definitions during compile/validation instead of silently falling back. In this repository's current compile surface, unknown assertion keys return `E_UNKNOWN_ASSERTION`; unsupported or too-old format support validates as `E_INVALID_YAML`.

### It tells you what went wrong

When assertions fail, most tools say "no match." Fingerprint says *why*, and shows you what the document actually contains:

```bash
vacuum /data | hash | fingerprint --fp cbre-appraisal.v1 --diagnose
```

```json
{
  "name": "heading_regex_rent_roll",
  "passed": false,
  "detail": "No heading matched '(?i)rent roll'",
  "context": {
    "headings_found": ["Property Description", "Income Capitalization Approach", "RENT ROLL SUMMARY"],
    "nearest_match": "RENT ROLL SUMMARY"
  }
}
```

The `context` field shows every heading in the document and the closest match to what you were looking for. Your regex said `rent roll` but the document says `RENT ROLL SUMMARY` — now you know exactly what to fix. With `--diagnose`, all assertions are evaluated even if earlier ones fail, so you see the full diagnostic picture in one pass.

In run mode, `--diagnose` also adds a `fingerprint.diagnostics` block when there was a near-miss or first-match short-circuit. That block records attempted fingerprint IDs in evaluation order, the first failed assertion summary for each failed attempt, and `short_circuited_fingerprint_ids` when a winning match prevented later compatible fingerprints from running.

### Run YAML directly — no compile step

Drop a `.fp.yaml` file into the definitions directory and fingerprint runs it immediately:

```bash
# After infer generates your YAML, just install it
mkdir -p ~/.cmdrvl/config/fingerprint/definitions/
cp cbre-appraisal.fp.yaml ~/.cmdrvl/config/fingerprint/definitions/

# Run it — no compilation needed
vacuum /data | hash | fingerprint --fp cbre-appraisal.v1
```

The runtime evaluates DSL assertions directly. Same assertions, same results, same `--diagnose` output. This is the fastest path from `infer` output to tested fingerprint — iterate on the YAML, re-test, repeat. Override the definitions directory with `FINGERPRINT_DEFINITIONS=/path/to/dir`.

### Compile to Rust for production

When the fingerprint is stable, compile it for native performance:

```bash
fingerprint compile argus-model.fp.yaml --out fingerprint-argus-model-v1/
cargo install --path fingerprint-argus-model-v1/
fingerprint --list   # Now shows argus-model.v1
```

The compiler is deterministic — same YAML always produces the same Rust source. The compiled crate embeds `source_hash` (BLAKE3 of the canonical YAML) and `compiler_version` for provenance. Domain experts write YAML; the Rust compiler catches structural errors; the runtime gets native performance.

For cases the DSL can't express, write Rust directly against the `Fingerprint` trait. Both modes produce the same runtime artifact.

---

## Deterministic assertions across every document structure

Fingerprint doesn't just check filenames and magic bytes. It understands the internal structure of spreadsheets, HTML, PDFs, markdown, plain text, and JSON/JSONL (`json_path_exists`, `json_path_type`, `json_array_len`, `json_keys_include`, `json_record_count`; see `docs/DSL_REFERENCE.md`).

### Spreadsheet assertions (Excel `.xlsx` / `.xls`, CSV)

| Assertion | What it checks |
|-----------|---------------|
| `sheet_exists` | Worksheet with this name exists |
| `sheet_name_regex` | Any worksheet name matches pattern (with optional `bind` to capture the name for reuse) |
| `cell_eq` | Cell contains exact value |
| `cell_regex` | Cell matches pattern |
| `range_non_null` | All cells in range are populated |
| `range_populated` | At least N% of cells non-empty |
| `sheet_min_rows` | Sheet has minimum data rows |
| `column_search` | Search a column range for a pattern — finds header rows at unknown positions |
| `header_row_match` | Find the row where N cells match column name patterns simultaneously |
| `sum_eq` | Sum of range equals expected value or cell reference |
| `within_tolerance` | Numeric value within declared bounds |

### Structured content assertions (HTML, PDF, Markdown, Text)

| Assertion | What it checks |
|-----------|---------------|
| `heading_exists` | Document contains heading with this text |
| `heading_regex` | Any heading matches pattern |
| `heading_level` | Heading exists at specific level (H1, H2, etc.) |
| `text_contains` | Exact text found anywhere in document |
| `text_regex` | Pattern matches anywhere |
| `text_near` | Pattern matches within N characters of an anchor — bidirectional |
| `section_non_empty` | Section under heading has content |
| `section_min_lines` | Section has minimum line count |
| `table_exists` | Table found under heading |
| `table_columns` | Table has columns matching these patterns |
| `table_shape` | Table has expected column count and inferred types (string, number, currency, date) |
| `table_min_rows` | Table has minimum data rows |
| `page_count` | PDF has expected page range (structural, no OCR) |
| `metadata_regex` | PDF metadata field (author, title, creator) matches pattern |

### HTML-specific structural assertions

| Assertion | What it checks |
|-----------|---------------|
| `header_token_search` | HTML table header rows contain the expected token regexes, with optional page/index targeting |
| `dominant_column_count` | The dominant HTML table width across early pages matches the expected layout |
| `full_width_row` | HTML tables contain full-span classification rows such as industry or asset-class separators |
| `page_section_count` | `<section data-page-number>` or equivalent page partitions stay within expected bounds |

### HTML selector assertions

| Assertion | What it checks |
|-----------|---------------|
| `node_exists` | CSS selector matches at least one DOM node |
| `node_count` | CSS selector match count stays within `min`/`max` bounds |
| `node_text_regex` | Text of selected DOM nodes matches a regex at least `min_matches` times |
| `attr_regex` | Attribute value on selected DOM nodes matches a regex at least `min_matches` times |

HTML fingerprints can also use selector-anchored `type: region` extracts. Each
region starts at an `anchor_selector` match, ends before the next
`stop_selector` match, and emits only bounds/indices:
`anchor_selector`, `stop_selector`, `start_line`, `end_line`, `table_indices`,
`page_span`, `byte_offsets`, and `as_of`. `byte_offsets` is a best-effort raw
HTML `[start,end)` span and is `null` when the source node cannot be located
deterministically. `table_indices` indexes raw DOM `<table>` elements in
document order within the bounded region, independent of the frozen normalized
table model. Multiple anchor matches emit `{ "regions": [...] }` in document
order.

### Universal

| Assertion | What it checks |
|-----------|---------------|
| `filename_regex` | File basename matches pattern — the cheapest possible pre-filter |

Every assertion is deterministic. Every assertion produces structured context on failure. Every assertion is independently testable.

---

## Real-world: CMBS watchlist files

CMBS Excel workbooks from different servicers have different sheet names (`Watchlist`, `Servicer Watch List`, `Watchlist (2)`), different header row positions (row 4, 9, 11, or 12), and different column naming conventions. Filename conventions break constantly. Manual inspection doesn't scale.

```yaml
fingerprint_id: cmbs-watl.v1
format: xlsx

assertions:
  - name: watl_sheet_present
    sheet_name_regex:
      pattern: "(?i)watch\\s?list|WATL"
      bind: "watl_sheet"           # Capture whichever sheet name matched

  - name: has_header_row
    header_row_match:
      sheet: "{{watl_sheet}}"       # Reuse the bound name
      columns:
        - pattern: "(?i)loan.*id|trans.*id"
        - pattern: "(?i)balance|upb"
        - pattern: "(?i)status|watch.*code"
      min_matches: 2
      search_rows: 1..20            # Header could be anywhere in first 20 rows
```

The `bind` feature captures the actual sheet name that matched, so downstream assertions reference it without hardcoding. `header_row_match` solves the "header row at unknown position" problem — it searches a range of rows for one where multiple cells match column name patterns simultaneously. This handles real-world vendor variability that breaks every other approach.

---

## Pipeline native

Fingerprint is the third tool in the epistemic spine stream pipeline:

```
vacuum  -->  hash  -->  fingerprint  -->  lock  -->  pack
(scan)      (hash)     (recognize)      (pin)      (seal)
```

Each tool reads JSONL from stdin, enriches it, and emits JSONL to stdout.

```bash
# Fingerprint a data room and lock the result
vacuum /data/models/ | hash | fingerprint --fp argus-model.v1 \
  | lock --dataset-id "models-q4" > models.lock.json

# Stack fingerprints: specific first, general fallback
vacuum /data/ | hash | fingerprint --fp argus-model.v1 --fp xlsx.v0 --fp csv.v0

# Full pipeline with evidence sealing
vacuum /data/dec/ | hash | fingerprint --fp csv.v0 \
  | lock --dataset-id "dec-delivery" > dec.lock.json
pack seal dec.lock.json --note "December delivery" --output evidence/dec/
```

Every run is recorded in the ambient witness ledger (`~/.cmdrvl/state/witness/witness.jsonl`) as an append-only, content-addressed local receipt. On first run, legacy `~/.epistemic/witness.jsonl`, `~/.fingerprint/trust.yaml`, and `~/.fingerprint/definitions/` paths are copied into the canonical `~/.cmdrvl` layout with migration/deprecation JSONL records.

---

## Working with PDFs

Fingerprint checks PDF structure (page count, metadata) natively via `lopdf`. For content assertions — headings, sections, tables — pair it with a local document extractor like Docling:

```bash
# Step 1: Extract markdown from PDFs (runs fully local, no data leaves machine)
docling --input-dir /data/appraisals/ --to md --output /data/appraisals/

# Step 2: Inject text_path and fingerprint
vacuum /data/appraisals/ --ext pdf \
  | hash \
  | jq -c '. + {"text_path": (.path | sub("\\.pdf$"; ".md"))}' \
  | fingerprint --fp cbre-appraisal.v1

# Step 3: With chained fingerprints for granular extraction
vacuum /data/appraisals/ --ext pdf \
  | hash \
  | jq -c '. + {"text_path": (.path | sub("\\.pdf$"; ".md"))}' \
  | fingerprint \
      --fp cbre-appraisal.v1 \
      --fp cbre-appraisal.v1/rent-roll.v1 \
      --fp cbre-appraisal.v1/income-cap.v1
```

Markdown normalization is built in — Setext-to-ATX heading conversion, bold-as-heading detection (Docling artifact), whitespace normalization, table pipe alignment — so the same logical content produces the same structural parse regardless of which extractor produced it.

| Extractor | Quality | Tables | Local | Notes |
|-----------|---------|--------|-------|-------|
| **Docling** (recommended) | High | Excellent | Yes | 258M VLM, structured markdown/JSON |
| `llm_aided_ocr` | High | Good | Depends on backend | Tesseract + LLM correction |
| `pdftotext` | Low | None | Yes | Plain text only; `format: text` fallback |

---

## Performance

From benchmark suite on the actual codebase:

| Operation | Throughput |
|-----------|-----------|
| Sheet exists assertion | 126-144 us |
| Cell equality assertion | 156-164 us |
| Text contains assertion | 214-262 ns |
| Single record pipeline | 4.5 us |
| Batch pipeline (100 records) | 212K records/sec |
| Registry scaling (50 fingerprints) | 10.3M lookups/sec |
| Markdown normalization | 8.5 MiB/sec |

Parallel processing is bounded by available CPUs (`--jobs <N>` to override). Output order always matches input order regardless of processing order.

---

## Installation

### Homebrew (recommended)

```bash
brew install cmdrvl/tap/fingerprint
```

### Shell script

```bash
curl -fsSL https://raw.githubusercontent.com/cmdrvl/fingerprint/main/scripts/install.sh | bash
```

### From source

```bash
cargo build --release
./target/release/fingerprint --help
```

---

## CLI Reference

HTML region definitions can set `stop_scanning_at_selector` and
`stop_scanning_at_text_regex` to find the first document fence. Without a
selector, the regex searches rendered text blocks outside tables. The default
`fence_mode: partition` tags regions `before_fence` or `after_fence`.
`fence_mode: truncate` stops extraction at the fence. Set
`emit_anchor_text: true` to include normalized anchor text independently of
the fence.

### Run mode (default)

Stream enrichment — reads JSONL, tests each record against fingerprints, emits enriched records.

```bash
fingerprint [<INPUT>] [OPTIONS]
```

| Flag | Type | Default | Description |
|------|------|---------|-------------|
| `--json` | flag | | Accepted as structured-output intent; run-mode output is already JSONL |
| `--robot-triage` | flag | | Emit one machine-readable triage report without reading input |
| `--fp <ID>` | string | required | Fingerprint ID to test (repeatable, first match wins) |
| `--list` | flag | | List all available fingerprints and exit |
| `--diagnose` | flag | | Show full diagnostic context on assertion failures |
| `--jobs <N>` | integer | CPU count | Parallel workers |
| `--no-witness` | flag | | Suppress witness ledger recording |
| `--describe` | flag | | Print `operator.json` to stdout |
| `--schema` | flag | | Print JSON Schema to stdout |
| `--progress` | flag | | Emit structured progress JSONL to stderr |
| `--version` | flag | | Print version and exit |

### Compile mode

```bash
fingerprint compile <YAML> --out <DIR> [--check]
```

Compiles a `.fp.yaml` definition to a Rust crate implementing the `Fingerprint` trait. `--check` validates without generating code.

### Infer mode

```bash
# Learn from a corpus of examples
fingerprint infer <DIR> --format <FORMAT> --id <ID> --out <FILE> \
  [--min-confidence <FLOAT>] [--no-extract]

# Learn from one document + known field values
fingerprint infer-schema --doc <FILE> [--text-path <FILE>] --fields <YAML> --id <ID> --out <FILE>
```

For spreadsheet corpora, `--format xlsx` covers both `.xlsx` and `.xls` inputs; `--format xls` is accepted as a convenience alias and still emits `format: xlsx` fingerprints.

### Peek mode

```bash
fingerprint peek <FILE> [--rows N] [--sheet NAME|INDEX] [--json] [--suggest] [--no-witness]
```

**Workbooks (`.xlsx`, `.xlsm`, `.xls`):** peek reports the same zero-retention row shapes for one sheet (`--sheet` by name or 0-based index; default the first), plus a `sheets` list with each sheet's `id` (an ordinal ref, see Name redaction; `name` only with `--explicit`), `rows`, `columns`, `first_row` and `first_column` (the used range). Row numbers are Excel row numbers, so `header_at_row`/`data_starts_at` can be read straight off the spreadsheet; classes come from Excel types (numbers, booleans, dates) and cell text is classified in-process but never emitted (no values, no header text). `columns[]` gives a per-column type distribution over the inspected DATA rows (those from `summary.data_starts_at` on, within `--rows`): `column` letter, `cell_type_counts`, `dominant_class`, `null_count`/`null_rate` and `type` in `profile inspect`'s words (`integer`/`number`/`boolean`/`text`/`unknown`; dates are `text`; counts only, no header text). `sheet_flags` reports the selected sheet's `merged` ranges (`ranges`, `cells` covered, `ranges_in_inspected_rows`) and `formula_cells` (a count: no formula text is read into the report). A formula without a cached result reads as an empty cell, so such a column is `unknown`. A workbook has no delimiter, so `delimiter` is absent. Calamine reads one sheet at a time, so memory is O(largest sheet), not O(rows inspected); the witness hash still covers the whole file. An unknown `--sheet` refuses with `reason: sheet_not_found` and a `sheet_count` (the names only with `--explicit`).

**Parquet (`.parquet`):** footer only (no column chunk is read): `rows_total`, `row_groups` (count, rows min/max), `columns_total`, and per leaf column its `physical_type`, `logical_type`, `repetition`, definition/repetition levels, `compression` and `null_count` (null when a row group has no statistics), plus a `summary` of type counts and nested columns. A column is identified by `id` (an ordinal ref in column order, or a keyed marker; see Name redaction); `--explicit` adds `name` and the file's key/value metadata KEYS. Metadata values and min/max statistics are never emitted.

**JSON and JSONL (`.json`, `.jsonl`, `.ndjson`):** the schema tree of the first `--rows` records (a `.json` array contributes its first elements, a `.json` object is one record): per field path (`$.a.b`, `$.list[]`) the number of records it appears in, `presence_rate` and counts by JSON type (`string`, `integer`, `number`, `boolean`, `null`, `array`, `object`). Fields are listed in FILE order (first appearance of each path, not name order) and identified by `id` (an ordinal ref, or a keyed marker); `--explicit` adds the `path` (key names). Never a value. Up to 500 distinct paths and 8 levels deep are followed (`fields_truncated` says when more exist). Lines that are not JSON are counted (`invalid_lines`, `first_invalid_line`) and never quoted. `.jsonl` streams the first lines only; a `.json` document is parsed whole and refused over 256 MiB.

**XML (`.xml`):** the element-path skeleton from the streaming index (one pass over the whole file, memory O(distinct paths)): `root` (`id`, `namespace_id`), `element_count`, `paths_total`, `max_depth`, and per element path its `depth`, `count`, `repeating` (more elements than its parent has), `leaf` and `attribute_names` (a count). `summary.record_candidates` lists the repeating non-leaf paths (the record elements) with their `count` and number of `leaf_children`. Elements are identified by `id` (an ordinal ref, or a keyed marker) and listed by depth then first appearance in the document (never by name); `--explicit` adds the paths, the root name and the namespace URI. No text and no attribute value is ever read into the report. Malformed XML refuses with the byte position only.

**HTML (`.html`, `.htm`):** the DOM's structural skeleton, with no text: `headings` (each `<h1>`-`<h6>`: `id`, `level`, `text_length_bucket`, `tables_in_region`), `tables` (per `<table>`: `rows`, `columns_max`, `columns_modal`, `header_rows`, `colspan_cells`, `rowspan_cells`, `full_width_rows`, `nested_tables`, a `row_width_histogram` and `cell_type_counts`), and a `summary` with `headings_by_level`, `page_sections` (elements with `data-page-number`), `modal_table_columns` and `candidate_regions` (a heading and how many tables follow it before the next heading of the same or a higher level; these are where a `region` extract could anchor). Default output has no element, class or attribute names and no heading text; `--explicit` adds `tags` and `classes` (name to count), never any text. Each heading's `id` is an ordinal ref (equal heading text in one document shares a ref) or, with a key, a keyed marker. Counts are exact; up to 200 headings and tables are listed. The file is parsed whole (refused over 256 MiB).

**PDF (`.pdf`):** structure only, no page content is read: `version`, `encrypted`, `page_count`, `summary.page_sizes` (MediaBox width/height in points and rotation, with page counts; inherited from the page tree), `metadata` (the Info dictionary's KEYS: the PDF specification's standard keys by name in `standard_keys`, any other key as an ordinal ref (or keyed marker) in `other_key_ids`, in the Info dictionary's own order, names only with `--explicit`; never a value) and the bookmark `outline` tree (`summary.outline_entries`, `outline_max_depth`, `outline_top_level`, and per entry `id`, `depth`, `children`, `title_length_bucket`; the `id` is an ordinal ref or keyed marker so equal titles share one, and the title itself is never printed, even with `--explicit`). The outline walk is capped at 5,000 entries and 16 levels (`outline_truncated`). The file is loaded whole by lopdf (already a dependency; no new crate). An invalid or empty PDF refuses.

**Name redaction (default, all formats).** `peek` never prints a column, sheet, heading, element, field-path, PDF metadata-key or outline NAME unless `--explicit` is given. Where it needs to say "the same name again" it prints an `id`, and the id is never a hash of the name:

- **Ordinal refs (default):** `redacted:ref:c1` (column), `s1` (sheet), `h1` (heading), `p1` (element or JSON path), `k1` (PDF metadata key), `o1` (outline title), `n1` (namespace), numbered in the order the names first appear in the FILE (document, column, sheet or key order), never in name order. Equal names inside one output share a ref; each kind is numbered separately. A ref reveals only the equality pattern inside that one output; refs are not comparable across files. Output is byte-identical when the same file is peeked again. Nothing here can be guessed from a dictionary (an earlier version printed `blake3:` prefixes of the names, which `printf %s loan_id | b3sum` reversed; those ids are gone, with no opt-in to bring them back).
- **Keyed markers (opt-in):** set `FINGERPRINT_REDACTION_KEY` (at least 16 bytes) and every id becomes `redacted:hmac-sha256:<32 hex>`: the first 128 bits of `HMAC-SHA256(key, "<kind>" NUL "<name>")` with `<kind>` one of `column`, `sheet`, `heading`, `path`, `metadata_key`, `outline`, `namespace` (domain separation: the same spelling as a column and as a JSON path gives two markers, so kinds cannot be correlated). The marker is stable across files and runs for whoever holds the key, which is the correlation feature (the same `loan_id` column in two files), and unguessable without it. A set-but-empty or shorter key refuses with `E_REDACTION_KEY_INVALID` and exit 2 (`detail`: `env`, `reason` = `empty` or `too_short`, `min_bytes`), for every format; it never falls back to ordinal refs. The key is never printed to stdout or stderr, never written to the witness ledger, and `fingerprint doctor` reports only whether a usable key is configured.
- **What a key holder can and cannot learn.** The holder can tell that two names of the same kind in different outputs are equal, and can test whether a candidate name is present by computing its marker. Neither the holder nor anyone else can read a name out of a marker. Text lengths (bucketed), counts, depths and types are not redacted, and a marker is not anonymity against someone who holds the key and the candidate names.
- Sheet names used to be printed by default; they now follow the same rule (`--sheet NAME` still selects by name, and the `sheet_not_found` refusal lists names only with `--explicit`, otherwise a `sheet_count`). `--explicit` adds names and never text or values (a heading's or outline title's text is never printed, even with `--explicit`). `redaction` in the result says `ordinal` or `keyed`.

**`--view brief`:** drops the per-row (`rows`), per-column (`columns`), per-field (`fields`), per-path (`paths`) and per-sheet (`sheets`) arrays and marks the result `"view": "brief"` with `omitted` naming what was dropped; everything else (format, dialect, counts, summary, suggestions, at most 5 record candidates) stays. Its envelope is under 2,000 bytes (about 500 tokens) for every format on the repo's fixtures, enforced by a test, and the witness hashes the brief that was printed.

**Shared vocabulary with `profile inspect`.** The two commands answer different questions: `peek` reports row SHAPES before parsing (it works on messy files; it never reads past the rows it reports), `profile inspect` reports column STATS after parsing. They share these names, and a test (`tests/peek.rs`, snapshot in `tests/fixtures/peek/inspect_vocabulary.json`) pins them:

| Concept | `profile inspect` | `fingerprint peek` |
|---------|-------------------|--------------------|
| format | `format` (`csv`, `tsv`, `xlsx`, `parquet`, `jsonl`) | `format` (same, plus `json`) |
| delimiter / dialect | `dialect.name`, `dialect.delimiter` (`,`, `\t`, `none`) | `dialect.name`, `dialect.delimiter` (same values; `dialect.confidence` is peek-only; the older `delimiter` object is kept) |
| total data rows | `row_count` | `row_count` for Parquet (exact, from the footer; `rows_total` kept). CSV/TSV/XLSX/JSON have none: peek reads a prefix (`rows_observed` = rows inspected) |
| column count | `column_count` | `column_count`: Parquet exact; CSV/TSV/XLSX the modal row width of the inspected rows (`summary.modal_column_count`) |
| header row | `suggestions.header_row` | `summary.header_row` (= `summary.header_at_row`, profile pre_parse's key) |
| preamble rows | `suggestions.preamble_rows` | `summary.preamble_rows` |
| column name | `columns[].name` | `columns[].name` with `--explicit` (Parquet); otherwise `id`: an ordinal ref `redacted:ref:cN` in column order, or `redacted:hmac-sha256:<32 hex>` with `FINGERPRINT_REDACTION_KEY` (bd-zwx; the old blake3 prefix is gone) |
| column type | `columns[].type`: `integer`, `number`, `boolean`, `text`, `unknown` | Parquet `columns[].type`: the same words (dates and timestamps are `text`, as the shared tabular reader renders them); exact types stay in `physical_type`/`logical_type` |

Deliberately NOT unified: peek's per-ROW cell classes (`cell_type_counts`: `empty`, `text`, `numeric`, `date`, `boolean`, `mixed`) describe cells before any column is known, and `numeric` is the union of inspect's `integer` and `number`; JSON field types use JSON's own words (`string`, not `text`). Peek's other fields (`rows_requested`, `rows_observed`, `summary.*`, `rows[]`, `fields[]`, `suggestions.profile_pre_parse`) have no inspect counterpart.

Peek streams: it reads only the first `--rows` lines (plus the first 25 non-blank lines for the delimiter guess), so a 100 MB file costs the same as a small one; the witness record, when enabled, still hashes the whole file in 64 KiB chunks. A line longer than 1 MiB is truncated for shape purposes (it is a `paragraph` either way) and reported as `truncated_lines`. Text that is not UTF-8 is refused only if it is inside the inspected rows. Binary containers (`.xlsx`, `.xls`, `.parquet`, `.pdf`, `.zip`, ...) are refused up front with `E_BAD_INPUT` and `detail.reason: "format_not_applicable"`.

Peek mode is read-only. It inspects CSV-like row shape and emits metadata only, so agents can decide whether a file needs preamble skipping, multi-row headers, or units-row handling before calling `profile slice`.

| Flag | Type | Default | Description |
|------|------|---------|-------------|
| `--rows <N>` | integer | 50 | Maximum physical rows to inspect |
| `--json` | flag | on | Accepted for consistency; output is always JSON |
| `--suggest` | flag | | Include `profile_pre_parse` suggestions |
| `--no-witness` | flag | | Suppress witness ledger recording |

### Materialize mode (document → clean table)

```bash
fingerprint materialize watchlist.xlsx --fp cmbs-watl.v2 --extract watl_table --out watl.parquet [--format csv|jsonl|parquet]
```

Real data rooms are messy workbooks (header on row 11, a bound sheet name like `{{watl_sheet}}`, footnotes). `materialize` projects a matched `extract:` section into a clean rectangular table that `shape`, `rvl`, `verify` and `profile slice` read directly, plus `<out>.provenance.json` pinning the source `bytes_hash`, the fingerprint id and the `source_hash` of its exact `.fp.yaml`, the projection `content_hash` (blake3 of the canonical CSV rendering, the same for every output format), the exact locator (bound sheet name, A1 range, header row) and what was skipped.

Supported today: a `range` extract on an XLSX/XLS workbook, and a `region` extract on an HTML page (below). For XLSX, the first row of the range is the header row (so the YAML names the header-anchored range); fully empty rows inside the range are skipped and counted; `sheet: $name` resolves to the sheet a `sheet_name_regex` assertion bound. Cells render canonically (dates `YYYY-MM-DD` or `YYYY-MM-DDTHH:MM:SS`, integral numbers without `.0`, shortest round-trip floats); every value is text. An empty cell is `""` in CSV and null in JSONL and Parquet. It does **not** normalize headers, strip units or scope keys: pipe the output into `profile slice`.

Outputs are byte-deterministic (CSV `\n` line ends; Parquet uncompressed with no statistics or timestamps). It fails closed with exit `2`, a typed refusal envelope and nothing written: `E_NOT_MATCHED`, `E_AMBIGUOUS_ROUTING` (more than one child fingerprint matches), `E_UNKNOWN_FP`, `E_UNKNOWN_EXTRACT`, `E_EXTRACT_UNSUPPORTED`, `E_PROJECTION` (empty or duplicate header, Excel error cell, bad range), `E_OUT_EXISTS` (it never overwrites), `E_IO`. Refusals name coordinates and counts, never cell values. **HTML `region`:** every `<table>` the region covers (its `table_indices`) is projected, first row = header. Later tables whose header row is identical (a schedule continued over pages) contribute only their data rows; a table with a different header refuses (one region must be one schedule). A full-width row (one cell spanning every column: an industry or classification label such as "Software") is not data; it is carried into a leading `_group` column on the rows after it, so nothing is dropped and nothing is guessed (the column exists only when the region has such rows). Cell text has whitespace collapsed (non-breaking spaces included) and is otherwise raw (`$6,100` stays `$6,100`; `profile slice` normalizes). Short rows are padded and counted (`padded_rows`); `rowspan`, nested tables, rows wider than the header, and empty or duplicate header cells refuse. The provenance locator pins `table_indices`, the region's `byte_offsets` in the source file, line span and page span. **XML `records`:** an extract `type: records` with `record_path: /assetData/assets` (and optional `columns:`) projects one row per record element. Columns are the record's direct leaf children (all of them in first-seen order, or the `columns` you list, in that order); an optional child absent from a record is an empty cell. Nested or repeated children (for example the `property` elements inside each ABS-EE asset) are not flattened: they are left out and counted by name in the sidecar's `skipped.nested_children`, or refused when you name them in `columns`. A leaf repeated inside one record refuses (it has no single value). The sidecar locator pins `record_path`, `record_count` and the byte span of the records in the source file. Free text is kept exactly (a comment's internal spacing included). Not yet: HTML `table` (heading-anchored) extracts.

### Match mode (no pipes)

```bash
fingerprint match ./dataroom/ --fp cmbs-watl.v1 --fp csv.v0 [--diagnose] [--view full|brief|delta] [--since PREV.jsonl]
```

Match mode replaces `vacuum <DIR> | hashbytes | fingerprint --fp ...` for a handful of files or one data room. It walks the PATHs itself (files only, directories recursively, hidden files included, symlinks not followed, results sorted by path and de-duplicated), hashes each file with blake3 in-process, and runs the same pipeline as piped mode: the default `--view full` emits the same `fingerprint.v0` JSONL records and the same exit codes (`0` all matched, `1` partial, `2` refusal). An unreadable file becomes a skipped record with a `fingerprint` warning (outcome partial). Piped manifest mode is unchanged.

| View | Output |
|------|--------|
| `full` (default) | per-file `fingerprint.v0` JSONL |
| `brief` | one bounded object (`fingerprint.brief.v0`): counts (matched / unmatched / ambiguous / skipped), per-family breakdown (top 10), top 5 failed assertions with `nearest_match`, `refs.output_hash` of the full view |
| `delta --since PREV` | one object (`fingerprint.delta.v0`) comparing to a previous `--view full` output by path: `newly_matched`, `regressed`, `changed_family`, `content_changed`, `new_files`, `removed_files`, exact counts, at most 5 paths per bucket |

`--view` never changes the exit code. Not yet done: bare `fingerprint <PATH>` shorthand when stdin is a TTY (use `match`).

### Struct-check mode

Directory completeness verification — reads `vacuum.v0` JSONL and checks whether directories contain the required files.

```bash
fingerprint struct-check --rules <RULES.sf.yaml> [--input <FILE>]
```

Rules are defined in `.sf.yaml` files:

```yaml
rules:
  - id: monthly-package.v1
    group_by: "*/packages/P*"     # glob matched against directory path
    required:
      - "*.pdf"                    # at least one PDF must be present
      - "*_summary.xlsx"           # a summary spreadsheet
    optional:
      - "*_notes.txt"              # optional notes file
```

Emits `struct-check.v0` JSONL with `complete`, `partial`, or `empty` outcomes per directory group:

```json
{"version":"struct-check.v0","rule_id":"monthly-package.v1","matched_directory":"org/packages/P20240101","outcome":"complete","present":["report.pdf","jan_summary.xlsx"],"missing":[],"unexpected":["draft.docx"]}
```

**S3 completeness checking** — combined with vacuum's `s3-to-vacuum` adapter, verify delivery completeness without downloading a single byte:

```bash
s3-to-vacuum s3://bucket/q3-delivery/ \
  | fingerprint struct-check --rules cre-package.sf.yaml
```

| Exit code | Meaning |
|-----------|---------|
| `0` | All matched directory groups have every required file |
| `1` | At least one group is missing required files |
| `2` | Refusal (invalid rules file, non-vacuum.v0 input, I/O error) |

### Doctor mode

Read-only health and capability reporting for headless agents:

```bash
fingerprint --robot-triage
fingerprint capabilities --json
fingerprint robot-docs guide
fingerprint doctor health
fingerprint doctor health --json
fingerprint doctor capabilities --json
fingerprint doctor robot-docs
fingerprint doctor --robot-triage
```

`fingerprint doctor --fix` is intentionally unavailable in this release. It exits `2` with safe read-only alternatives. Top-level agent surfaces and doctor commands do not write witness ledgers, mutate fingerprint definitions, run network probes, or create `.doctor/` artifacts.

### Exit codes

| Code | Run mode | Compile mode |
|------|----------|--------------|
| `0` | ALL_MATCHED | Compiled successfully |
| `1` | PARTIAL (some unmatched/skipped) | Validation warnings |
| `2` | REFUSAL or CLI error | Malformed YAML or unsupported assertion |

### Refusal codes

| Code | Trigger | Next step |
|------|---------|-----------|
| `E_BAD_INPUT` | Invalid JSONL or missing `bytes_hash` | Run `hash` first |
| `E_UNKNOWN_FP` | Fingerprint ID not found | Check `fingerprint --list` |
| `E_DUPLICATE_FP_ID` | Duplicate ID across providers | Remove duplicate packs |
| `E_UNTRUSTED_FP` | External fingerprint not allowlisted | Add provider to allowlist |
| `E_INVALID_YAML` | YAML parse error (compile mode) | Fix the `.fp.yaml` file |
| `E_UNKNOWN_ASSERTION` | Unrecognized assertion type | Check supported types above |
| `E_MISSING_FIELD` | Required field missing from DSL | Add missing field |
| `E_INVALID_SELECTOR` | Malformed CSS selector in a fingerprint definition | Fix the selector |

Every refusal includes a concrete `next_command` when mechanical recovery is possible.

---

## Output contract

### Match record

```json
{
  "version": "fingerprint.v0",
  "path": "/data/models/deal-123.xlsx",
  "bytes_hash": "sha256:e3b0c44...",
  "fingerprint": {
    "fingerprint_id": "argus-model.v1",
    "fingerprint_crate": "fingerprint-argus",
    "fingerprint_version": "0.3.2",
    "fingerprint_source": "dsl",
    "matched": true,
    "reason": null,
    "assertions": [
      { "name": "assumptions_sheet_exists", "passed": true, "detail": null },
      { "name": "title_cell_correct", "passed": true, "detail": null }
    ],
    "extracted": {
      "market_leasing_assumptions": { "range": "A3:D10", "row_count": 8 }
    },
    "content_hash": "blake3:9f2a..."
  },
  "tool_versions": { "vacuum": "0.1.0", "hash": "0.1.0", "fingerprint": "0.6.2" }
}
```

### Routed child summary

```json
{
  "fingerprint": {
    "fingerprint_id": "bdc-soi.v1",
    "matched": true,
    "child_routing": {
      "status": "selected",
      "matched_child_count": 1,
      "matched_child_fingerprint_ids": ["bdc-soi-ares.v1"],
      "selected_child_fingerprint_id": "bdc-soi-ares.v1"
    }
  }
}
```

### No-match record

```json
{
  "fingerprint": {
    "fingerprint_id": "argus-model.v1",
    "matched": false,
    "reason": "Assertion failed: sheet_exists('Assumptions') - sheet not found",
    "assertions": [
      {
        "name": "assumptions_sheet_exists",
        "passed": false,
        "detail": { "expected": "Assumptions", "found_sheets": ["Sheet1", "Data"] }
      }
    ],
    "content_hash": null
  }
}
```

### Skipped record handling

- **Upstream `_skipped: true`**: Passed through unchanged
- **New skip**: On I/O or parse failure, marked `_skipped: true` with warning appended to `_warnings`

---

## DSL fingerprint authoring

A `.fp.yaml` file is a complete fingerprint definition:

```yaml
fingerprint_id: argus-model.v1
format: xlsx

assertions:
  - sheet_exists: "Assumptions"
  - cell_eq:
      sheet: "Assumptions"
      cell: "A3"
      value: "Market Leasing Assumptions"
  - range_non_null:
      sheet: "Assumptions"
      range: "A3:D10"
  - sheet_min_rows:
      sheet: "Rent Roll"
      min_rows: 10

extract:
  - name: market_leasing_assumptions
    sheet: "Assumptions"
    range: "A3:D10"

content_hash:
  algorithm: blake3
  over: [market_leasing_assumptions]
```

Run it directly (development):

```bash
mkdir -p ~/.cmdrvl/config/fingerprint/definitions/
cp argus-model.fp.yaml ~/.cmdrvl/config/fingerprint/definitions/
vacuum /data/models | hash | fingerprint --fp argus-model.v1
```

Or compile for production:

```bash
fingerprint compile argus-model.fp.yaml --out fingerprint-argus-model-v1/
cargo install --path fingerprint-argus-model-v1/
vacuum /data/models | hash | fingerprint --fp argus-model.v1
```

---

## Agent integration

For the full toolchain guide, see the [Agent Operator Guide](https://github.com/cmdrvl/.github/blob/main/profile/AGENT_PROMPT.md).

```bash
# Agent discovery
fingerprint --robot-triage
fingerprint capabilities --json
fingerprint robot-docs guide

# Self-describing contract
fingerprint --describe | jq '.capabilities.formats'
fingerprint --describe | jq '.options[] | select(.flag == "--diagnose")'
fingerprint --schema | jq '.properties.fingerprint'
fingerprint compile --schema | jq '.properties.format.enum'

# Programmatic workflow
vacuum /data | hash | fingerprint --fp argus-model.v1 --fp csv.v0 > fp.jsonl

case $? in
  0) echo "all matched" ;;
  1) echo "partial"
     jq -s '[.[] | select(.fingerprint.matched == false)] | length' fp.jsonl ;;
  2) cat fp.jsonl | jq '.refusal.code'; exit 1 ;;
esac

cat fp.jsonl | lock --dataset-id "models" > models.lock.json
```

---

<details>
<summary><strong>Witness subcommands</strong></summary>

Every run is recorded to the ambient witness ledger:

```bash
fingerprint witness query --tool fingerprint --since 2026-01-01 --outcome ALL_MATCHED --json
fingerprint witness last --json
fingerprint witness count --since 2026-02-01
```

`query`, `last`, and `count` accept the same optional witness filters: `--tool`, `--since`, `--until`, `--outcome`, and `--input-hash`.

| Exit code | Meaning |
|-----------|---------|
| `0` | Matching records found |
| `1` | No matches |
| `2` | CLI error |

Ledger location: `~/.cmdrvl/state/witness/witness.jsonl` (override with `EPISTEMIC_WITNESS`).

</details>

---

## Spec and development

The full specification is [`docs/PLAN.md`](./docs/PLAN.md). Fingerprint authors
should start with the self-contained [`docs/DSL_REFERENCE.md`](./docs/DSL_REFERENCE.md).
Benchmarks in [`docs/BENCHMARK_BASELINE.md`](./docs/BENCHMARK_BASELINE.md).

### HTML verification surface

The HTML rollout ships with non-interactive verification entrypoints and detailed artifacts:

- `bash scripts/html_verify.sh` runs the local repository verification surface.
- `bash scripts/html_smoke.sh ...`, `bash scripts/html_diagnose.sh ...`, and `bash scripts/html_family_matrix.sh ...` write per-run artifacts under `artifacts/html-e2e/`.
- `bash scripts/selector_region_e2e.sh` verifies selector-addressable region extraction and page-break boundaries, then writes artifacts under `artifacts/html-e2e/region/`.
- `bash scripts/html_parity_audit.sh ...` compares routed family results against a legacy route source and writes mismatch diagnostics under `artifacts/html-e2e/parity/`.
- `bash scripts/soi_parity.sh ...` compares selector-bounded SOI regions against legacy SOI metrics and writes `parity.summary.json` plus mismatches under `artifacts/html-e2e/parity/`.

See [`docs/HTML_VERIFICATION.md`](./docs/HTML_VERIFICATION.md) for the command matrix and artifact layout. The shared harness writes parsed `--progress` events to `stderr.events.json`, `fingerprint.diagnostics` aggregates to `diagnostics.json`, and per-document routing outcomes land in `fixture.summary.jsonl` and `run.summary.json` with fields such as `child_routing_status`, `selected_child_fingerprint_id`, and `ambiguous_route_count`.

### CI gate

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --lib
cargo test \
  --test chained_fingerprint_scenarios \
  --test chained_fingerprints \
  --test content_assertion_edge_cases \
  --test selector_assertions \
  --test normalizer_freeze \
  --test selector_region \
  --test html_parity_audit \
  --test docs_dsl_reference \
  --test infer_mode \
  --test infer_schema_mode \
  --test infer_subcommand \
  --test pipeline_integration \
  --test pipeline_parallel_execution \
  --test pipeline_run_mode \
  --test refusal_path_coverage \
  --test run_mode_pipeline
cargo test --test cli_smoke_surfaces
cargo test --test golden_output_determinism
```

---

## Part of the CMD+RVL Open-Source Suite

`fingerprint` is part of [CMD+RVL's](https://github.com/cmdrvl) open-source epistemic toolchain. All tools are MIT licensed, deterministic, and composable via JSONL pipelines. Try the interactive offline demo & Claude Artifact prompt at **[cmdrvl.com/tools/fingerprint/](https://cmdrvl.com/tools/fingerprint/)**, browse all 17 interactive CLI demos at **[cmdrvl.com/tools/](https://cmdrvl.com/tools/)**, or explore browser verification with **[`@cmdrvl/web`](https://github.com/cmdrvl/web)**.

- **`vacuum`** ([simulator](https://cmdrvl.com/tools/vacuum/) · [GitHub](https://github.com/cmdrvl/vacuum)) — survey local directories into a deterministic sorted JSONL manifest
- **hashbytes (`hash`)** ([demo](https://cmdrvl.com/tools/hash/) · [GitHub](https://github.com/cmdrvl/hash)) — compute constant-memory parallel SHA-256 / BLAKE3 digests over manifests (`hashbytes`)
- **`profile`** ([demo](https://cmdrvl.com/tools/profile/) · [GitHub](https://github.com/cmdrvl/profile)) — freeze header-row and column scopes into an immutable SHA-256 config
- **`lock`** ([demo](https://cmdrvl.com/tools/lock/) · [GitHub](https://github.com/cmdrvl/lock)) — pin artifact hashes, fingerprints, and tool versions into a self-hashed lockfile
- **`shape`** ([demo](https://cmdrvl.com/tools/shape/) · [GitHub](https://github.com/cmdrvl/shape)) — check schema, key, granularity, and type comparability before diffing

```
vacuum --> hash --> fingerprint --> lock --> shape --> rvl --> pack
                                              |
                                           profile
                                              |
                                            canon
```

**Pairing with hosted data & MCPs:** `fingerprint` identifies local file layouts deterministically. When matching incoming files against cataloged public datasets or filing feeds, pair it with [**Reveal MCP**](https://cmdrvl.com/tools/reveal/) (keyed dataset catalog) and [**EDGAR MCP**](https://cmdrvl.com/tools/edgar/) (keyed SEC filing discovery).

---

*`fingerprint` is part of the open-source toolchain from [CMD+RVL](https://cmdrvl.com) ([CLI demos](https://cmdrvl.com/tools/) · [MCP servers](https://cmdrvl.com/mcp-servers/) · [workshops & engagements](https://cmdrvl.com/packages/)). MIT-licensed. Contributions welcome from any practice or stack.*
