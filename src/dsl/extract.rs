use crate::document::html::{
    HtmlDocument, is_hard_page_break, matches_text_align, selector_node_text,
};
use crate::document::html_source::{
    SourceElementLocations, SourceLocations, source_element_locations, source_locations,
};
use crate::document::{Document, StructuredDocument};
use crate::dsl::parser::{ExtractSection, FenceMode, ReportingDateConfig};
use calamine::{Reader, open_workbook_auto};
use chrono::NaiveDate;
use ego_tree::NodeId;
use regex::Regex;
use scraper::ElementRef;
use serde_json::Value;
use serde_json::json;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

type CellRef = (usize, usize);
type CellRange = (CellRef, CellRef);

/// Extract content sections from a matched document.
pub fn extract(
    doc: &Document,
    sections: &[ExtractSection],
) -> Result<HashMap<String, Value>, String> {
    let mut extracted = HashMap::new();

    for section in sections {
        let maybe_value = extract_one(doc, section)
            .map_err(|error| format!("extract section '{}': {error}", section.name))?;
        if let Some(value) = maybe_value {
            extracted.insert(section.name.clone(), value);
        }
    }

    Ok(extracted)
}

fn extract_one(doc: &Document, section: &ExtractSection) -> Result<Option<Value>, String> {
    match section.r#type.as_str() {
        "range" => extract_range(doc, section),
        "section" => extract_section(doc, section),
        "table" => extract_table(doc, section),
        "text_match" => extract_text_match(doc, section),
        "region" => extract_region(doc, section),
        "element" => extract_element(doc, section),
        "records" => extract_records(doc, section),
        other => Err(format!("unsupported extract type '{other}'")),
    }
}

fn extract_range(doc: &Document, section: &ExtractSection) -> Result<Option<Value>, String> {
    let sheet = section
        .sheet
        .as_deref()
        .ok_or_else(|| "range extract requires 'sheet'".to_owned())?;
    let range_str = section
        .range
        .as_deref()
        .ok_or_else(|| "range extract requires 'range'".to_owned())?;
    let (start, end) = parse_range_ref(range_str)?;

    match doc {
        Document::Csv(csv) => {
            if !csv_virtual_sheet_names(&csv.path)
                .iter()
                .any(|name| name.eq_ignore_ascii_case(sheet))
            {
                return Ok(None);
            }

            let rows = load_csv_rows(&csv.path)?;
            let row_count = count_non_empty_rows_in_range_csv(&rows, start, end);
            Ok(Some(json!({
                "range": range_str,
                "row_count": row_count,
            })))
        }
        Document::Xlsx(xlsx) => {
            let mut workbook = open_workbook_auto(&xlsx.path).map_err(|error| {
                format!("failed opening workbook '{}': {error}", xlsx.path.display())
            })?;
            let worksheet = match workbook.worksheet_range(sheet) {
                Ok(worksheet) => worksheet,
                Err(_) => return Ok(None),
            };
            let row_count = count_non_empty_rows_in_range_xlsx(&worksheet, start, end);
            Ok(Some(json!({
                "range": range_str,
                "row_count": row_count,
            })))
        }
        _ => Ok(None),
    }
}

/// XML `records` extract: the record count at `record_path` (locating, not projecting; the
/// table itself is produced by `fingerprint materialize`).
fn extract_records(doc: &Document, section: &ExtractSection) -> Result<Option<Value>, String> {
    let record_path = section
        .record_path
        .as_deref()
        .ok_or_else(|| "records extract requires 'record_path'".to_owned())?;
    let Document::Xml(xml) = doc else {
        return Ok(None);
    };
    let count = xml.count_at(record_path);
    if count == 0 {
        return Ok(None);
    }
    Ok(Some(json!({
        "record_path": record_path,
        "record_count": count,
    })))
}

fn extract_section(doc: &Document, section: &ExtractSection) -> Result<Option<Value>, String> {
    let pattern = section
        .anchor_heading
        .as_deref()
        .ok_or_else(|| "section extract requires 'anchor_heading'".to_owned())?;
    let heading_regex =
        Regex::new(pattern).map_err(|error| format!("invalid anchor_heading regex: {error}"))?;
    let content_doc = content_document(doc);

    let Some(content_doc) = content_doc else {
        return Ok(None);
    };

    let heading = content_doc
        .headings
        .iter()
        .find(|heading| heading_regex.is_match(&heading.text));
    let Some(heading) = heading else {
        return Ok(None);
    };

    let section = content_doc
        .sections
        .iter()
        .find(|candidate| candidate.heading.as_ref().map(|h| h.line) == Some(heading.line));
    let Some(section) = section else {
        return Ok(None);
    };

    Ok(Some(json!({
        "start_line": section.start_line,
        "end_line": section.end_line,
        "heading": heading.text,
    })))
}

fn extract_table(doc: &Document, section: &ExtractSection) -> Result<Option<Value>, String> {
    let pattern = section
        .anchor_heading
        .as_deref()
        .ok_or_else(|| "table extract requires 'anchor_heading'".to_owned())?;
    let index = section.index.unwrap_or(0);
    let heading_regex =
        Regex::new(pattern).map_err(|error| format!("invalid anchor_heading regex: {error}"))?;
    let content_doc = content_document(doc);

    let Some(content_doc) = content_doc else {
        return Ok(None);
    };

    let heading = content_doc
        .headings
        .iter()
        .find(|heading| heading_regex.is_match(&heading.text));
    let Some(heading) = heading else {
        return Ok(None);
    };

    let tables: Vec<_> = content_doc
        .tables
        .iter()
        .filter(|table| table.heading_ref.as_deref() == Some(heading.text.as_str()))
        .collect();
    let Some(table) = tables.get(index) else {
        return Ok(None);
    };

    Ok(Some(json!({
        "start_line": table.start_line,
        "end_line": table.end_line,
        "columns": table.headers,
        "row_count": table.rows.len(),
    })))
}

fn extract_text_match(doc: &Document, section: &ExtractSection) -> Result<Option<Value>, String> {
    let anchor_pattern = section
        .anchor
        .as_deref()
        .ok_or_else(|| "text_match extract requires 'anchor'".to_owned())?;
    let pattern = section
        .pattern
        .as_deref()
        .ok_or_else(|| "text_match extract requires 'pattern'".to_owned())?;
    let within_chars = section
        .within_chars
        .ok_or_else(|| "text_match extract requires 'within_chars'".to_owned())?;

    let anchor_regex =
        Regex::new(anchor_pattern).map_err(|error| format!("invalid anchor regex: {error}"))?;
    let value_regex =
        Regex::new(pattern).map_err(|error| format!("invalid pattern regex: {error}"))?;
    let Some(text) = content_text(doc) else {
        return Ok(None);
    };

    let anchor_match = anchor_regex.find(text);
    let Some(anchor_match) = anchor_match else {
        return Ok(None);
    };

    let mut chosen = None;
    for value_match in value_regex.find_iter(text) {
        let distance = if value_match.start() >= anchor_match.end() {
            value_match.start().saturating_sub(anchor_match.end())
        } else {
            anchor_match.start().saturating_sub(value_match.end())
        };

        if distance <= within_chars as usize {
            chosen = Some(value_match);
            break;
        }
    }

    let Some(value_match) = chosen else {
        return Ok(None);
    };

    let line = text[..value_match.start()]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        + 1;
    let line_start = text[..value_match.start()]
        .rfind('\n')
        .map_or(0, |position| position + 1);
    let char_offset = text[line_start..value_match.start()].chars().count();

    Ok(Some(json!({
        "line": line,
        "char_offset": char_offset,
        "matched": value_match.as_str(),
    })))
}

fn extract_element(doc: &Document, section: &ExtractSection) -> Result<Option<Value>, String> {
    let Document::Html(html) = doc else {
        return Ok(None);
    };
    let selector = section
        .selector
        .as_deref()
        .ok_or_else(|| "element extract requires 'selector'".to_owned())?;
    let text_regex = section
        .text_regex
        .as_deref()
        .map(|pattern| {
            if pattern.trim().is_empty() {
                return Err("element extract 'text_regex' must not be empty".to_owned());
            }
            Regex::new(pattern)
                .map_err(|error| format!("invalid element text_regex '{pattern}': {error}"))
        })
        .transpose()?;

    // Index the original DOM once: walking it anew for every matched element is
    // quadratic for full schedules containing thousands of rows and markers.
    let element_indices = raw_dom_tag_indices(html, "*")?;
    let mut selected = Vec::new();
    for node in html.select_nodes(selector)? {
        if node_matches_optional_regex(node, text_regex.as_ref()) {
            let dom_element_index = *element_indices
                .get(&node.id())
                .ok_or_else(|| "selected element has no original DOM order index".to_owned())?;
            selected.push((dom_element_index, node));
        }
    }
    if selected.is_empty() {
        return Ok(None);
    }
    selected.sort_by_key(|(dom_element_index, _)| *dom_element_index);

    let table_indices = raw_dom_tag_indices(html, "table")?;
    let row_indices = raw_dom_tag_indices(html, "tr")?;
    let cell_indices = raw_dom_tag_indices(html, "td, th")?;
    let source_locations: Option<SourceElementLocations> = source_element_locations(html);
    let elements = selected
        .into_iter()
        .map(|(dom_element_index, node)| {
            let source_span = source_locations
                .as_ref()
                .and_then(|locations| locations.get(&node.id()))
                .and_then(|location| location.element.clone())
                .filter(|span| html.raw.get(span.clone()).is_some());
            json!({
                "tag_name": node.value().name(),
                "dom_element_index": dom_element_index,
                "dom_table_index": nearest_dom_index(node, &["table"], &table_indices),
                "dom_row_index": nearest_dom_index(node, &["tr"], &row_indices),
                "dom_cell_index": nearest_dom_index(node, &["td", "th"], &cell_indices),
                "source_bound": source_span.is_some(),
                "byte_offsets": source_span.map(|span| json!({
                    "start": span.start,
                    "end": span.end,
                })),
            })
        })
        .collect::<Vec<_>>();

    Ok(Some(json!({ "elements": elements })))
}

fn raw_dom_tag_indices(
    html: &HtmlDocument,
    selector: &str,
) -> Result<HashMap<NodeId, usize>, String> {
    Ok(html
        .select_nodes(selector)?
        .into_iter()
        .enumerate()
        .map(|(index, node)| (node.id(), index))
        .collect())
}

fn nearest_dom_index(
    node: ElementRef<'_>,
    tag_names: &[&str],
    indices: &HashMap<NodeId, usize>,
) -> Option<usize> {
    if tag_names.contains(&node.value().name()) {
        return indices.get(&node.id()).copied();
    }
    node.ancestors()
        .filter_map(ElementRef::wrap)
        .find(|ancestor| tag_names.contains(&ancestor.value().name()))
        .and_then(|ancestor| indices.get(&ancestor.id()).copied())
}

#[derive(Debug, Clone, Copy)]
struct LocatedElement {
    order: usize,
    byte_end: usize,
    line: usize,
}

#[derive(Debug, Clone, Copy)]
struct RawElementSpan {
    start: usize,
    end: usize,
}

#[derive(Debug, Clone, Copy)]
struct RegionAnchor<'a> {
    node: scraper::ElementRef<'a>,
    normalized: LocatedElement,
    raw_span: Option<RawElementSpan>,
}

#[derive(Debug, Clone, Copy)]
struct RegionBoundary {
    normalized: LocatedElement,
    raw_span: Option<RawElementSpan>,
}

struct RegionDatePolicy<'a, 'dom> {
    as_of: Option<&'a str>,
    local_as_ofs: Option<&'a HashMap<NodeId, Option<String>>>,
    anchors: &'a [RegionAnchor<'dom>],
    coalesce: bool,
}

struct RawLocator<'a> {
    html: &'a HtmlDocument,
    tokenized: bool,
    locations: Option<SourceLocations>,
}

impl RawLocator<'_> {
    fn locate(&self, node: scraper::ElementRef<'_>, search_start: usize) -> Option<RawElementSpan> {
        if !self.tokenized {
            return locate_raw_element(self.html, node, search_start);
        }
        let span = self.locations.as_ref()?.get(&node.id())?;
        (span.start >= search_start).then_some(RawElementSpan {
            start: span.start,
            end: span.end,
        })
    }
}

/// This is a local extraction policy over the existing DOM, not a normalizer.
/// Source spans prevent a selected wrapper from importing a table's date text.
struct TitleLocalDates<'a> {
    candidates: Vec<ElementRef<'a>>,
    text_regex: Regex,
    orders: HashMap<NodeId, usize>,
    tables: Vec<ElementRef<'a>>,
    locations: Option<SourceElementLocations>,
}

impl<'a> TitleLocalDates<'a> {
    fn new(html: &'a HtmlDocument, config: &ReportingDateConfig) -> Result<Self, String> {
        Ok(Self {
            candidates: html.select_nodes(&config.selector)?,
            text_regex: Regex::new(&config.text_regex)
                .map_err(|error| format!("invalid reporting_date.text_regex: {error}"))?,
            orders: raw_dom_tag_indices(html, "*")?,
            tables: html.select_nodes("table")?,
            locations: source_element_locations(html),
        })
    }

    fn date(
        &self,
        html: &HtmlDocument,
        title: ElementRef<'_>,
        boundaries: &[ElementRef<'_>],
    ) -> Option<String> {
        if in_or_contains_table(title) {
            return None;
        }
        let locations = self.locations.as_ref()?;
        let title_span = locations.get(&title.id())?.element.as_ref()?;
        let title_order = *self.orders.get(&title.id())?;
        // Even an explicitly continued title bounds this header's date search.
        let limit = boundaries
            .iter()
            .chain(self.tables.iter())
            .filter_map(|node| {
                let order = *self.orders.get(&node.id())?;
                (order > title_order && !is_descendant_of(*node, title)).then_some((order, node))
            })
            .min_by_key(|(order, _)| *order);
        let (limit_order, limit_byte) = match limit {
            Some((order, node)) => (order, locations.get(&node.id())?.start_tag.start),
            None => (usize::MAX, html.raw.len()),
        };
        let mut dates = BTreeSet::new();
        for node in &self.candidates {
            let order = *self.orders.get(&node.id())?;
            if order <= title_order || order >= limit_order || in_or_contains_table(*node) {
                continue;
            }
            let text = selector_node_text(*node);
            if !self
                .text_regex
                .find(&text)
                .is_some_and(|matched| matched.start() == 0 && matched.end() == text.len())
            {
                continue;
            }
            let span = locations.get(&node.id())?.element.as_ref()?;
            if span.start < title_span.end || span.end > limit_byte {
                // A wrapper crossing the title/table boundary is not a date role.
                continue;
            }
            dates.extend(reporting_dates_in_text(&text)?);
        }
        (dates.len() == 1)
            .then(|| dates.into_iter().next())
            .flatten()
    }
}

fn in_or_contains_table(node: ElementRef<'_>) -> bool {
    node.ancestors()
        .chain(node.descendants())
        .filter_map(ElementRef::wrap)
        .any(|element| element.value().name() == "table")
}

fn extract_region(doc: &Document, section: &ExtractSection) -> Result<Option<Value>, String> {
    let Document::Html(html) = doc else {
        return Ok(None);
    };

    let anchor_selector = section
        .anchor_selector
        .as_deref()
        .ok_or_else(|| "region extract requires 'anchor_selector'".to_owned())?;
    let stop_selector = section
        .stop_selector
        .as_deref()
        .ok_or_else(|| "region extract requires 'stop_selector'".to_owned())?;
    let anchor_text_regex =
        compile_optional_region_regex("anchor_text_regex", section.anchor_text_regex.as_deref())?;
    let stop_text_regex =
        compile_optional_region_regex("stop_text_regex", section.stop_text_regex.as_deref())?;
    let fence_node = document_fence(html, section)?;
    let fence_mode = section.fence_mode.unwrap_or_default();

    let continue_past = section
        .continue_past
        .iter()
        .map(|pattern| {
            Regex::new(pattern)
                .map_err(|error| format!("invalid continue_past regex '{pattern}': {error}"))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let tokenized = section.tokenized_byte_offsets.unwrap_or(false);
    let reporting_dates = section
        .reporting_date
        .as_ref()
        .map(|config| TitleLocalDates::new(html, config))
        .transpose()?;
    let raw_locator = RawLocator {
        html,
        tokenized,
        locations: if tokenized {
            match &reporting_dates {
                Some(dates) => dates.locations.as_ref().map(|locations| {
                    locations
                        .iter()
                        .map(|(id, location)| (*id, location.start_tag.clone()))
                        .collect()
                }),
                None => source_locations(html),
            }
        } else {
            None
        },
    };
    let fence = fence_node.and_then(|node| {
        let order = html.element_order_index(&node)?;
        // Empty marker elements still fence the DOM even without a rendered line.
        let normalized = locate_element(html, node, 0).unwrap_or_else(|| {
            let line = html
                .line_blocks
                .iter()
                .find_map(|block| {
                    let element = ElementRef::wrap(html.dom.tree.get(block.element_id)?)?;
                    (html.element_order_index(&element)? >= order).then_some(block.start_line)
                })
                .unwrap_or_else(|| html.normalized.lines().count() + 1);
            LocatedElement {
                order,
                byte_end: line_byte_end(&html.normalized, line),
                line,
            }
        });
        let raw_span = if tokenized {
            raw_locator.locate(node, 0)
        } else {
            source_locations(html)
                .and_then(|locations| locations.get(&node.id()).cloned())
                .map(|range| RawElementSpan {
                    start: range.start,
                    end: range.end,
                })
        };
        Some(RegionBoundary {
            normalized,
            raw_span,
        })
    });
    let mut anchor_search_start = 0usize;
    let mut raw_anchor_search_start = 0usize;
    let anchors = html
        .select_nodes(anchor_selector)?
        .into_iter()
        .filter(|node| matches_text_align(*node, section.computed_text_align.as_deref()))
        .filter(|node| node_matches_optional_regex(*node, anchor_text_regex.as_ref()))
        .filter_map(|node| {
            let located = locate_element(html, node, anchor_search_start)?;
            anchor_search_start = located.byte_end;
            let raw_span = raw_locator.locate(node, raw_anchor_search_start);
            if let Some(span) = raw_span {
                raw_anchor_search_start = span.end;
            }
            Some(RegionAnchor {
                node,
                normalized: located,
                raw_span,
            })
        })
        .collect::<Vec<_>>();
    if anchors.is_empty() {
        return Ok(None);
    }
    let stop_nodes = html
        .select_nodes(stop_selector)?
        .into_iter()
        .filter(|node| node_matches_optional_regex(*node, stop_text_regex.as_ref()))
        .collect::<Vec<_>>();
    let local_boundaries = anchors
        .iter()
        .map(|anchor| anchor.node)
        .chain(stop_nodes.iter().copied())
        .chain(fence_node)
        .collect::<Vec<_>>();
    let local_as_ofs = reporting_dates.as_ref().map(|dates| {
        local_boundaries
            .iter()
            .map(|node| (node.id(), dates.date(html, *node, &local_boundaries)))
            .collect::<HashMap<_, _>>()
    });
    let anchor_as_ofs = anchors
        .iter()
        .map(|anchor| match &local_as_ofs {
            Some(dates) => dates.get(&anchor.node.id()).cloned().flatten(),
            None => region_anchor_as_of(html, anchor.node, anchor.normalized.line),
        })
        .collect::<Vec<_>>();
    let mut regions = Vec::new();
    let coalesce_by_as_of = section.coalesce_by_as_of.unwrap_or(true);
    let mut covered_continuation: Option<(String, usize)> = None;
    let mut covered_until = 0;
    for (index, anchor) in anchors.iter().enumerate() {
        let after_fence = fence.map(|fence| anchor.normalized.order >= fence.normalized.order);
        if fence_mode == FenceMode::Truncate && after_fence == Some(true) {
            break;
        }
        let anchor_as_of = anchor_as_ofs[index].as_deref();
        // Explicit continuation anchors inside the preceding region must not
        // become duplicate segments when date coalescing is disabled.
        if !coalesce_by_as_of
            && anchor.normalized.order < covered_until
            && (local_as_ofs.is_none() || anchor_as_of.is_some())
            && continue_past
                .iter()
                .any(|pattern| pattern.is_match(selector_node_text(anchor.node).as_str()))
        {
            continue;
        }

        if coalesce_by_as_of
            && covered_continuation
                .as_ref()
                .is_some_and(|(as_of, until_order)| {
                    anchor_as_of == Some(as_of.as_str()) && anchor.normalized.order < *until_order
                })
        {
            continue;
        }
        let stop = first_region_stop(
            &raw_locator,
            &stop_nodes,
            anchor.node,
            anchor.normalized,
            anchor.raw_span.map(|span| span.end),
            &continue_past,
            &RegionDatePolicy {
                as_of: anchor_as_of,
                local_as_ofs: local_as_ofs.as_ref(),
                anchors: &anchors,
                coalesce: coalesce_by_as_of,
            },
        );
        let next_anchor = next_non_continuation_anchor(
            &anchors,
            &anchor_as_ofs,
            index,
            &continue_past,
            coalesce_by_as_of,
            local_as_ofs.is_some(),
        );
        let boundary = earlier_boundary(
            earlier_boundary(stop, next_anchor),
            fence.filter(|_| after_fence == Some(false)),
        );
        let end_line = boundary
            .map(|boundary| boundary.normalized.line)
            .unwrap_or_else(|| html.normalized.lines().count() + 1)
            .max(anchor.normalized.line + 1);
        let boundary_order = boundary.map(|boundary| boundary.normalized.order);
        covered_until = boundary_order.unwrap_or(usize::MAX);
        if let Some(anchor_as_of) = anchor_as_of {
            covered_continuation = Some((
                anchor_as_of.to_owned(),
                boundary_order.unwrap_or(usize::MAX),
            ));
        }

        let table_indices = region_table_indices(html, anchor.normalized.order, boundary_order)?;
        let page_span = region_page_span(
            html,
            anchor.normalized.line,
            end_line,
            anchor.normalized.order,
            boundary_order,
        )?;
        let as_of = if local_as_ofs.is_some() {
            anchor_as_ofs[index].clone()
        } else {
            parse_as_of_date(&region_date_text(
                html,
                anchor.node,
                anchor.normalized.line,
                end_line,
            ))
        };
        let byte_offsets =
            region_byte_offsets(anchor.raw_span, boundary, html.raw.len()).map(|span| {
                json!({
                    "start": span.start,
                    "end": span.end,
                })
            });

        let mut region = json!({
            "anchor_selector": anchor_selector,
            "stop_selector": stop_selector,
            "start_line": anchor.normalized.line,
            "end_line": end_line,
            "table_indices": table_indices,
            "page_span": page_span,
            "byte_offsets": byte_offsets,
            "as_of": as_of,
        });
        if let (FenceMode::Partition, Some(after)) = (fence_mode, after_fence) {
            region["scope_boundary"] = json!(if after { "after_fence" } else { "before_fence" });
        }
        if section.emit_anchor_text == Some(true) {
            region["anchor_text"] = json!(selector_node_text(anchor.node));
        }
        regions.push(region);
    }

    match regions.len() {
        0 => Ok(None),
        1 => Ok(regions.pop()),
        _ => Ok(Some(json!({ "regions": regions }))),
    }
}

fn document_fence<'a>(
    html: &'a HtmlDocument,
    section: &ExtractSection,
) -> Result<Option<ElementRef<'a>>, String> {
    let regex = compile_optional_region_regex(
        "stop_scanning_at_text_regex",
        section.stop_scanning_at_text_regex.as_deref(),
    )?;
    let matches = |node: &ElementRef<'_>| node_matches_optional_regex(*node, regex.as_ref());
    if let Some(selector) = &section.stop_scanning_at_selector {
        return Ok(html.select_nodes(selector)?.into_iter().find(matches));
    }
    if regex.is_none() {
        return Ok(None);
    }
    Ok(html
        .line_blocks
        .iter()
        .filter_map(|block| ElementRef::wrap(html.dom.tree.get(block.element_id)?))
        .filter(|node| node.value().name() != "table")
        .find(matches))
}

fn next_non_continuation_anchor(
    anchors: &[RegionAnchor<'_>],
    anchor_as_ofs: &[Option<String>],
    index: usize,
    continue_past: &[Regex],
    coalesce_by_as_of: bool,
    require_matching_date: bool,
) -> Option<RegionBoundary> {
    let current_as_of = anchor_as_ofs.get(index).and_then(|as_of| as_of.as_deref());
    anchors
        .iter()
        .enumerate()
        .skip(index + 1)
        .find(|(next_index, _)| {
            let next_as_of = anchor_as_ofs
                .get(*next_index)
                .and_then(|as_of| as_of.as_deref());
            let same_date = matches!((current_as_of, next_as_of), (Some(current), Some(next)) if current == next);
            if (!require_matching_date || same_date) && continue_past.iter().any(|pattern| {
                pattern.is_match(selector_node_text(anchors[*next_index].node).as_str())
            }) {
                return false;
            }
            !coalesce_by_as_of || !matches!((current_as_of, next_as_of), (Some(current), Some(next)) if current == next)
        })
        .map(|(_, anchor)| RegionBoundary {
            normalized: anchor.normalized,
            raw_span: anchor.raw_span,
        })
}

fn compile_optional_region_regex(
    name: &str,
    pattern: Option<&str>,
) -> Result<Option<Regex>, String> {
    pattern
        .map(|pattern| {
            Regex::new(pattern)
                .map_err(|error| format!("invalid region {name} regex '{pattern}': {error}"))
        })
        .transpose()
}

fn node_matches_optional_regex(node: scraper::ElementRef<'_>, regex: Option<&Regex>) -> bool {
    regex.is_none_or(|regex| regex.is_match(selector_node_text(node).as_str()))
}

fn first_region_stop(
    raw_locator: &RawLocator<'_>,
    stop_nodes: &[scraper::ElementRef<'_>],
    anchor_node: scraper::ElementRef<'_>,
    anchor: LocatedElement,
    raw_search_start: Option<usize>,
    continue_past: &[Regex],
    dates: &RegionDatePolicy<'_, '_>,
) -> Option<RegionBoundary> {
    let html = raw_locator.html;
    stop_nodes
        .iter()
        .copied()
        .filter_map(|node| {
            let order = html.element_order_index(&node)?;
            (order > anchor.order && !is_descendant_of(node, anchor_node)).then_some((order, node))
        })
        .find_map(|(_, node)| {
            let text = selector_node_text(node);
            let local_same_date = dates.local_as_ofs.is_some_and(|local| {
                dates
                    .anchors
                    .iter()
                    .any(|candidate| candidate.node.id() == node.id())
                    && dates.as_of.is_some()
                    && local.get(&node.id()).and_then(|date| date.as_deref()) == dates.as_of
            });
            if (dates.local_as_ofs.is_none() || local_same_date)
                && continue_past
                    .iter()
                    .any(|pattern| pattern.is_match(text.as_str()))
            {
                return None;
            }
            let located = locate_element(html, node, anchor.byte_end)?;
            if (dates.coalesce && local_same_date)
                || (dates.local_as_ofs.is_none()
                    && dates.coalesce
                    && dates.as_of.is_some_and(|anchor_as_of| {
                        region_anchor_as_of(html, node, located.line).as_deref()
                            == Some(anchor_as_of)
                    }))
            {
                return None;
            }
            Some(RegionBoundary {
                normalized: located,
                raw_span: raw_search_start.and_then(|start| raw_locator.locate(node, start)),
            })
        })
}

fn is_descendant_of(node: scraper::ElementRef<'_>, ancestor: scraper::ElementRef<'_>) -> bool {
    node.ancestors()
        .filter_map(scraper::ElementRef::wrap)
        .any(|candidate| candidate.id() == ancestor.id())
}

fn earlier_boundary(
    stop: Option<RegionBoundary>,
    next_anchor: Option<RegionBoundary>,
) -> Option<RegionBoundary> {
    match (stop, next_anchor) {
        (Some(stop), Some(next_anchor)) if next_anchor.normalized.order < stop.normalized.order => {
            Some(next_anchor)
        }
        (Some(stop), _) => Some(stop),
        (None, Some(next_anchor)) => Some(next_anchor),
        (None, None) => None,
    }
}

fn region_table_indices(
    html: &HtmlDocument,
    start_order: usize,
    stop_order: Option<usize>,
) -> Result<Vec<usize>, String> {
    let span_end_order = stop_order.unwrap_or(usize::MAX);
    Ok(html
        .select_nodes("table")?
        .into_iter()
        .enumerate()
        .filter_map(|(index, table)| {
            let order = html.element_order_index(&table)?;
            (order >= start_order && order < span_end_order).then_some(index)
        })
        .collect())
}

fn locate_element(
    html: &HtmlDocument,
    element: scraper::ElementRef<'_>,
    search_start: usize,
) -> Option<LocatedElement> {
    let order = html.element_order_index(&element)?;
    if let Some(located) = locate_element_line_block(html, element, order, search_start) {
        return Some(located);
    }

    let text = selector_node_text(element);
    if text.is_empty() {
        return None;
    }
    let bounded_start = search_start.min(html.normalized.len());
    let (byte_start, byte_end) = locate_text_span(&html.normalized, &text, bounded_start)?;
    let line = html.normalized[..byte_start]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        + 1;
    Some(LocatedElement {
        order,
        byte_end,
        line,
    })
}

fn locate_element_line_block(
    html: &HtmlDocument,
    element: scraper::ElementRef<'_>,
    order: usize,
    search_start: usize,
) -> Option<LocatedElement> {
    let mut candidate_ids = vec![element.id()];
    candidate_ids.extend(
        element
            .ancestors()
            .filter_map(scraper::ElementRef::wrap)
            .map(|ancestor| ancestor.id()),
    );
    candidate_ids.dedup();

    candidate_ids.into_iter().find_map(|candidate_id| {
        let block = html
            .line_blocks
            .iter()
            .find(|block| block.element_id == candidate_id)?;
        let byte_end = line_byte_end(&html.normalized, block.end_line);
        (byte_end >= search_start).then_some(LocatedElement {
            order,
            byte_end,
            line: block.start_line,
        })
    })
}

fn line_byte_end(text: &str, line: usize) -> usize {
    if line == 0 {
        return 0;
    }
    let mut current_line = 1usize;
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            if current_line == line {
                return index;
            }
            current_line += 1;
        }
    }
    text.len()
}

fn locate_text_span(haystack: &str, needle: &str, search_start: usize) -> Option<(usize, usize)> {
    let bounded_start = search_start.min(haystack.len());
    if let Some(relative_start) = haystack[bounded_start..].find(needle) {
        let byte_start = bounded_start + relative_start;
        return Some((byte_start, byte_start + needle.len()));
    }

    let tokens = needle.split_whitespace().take(200).collect::<Vec<_>>();
    if tokens.is_empty() {
        return None;
    }
    let flexible_pattern = tokens
        .iter()
        .map(|token| regex::escape(token))
        .collect::<Vec<_>>()
        .join(r"\s*");
    let flexible = Regex::new(flexible_pattern.as_str()).ok()?;
    flexible
        .find(&haystack[bounded_start..])
        .map(|match_| (bounded_start + match_.start(), bounded_start + match_.end()))
}

fn locate_raw_element(
    html: &HtmlDocument,
    element: scraper::ElementRef<'_>,
    search_start: usize,
) -> Option<RawElementSpan> {
    let needle = element.html();
    if needle.is_empty() {
        return None;
    }
    let bounded_start = search_start.min(html.raw.len());
    let relative_start = html.raw[bounded_start..].find(needle.as_str())?;
    let start = bounded_start + relative_start;
    Some(RawElementSpan {
        start,
        end: start + needle.len(),
    })
}

fn region_byte_offsets(
    anchor_span: Option<RawElementSpan>,
    boundary: Option<RegionBoundary>,
    raw_len: usize,
) -> Option<RawElementSpan> {
    let start = anchor_span?.start;
    let end = match boundary {
        Some(boundary) => boundary.raw_span?.start,
        None => raw_len,
    };
    (start <= end).then_some(RawElementSpan { start, end })
}

fn region_date_text(
    html: &HtmlDocument,
    anchor_node: scraper::ElementRef<'_>,
    start_line: usize,
    end_line: usize,
) -> String {
    let mut parts = vec![selector_node_text(anchor_node)];
    let start_index = start_line.saturating_sub(1);
    let line_count = end_line.saturating_sub(start_line).clamp(1, 6);
    parts.extend(
        html.normalized
            .lines()
            .skip(start_index)
            .take(line_count)
            .map(str::to_owned),
    );
    parts.join(" ")
}

fn region_anchor_as_of(
    html: &HtmlDocument,
    anchor_node: scraper::ElementRef<'_>,
    start_line: usize,
) -> Option<String> {
    parse_as_of_date(&region_date_text(
        html,
        anchor_node,
        start_line,
        start_line + 6,
    ))
}

const MONTH_DATE_PATTERN: &str = r"(?i)\b([a-z]+)\s+([0-9]{1,2}),\s*([0-9]{4})\b";
const SLASH_DATE_PATTERN: &str = r"\b([0-9]{1,2})/([0-9]{1,2})/([0-9]{4})\b";
const ISO_DATE_PATTERN: &str = r"\b([0-9]{4})-([0-9]{2})-([0-9]{2})\b";

/// Collect all declared dates with the same patterns/calendar parser as the
/// legacy path. Unlike that path, a reporting role cannot choose the first of
/// conflicting dates (even when they occur in the same selected element).
fn reporting_dates_in_text(text: &str) -> Option<BTreeSet<String>> {
    let mut dates = BTreeSet::new();
    for pattern in [MONTH_DATE_PATTERN, SLASH_DATE_PATTERN, ISO_DATE_PATTERN] {
        for captures in Regex::new(pattern).ok()?.captures_iter(text) {
            let date = match pattern {
                MONTH_DATE_PATTERN => {
                    parse_month_day_year(&captures[1], &captures[2], &captures[3])
                }
                SLASH_DATE_PATTERN => parse_numeric_date(&captures[3], &captures[1], &captures[2]),
                _ => parse_numeric_date(&captures[1], &captures[2], &captures[3]),
            }?;
            dates.insert(format_iso_date(date));
        }
    }
    (!dates.is_empty()).then_some(dates)
}

fn parse_as_of_date(region_text: &str) -> Option<String> {
    let month_date = Regex::new(MONTH_DATE_PATTERN).ok()?;
    if let Some(date) = month_date
        .captures_iter(region_text)
        .find_map(|captures| parse_month_day_year(&captures[1], &captures[2], &captures[3]))
    {
        return Some(format_iso_date(date));
    }

    let slash_date = Regex::new(SLASH_DATE_PATTERN).ok()?;
    if let Some(date) = slash_date
        .captures_iter(region_text)
        .find_map(|captures| parse_numeric_date(&captures[3], &captures[1], &captures[2]))
    {
        return Some(format_iso_date(date));
    }

    let iso_date = Regex::new(ISO_DATE_PATTERN).ok()?;
    iso_date
        .captures_iter(region_text)
        .find_map(|captures| parse_numeric_date(&captures[1], &captures[2], &captures[3]))
        .map(format_iso_date)
}

fn parse_month_day_year(month: &str, day: &str, year: &str) -> Option<NaiveDate> {
    let year = year.parse::<i32>().ok()?;
    let month = month_number(month)?;
    let day = day.parse::<u32>().ok()?;
    NaiveDate::from_ymd_opt(year, month, day)
}

fn parse_numeric_date(year: &str, month: &str, day: &str) -> Option<NaiveDate> {
    let year = year.parse::<i32>().ok()?;
    let month = month.parse::<u32>().ok()?;
    let day = day.parse::<u32>().ok()?;
    NaiveDate::from_ymd_opt(year, month, day)
}

fn month_number(month: &str) -> Option<u32> {
    match month.to_ascii_lowercase().as_str() {
        "january" | "jan" => Some(1),
        "february" | "feb" => Some(2),
        "march" | "mar" => Some(3),
        "april" | "apr" => Some(4),
        "may" => Some(5),
        "june" | "jun" => Some(6),
        "july" | "jul" => Some(7),
        "august" | "aug" => Some(8),
        "september" | "sept" | "sep" => Some(9),
        "october" | "oct" => Some(10),
        "november" | "nov" => Some(11),
        "december" | "dec" => Some(12),
        _ => None,
    }
}

fn format_iso_date(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn region_page_span(
    html: &HtmlDocument,
    start_line: usize,
    end_line: usize,
    start_order: usize,
    stop_order: Option<usize>,
) -> Result<[usize; 2], String> {
    let mut data_pages = BTreeSet::new();
    for section in &html.sections {
        if ranges_overlap(
            start_line,
            end_line,
            section.start_line,
            section.end_line + 1,
        ) && let Some(page) = section.page
        {
            data_pages.insert(page as usize);
        }
    }
    for table in &html.tables {
        if table.start_line >= start_line
            && table.start_line < end_line
            && let Some(page) = table.page
        {
            data_pages.insert(page as usize);
        }
    }
    if let (Some(first), Some(last)) = (data_pages.first(), data_pages.last()) {
        return Ok([*first, *last]);
    }

    let hard_break_orders = html
        .select_nodes(r#"[style*="break"]"#)?
        .into_iter()
        .filter(|node| node.value().attr("style").is_some_and(is_hard_page_break))
        .filter_map(|node| html.element_order_index(&node))
        .collect::<Vec<_>>();
    let before_start = hard_break_orders
        .iter()
        .filter(|order| **order < start_order)
        .count();
    let span_end_order = stop_order.unwrap_or(usize::MAX);
    let mut within_span = hard_break_orders
        .iter()
        .filter(|order| **order >= start_order && **order < span_end_order)
        .count();
    if stop_order.is_some() {
        within_span = within_span.saturating_sub(1);
    }
    let first_page = before_start + 1;
    let last_page = first_page + within_span;

    Ok([first_page, last_page])
}

fn ranges_overlap(start_a: usize, end_a: usize, start_b: usize, end_b: usize) -> bool {
    start_a < end_b && start_b < end_a
}

fn content_document(doc: &Document) -> Option<StructuredDocument<'_>> {
    match doc {
        Document::Html(html) => Some(StructuredDocument::from_html(html)),
        Document::Markdown(markdown) => Some(StructuredDocument::from_markdown(markdown)),
        // PDF content assertions ride the frozen markdown normalizer. Richer
        // PDF structure is a separate authoring decision (bd-yw9), not a place
        // to add new heuristic normalization here.
        Document::Pdf(pdf) => pdf.text.as_ref().map(StructuredDocument::from_markdown),
        _ => None,
    }
}

fn content_text(doc: &Document) -> Option<&str> {
    match doc {
        Document::Html(html) => Some(&html.normalized),
        Document::Markdown(markdown) => Some(&markdown.normalized),
        Document::Pdf(pdf) => pdf
            .text
            .as_ref()
            .map(|markdown| markdown.normalized.as_str()),
        Document::Text(text) => Some(text.content()),
        _ => None,
    }
}

fn load_csv_rows(path: &Path) -> Result<Vec<Vec<String>>, String> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .from_path(path)
        .map_err(|error| format!("failed opening csv '{}': {error}", path.display()))?;
    let mut rows = Vec::new();

    for (index, record) in reader.records().enumerate() {
        let record = record.map_err(|error| {
            format!(
                "failed reading csv '{}' row {}: {error}",
                path.display(),
                index + 1
            )
        })?;
        rows.push(record.iter().map(ToOwned::to_owned).collect());
    }

    Ok(rows)
}

fn count_non_empty_rows_in_range_csv(rows: &[Vec<String>], start: CellRef, end: CellRef) -> usize {
    (start.0..=end.0)
        .filter(|row_index| {
            (start.1..=end.1).any(|col_index| {
                rows.get(*row_index)
                    .and_then(|row| row.get(col_index))
                    .is_some_and(|value| !value.trim().is_empty())
            })
        })
        .count()
}

fn count_non_empty_rows_in_range_xlsx(
    worksheet: &calamine::Range<calamine::Data>,
    start: CellRef,
    end: CellRef,
) -> usize {
    (start.0..=end.0)
        .filter(|row_index| {
            (start.1..=end.1).any(|col_index| {
                worksheet
                    .get_value((*row_index as u32, col_index as u32))
                    .is_some_and(|cell| !cell.to_string().trim().is_empty())
            })
        })
        .count()
}

fn csv_virtual_sheet_names(path: &Path) -> Vec<String> {
    let mut names = vec!["Sheet1".to_owned(), "csv".to_owned()];
    if let Some(stem) = path.file_stem().and_then(|value| value.to_str()) {
        names.push(stem.to_owned());
    }
    names
}

fn parse_cell_ref(cell: &str) -> Result<CellRef, String> {
    let mut letters = String::new();
    let mut digits = String::new();

    for character in cell.chars() {
        if character.is_ascii_alphabetic() {
            if !digits.is_empty() {
                return Err(format!("invalid cell reference '{cell}'"));
            }
            letters.push(character);
        } else if character.is_ascii_digit() {
            digits.push(character);
        } else {
            return Err(format!("invalid cell reference '{cell}'"));
        }
    }

    if letters.is_empty() || digits.is_empty() {
        return Err(format!("invalid cell reference '{cell}'"));
    }

    let mut column: usize = 0;
    for character in letters.chars() {
        let upper = character.to_ascii_uppercase();
        if !upper.is_ascii_uppercase() {
            return Err(format!("invalid column reference in '{cell}'"));
        }
        column = column.saturating_mul(26) + (upper as usize - 'A' as usize + 1);
    }

    let row: usize = digits
        .parse()
        .map_err(|error| format!("invalid row in cell reference '{cell}': {error}"))?;
    if row == 0 {
        return Err(format!("row number must be >= 1 in '{cell}'"));
    }

    Ok((row - 1, column - 1))
}

fn parse_range_ref(range: &str) -> Result<CellRange, String> {
    let (left, right) = range
        .split_once(':')
        .ok_or_else(|| format!("invalid range reference '{range}'"))?;
    let start = parse_cell_ref(left)?;
    let end = parse_cell_ref(right)?;

    Ok((
        (start.0.min(end.0), start.1.min(end.1)),
        (start.0.max(end.0), start.1.max(end.1)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{CsvDocument, HtmlDocument, MarkdownDocument, PdfDocument};
    use std::fs;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn csv_document(contents: &str) -> Document {
        let file = NamedTempFile::with_suffix(".csv").expect("create csv temp file");
        fs::write(file.path(), contents).expect("write csv fixture");
        let (_persisted_file, path) = file.keep().expect("persist csv fixture");
        Document::Csv(CsvDocument { path })
    }

    fn markdown_document(contents: &str) -> Document {
        let mut file = NamedTempFile::with_suffix(".md").expect("create markdown temp file");
        file.write_all(contents.as_bytes())
            .expect("write markdown fixture");
        file.flush().expect("flush markdown fixture");
        let markdown = MarkdownDocument::open(file.path()).expect("open markdown fixture");
        Document::Markdown(markdown)
    }

    fn html_document(contents: &str) -> Document {
        let mut file = NamedTempFile::with_suffix(".html").expect("create html temp file");
        file.write_all(contents.as_bytes())
            .expect("write html fixture");
        file.flush().expect("flush html fixture");
        let html = HtmlDocument::open(file.path()).expect("open html fixture");
        Document::Html(html)
    }

    #[test]
    fn parse_as_of_date_supports_fixed_ordered_patterns() {
        let cases = [
            (
                "CONSOLIDATED SCHEDULE OF INVESTMENTS September 30, 2025",
                Some("2025-09-30"),
            ),
            (
                "Schedule of Investments September 05, 2025",
                Some("2025-09-05"),
            ),
            ("Schedule of Investments Sep 30, 2025", Some("2025-09-30")),
            ("Schedule of Investments 09/30/2025", Some("2025-09-30")),
            ("Schedule of Investments 2025-09-30", Some("2025-09-30")),
            ("no date here", None),
        ];

        for (input, expected) in cases {
            let parsed = parse_as_of_date(input);
            eprintln!("parse_as_of_date({input:?}) -> {parsed:?}");
            assert_eq!(parsed.as_deref(), expected);
        }
    }

    #[test]
    fn parse_as_of_date_is_pure_and_deterministic() {
        let input = "CONSOLIDATED SCHEDULE OF INVESTMENTS September 30, 2025";

        assert_eq!(parse_as_of_date(input), parse_as_of_date(input));
    }

    #[test]
    fn extracts_range_from_csv() {
        let doc = csv_document("a,b,c\nx,y,z\n1,2,3\n");
        let sections = vec![ExtractSection {
            name: "rent_roll_range".to_owned(),
            r#type: "range".to_owned(),
            anchor_heading: None,
            index: None,
            anchor: None,
            pattern: None,
            within_chars: None,
            sheet: Some("Sheet1".to_owned()),
            range: Some("A1:C3".to_owned()),
            ..Default::default()
        }];

        let extracted = extract(&doc, &sections).expect("extract range");
        assert_eq!(
            extracted.get("rent_roll_range"),
            Some(&json!({
                "range": "A1:C3",
                "row_count": 3,
            }))
        );
    }

    #[test]
    fn extracts_section_table_and_text_match_from_markdown() {
        let doc = markdown_document(
            "# Rent Roll\n\n| Tenant | SF |\n| --- | --- |\n| Acme | 1200 |\n\n## Income Capitalization\n\nAs of June 15, 2024 the cap rate is 6.25%.\n",
        );
        let sections = vec![
            ExtractSection {
                name: "rent_roll_table".to_owned(),
                r#type: "table".to_owned(),
                anchor_heading: Some("(?i)rent roll".to_owned()),
                index: Some(0),
                anchor: None,
                pattern: None,
                within_chars: None,
                sheet: None,
                range: None,
                ..Default::default()
            },
            ExtractSection {
                name: "income_cap_section".to_owned(),
                r#type: "section".to_owned(),
                anchor_heading: Some("(?i)income capitali[sz]ation".to_owned()),
                index: None,
                anchor: None,
                pattern: None,
                within_chars: None,
                sheet: None,
                range: None,
                ..Default::default()
            },
            ExtractSection {
                name: "as_of_date".to_owned(),
                r#type: "text_match".to_owned(),
                anchor_heading: None,
                index: None,
                anchor: Some("(?i)as of".to_owned()),
                pattern: Some(r"\w+ \d{1,2},? \d{4}".to_owned()),
                within_chars: Some(100),
                sheet: None,
                range: None,
                ..Default::default()
            },
        ];

        let extracted = extract(&doc, &sections).expect("extract markdown sections");

        let table = extracted
            .get("rent_roll_table")
            .expect("table extract present");
        assert_eq!(table["columns"], json!(["Tenant", "SF"]));
        assert_eq!(table["row_count"], json!(1));

        let section = extracted
            .get("income_cap_section")
            .expect("section extract present");
        assert_eq!(section["heading"], json!("Income Capitalization"));

        let text_match = extracted
            .get("as_of_date")
            .expect("text match extract present");
        assert_eq!(text_match["matched"], json!("June 15, 2024"));
        assert_eq!(text_match["line"], json!(9));
    }

    #[test]
    fn skips_unresolved_targets_without_failing() {
        let doc = markdown_document("# Property Description\n\nBody");
        let sections = vec![ExtractSection {
            name: "missing_table".to_owned(),
            r#type: "table".to_owned(),
            anchor_heading: Some("(?i)rent roll".to_owned()),
            index: Some(0),
            anchor: None,
            pattern: None,
            within_chars: None,
            sheet: None,
            range: None,
            ..Default::default()
        }];

        let extracted = extract(&doc, &sections).expect("missing target should be non-fatal");
        assert!(extracted.is_empty());
    }

    #[test]
    fn extracts_from_pdf_text_markdown_when_available() {
        let mut pdf = NamedTempFile::with_suffix(".pdf").expect("create pdf temp file");
        pdf.write_all(b"%PDF-1.4\n")
            .expect("write pdf placeholder content");
        pdf.flush().expect("flush pdf");

        let mut markdown = NamedTempFile::with_suffix(".md").expect("create markdown temp file");
        markdown
            .write_all(b"# Income Capitalization\n\nCap rate is 5.10%.")
            .expect("write markdown content");
        markdown.flush().expect("flush markdown");

        let pdf_doc = PdfDocument::open(pdf.path(), Some(markdown.path())).expect("open pdf doc");
        let doc = Document::Pdf(pdf_doc);
        let sections = vec![ExtractSection {
            name: "income_cap_section".to_owned(),
            r#type: "section".to_owned(),
            anchor_heading: Some("(?i)income capitali[sz]ation".to_owned()),
            index: None,
            anchor: None,
            pattern: None,
            within_chars: None,
            sheet: None,
            range: None,
            ..Default::default()
        }];

        let extracted = extract(&doc, &sections).expect("extract section from pdf text");
        assert!(extracted.contains_key("income_cap_section"));
    }

    #[test]
    fn extracts_section_table_and_text_match_from_html() {
        let doc = html_document(
            r#"
<html>
  <body>
    <h1>Rent Roll</h1>
    <table>
      <tr><th>Tenant</th><th>SF</th></tr>
      <tr><td>Acme</td><td>1200</td></tr>
    </table>
    <h2>Income Capitalization</h2>
    <p>As of June 15, 2024 the cap rate is 6.25%.</p>
  </body>
</html>
"#,
        );
        let sections = vec![
            ExtractSection {
                name: "rent_roll_table".to_owned(),
                r#type: "table".to_owned(),
                anchor_heading: Some("(?i)rent roll".to_owned()),
                index: Some(0),
                anchor: None,
                pattern: None,
                within_chars: None,
                sheet: None,
                range: None,
                ..Default::default()
            },
            ExtractSection {
                name: "income_cap_section".to_owned(),
                r#type: "section".to_owned(),
                anchor_heading: Some("(?i)income capitali[sz]ation".to_owned()),
                index: None,
                anchor: None,
                pattern: None,
                within_chars: None,
                sheet: None,
                range: None,
                ..Default::default()
            },
            ExtractSection {
                name: "as_of_date".to_owned(),
                r#type: "text_match".to_owned(),
                anchor_heading: None,
                index: None,
                anchor: Some("(?i)as of".to_owned()),
                pattern: Some(r"\w+ \d{1,2},? \d{4}".to_owned()),
                within_chars: Some(100),
                sheet: None,
                range: None,
                ..Default::default()
            },
        ];

        let extracted = extract(&doc, &sections).expect("extract html sections");

        let table = extracted
            .get("rent_roll_table")
            .expect("table extract present");
        assert_eq!(table["columns"], json!(["Tenant", "SF"]));
        assert_eq!(table["row_count"], json!(1));

        let section = extracted
            .get("income_cap_section")
            .expect("section extract present");
        assert_eq!(section["heading"], json!("Income Capitalization"));

        let text_match = extracted
            .get("as_of_date")
            .expect("text match extract present");
        assert_eq!(text_match["matched"], json!("June 15, 2024"));
    }
}
