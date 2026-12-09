use crate::dsl::assertions::{Assertion, NamedAssertion};
use crate::dsl::parser::{ContentHashConfig, ExtractSection, FingerprintDefinition};
use std::collections::BTreeSet;

const SUPPORTED_FORMATS: &[&str] = &[
    "xlsx", "csv", "pdf", "markdown", "text", "html", "json", "jsonl", "parquet", "xml",
];
const SUPPORTED_EXTRACT_TYPES: &[&str] = &[
    "range",
    "table",
    "section",
    "text_match",
    "region",
    "element",
    "records",
];

pub fn validate_definition(definition: &FingerprintDefinition) -> Result<(), String> {
    validate_format(&definition.format)?;

    for assertion in &definition.assertions {
        validate_assertion(&definition.format, assertion)?;
    }

    validate_extract_sections(&definition.format, &definition.extract)?;
    validate_content_hash(&definition.extract, definition.content_hash.as_ref())?;

    Ok(())
}

fn validate_format(format: &str) -> Result<(), String> {
    if SUPPORTED_FORMATS.contains(&format) {
        Ok(())
    } else {
        Err(format!(
            "unsupported format '{format}'; supported formats are {}",
            SUPPORTED_FORMATS.join(", ")
        ))
    }
}

fn validate_assertion(format: &str, assertion: &NamedAssertion) -> Result<(), String> {
    match &assertion.assertion {
        Assertion::HeaderTokenSearch {
            page,
            tokens,
            min_matches,
            max_matches,
            ..
        } => {
            require_html_format("header_token_search", format)?;
            if matches!(page, Some(0)) {
                return Err("header_token_search.page must be >= 1".to_owned());
            }
            if tokens.is_empty() {
                return Err("header_token_search.tokens must contain at least one token".to_owned());
            }
            if tokens.iter().any(|token| token.trim().is_empty()) {
                return Err(
                    "header_token_search.tokens must not contain empty token patterns".to_owned(),
                );
            }
            let token_count = tokens.len() as u64;
            if *min_matches > token_count {
                return Err(format!(
                    "header_token_search.min_matches ({min_matches}) exceeds token count ({token_count})"
                ));
            }
            if let Some(max_matches) = max_matches {
                if *max_matches < *min_matches {
                    return Err(format!(
                        "header_token_search.max_matches ({max_matches}) must be >= min_matches ({min_matches})"
                    ));
                }
                if *max_matches > token_count {
                    return Err(format!(
                        "header_token_search.max_matches ({max_matches}) exceeds token count ({token_count})"
                    ));
                }
            }
        }
        Assertion::DominantColumnCount {
            count,
            sample_pages,
            ..
        } => {
            require_html_format("dominant_column_count", format)?;
            if *count == 0 {
                return Err("dominant_column_count.count must be >= 1".to_owned());
            }
            if *sample_pages == 0 {
                return Err("dominant_column_count.sample_pages must be >= 1".to_owned());
            }
        }
        Assertion::FullWidthRow { pattern, min_cells } => {
            require_html_format("full_width_row", format)?;
            if pattern.trim().is_empty() {
                return Err("full_width_row.pattern must not be empty".to_owned());
            }
            if *min_cells == 0 {
                return Err("full_width_row.min_cells must be >= 1".to_owned());
            }
        }
        Assertion::PageSectionCount { min, max } => {
            require_html_format("page_section_count", format)?;
            validate_bounds("page_section_count", *min, *max)?;
        }
        Assertion::NodeExists { selector } => {
            require_selector_html_format("node_exists", format)?;
            validate_selector("node_exists.selector", selector)?;
        }
        Assertion::NodeCount { selector, min, max } => {
            require_selector_html_format("node_count", format)?;
            validate_selector("node_count.selector", selector)?;
            validate_usize_bounds("node_count", *min, *max)?;
        }
        Assertion::NodeTextRegex {
            selector,
            min_matches,
            computed_text_align,
            ..
        } => {
            require_selector_html_format("node_text_regex", format)?;
            validate_selector("node_text_regex.selector", selector)?;
            validate_text_align(computed_text_align.as_deref())?;
            if *min_matches == 0 {
                return Err("node_text_regex.min_matches must be >= 1".to_owned());
            }
        }
        Assertion::AttrRegex {
            selector,
            attr,
            min_matches,
            ..
        } => {
            require_selector_html_format("attr_regex", format)?;
            validate_selector("attr_regex.selector", selector)?;
            if attr.trim().is_empty() {
                return Err("attr_regex.attr must not be empty".to_owned());
            }
            if *min_matches == 0 {
                return Err("attr_regex.min_matches must be >= 1".to_owned());
            }
        }
        Assertion::PageCount { min, max } => {
            validate_bounds("page_count", *min, *max)?;
        }
        Assertion::JsonPathExists(path) => {
            require_json_format("json_path_exists", format)?;
            validate_json_path("json_path_exists.path", path)?;
        }
        Assertion::JsonPathType { path, json_type } => {
            require_json_format("json_path_type", format)?;
            validate_json_path("json_path_type.path", path)?;
            if !crate::document::json::JSON_TYPES.contains(&json_type.as_str()) {
                return Err(format!(
                    "json_path_type.json_type '{json_type}' is not one of {}",
                    crate::document::json::JSON_TYPES.join(", ")
                ));
            }
        }
        Assertion::JsonArrayLen { path, min, max } => {
            require_json_format("json_array_len", format)?;
            validate_json_path("json_array_len.path", path)?;
            validate_bounds("json_array_len", *min, *max)?;
        }
        Assertion::JsonKeysInclude { path, keys } => {
            require_json_format("json_keys_include", format)?;
            validate_json_path("json_keys_include.path", path)?;
            if keys.is_empty() || keys.iter().any(|key| key.is_empty()) {
                return Err(
                    "json_keys_include.keys must contain at least one non-empty key".to_owned(),
                );
            }
        }
        Assertion::JsonRecordCount { min, max } => {
            require_json_format("json_record_count", format)?;
            validate_bounds("json_record_count", *min, *max)?;
        }
        Assertion::XmlRoot(root) => {
            require_xml_format("xml_root", format)?;
            if root.trim().is_empty() || root.contains(['/', ':', ' ']) {
                return Err(
                    "xml_root must be a local element name (no '/', ':' or spaces)".to_owned(),
                );
            }
        }
        Assertion::XmlNamespace(_) => {
            require_xml_format("xml_namespace", format)?;
        }
        Assertion::XmlPathExists(path) => {
            require_xml_format("xml_path_exists", format)?;
            crate::document::xml::validate_path(path)
                .map_err(|error| format!("xml_path_exists.path: {error}"))?;
        }
        Assertion::XmlPathCount { path, min, max } => {
            require_xml_format("xml_path_count", format)?;
            crate::document::xml::validate_path(path)
                .map_err(|error| format!("xml_path_count.path: {error}"))?;
            validate_bounds("xml_path_count", *min, *max)?;
        }
        Assertion::XmlAttrRegex {
            path,
            attr,
            pattern,
            min_matches,
        } => {
            require_xml_format("xml_attr_regex", format)?;
            crate::document::xml::validate_path(path)
                .map_err(|error| format!("xml_attr_regex.path: {error}"))?;
            if attr.trim().is_empty() || attr.contains(':') {
                return Err(
                    "xml_attr_regex.attr must be a local attribute name (no prefix)".to_owned(),
                );
            }
            regex::Regex::new(pattern)
                .map_err(|error| format!("xml_attr_regex.pattern is not a valid regex: {error}"))?;
            if *min_matches == 0 {
                return Err("xml_attr_regex.min_matches must be >= 1".to_owned());
            }
        }
        Assertion::XmlTextRegex {
            path,
            pattern,
            min_matches,
        } => {
            require_xml_format("xml_text_regex", format)?;
            crate::document::xml::validate_path(path)
                .map_err(|error| format!("xml_text_regex.path: {error}"))?;
            regex::Regex::new(pattern)
                .map_err(|error| format!("xml_text_regex.pattern is not a valid regex: {error}"))?;
            if *min_matches == 0 {
                return Err("xml_text_regex.min_matches must be >= 1".to_owned());
            }
        }
        Assertion::ParquetColumnExists(column) => {
            require_parquet_format("parquet_column_exists", format)?;
            validate_parquet_column("parquet_column_exists", column)?;
        }
        Assertion::ParquetColumnType {
            column,
            parquet_type,
        } => {
            require_parquet_format("parquet_column_type", format)?;
            validate_parquet_column("parquet_column_type", column)?;
            if parquet_type.trim().is_empty() {
                return Err("parquet_column_type.parquet_type must not be empty".to_owned());
            }
        }
        Assertion::ParquetRowCount { min, max } => {
            require_parquet_format("parquet_row_count", format)?;
            validate_bounds("parquet_row_count", *min, *max)?;
        }
        Assertion::ParquetRowGroups { min, max } => {
            require_parquet_format("parquet_row_groups", format)?;
            validate_bounds("parquet_row_groups", *min, *max)?;
        }
        Assertion::ParquetKvMetadata { key, pattern } => {
            require_parquet_format("parquet_kv_metadata", format)?;
            if key.trim().is_empty() {
                return Err("parquet_kv_metadata.key must not be empty".to_owned());
            }
            if let Some(pattern) = pattern {
                regex::Regex::new(pattern).map_err(|error| {
                    format!("parquet_kv_metadata.pattern is not a valid regex: {error}")
                })?;
            }
        }
        _ => {}
    }

    Ok(())
}

fn require_xml_format(assertion_name: &str, format: &str) -> Result<(), String> {
    if format == "xml" {
        Ok(())
    } else {
        Err(format!(
            "assertion '{assertion_name}' requires format 'xml', found '{format}'"
        ))
    }
}

fn require_parquet_format(assertion_name: &str, format: &str) -> Result<(), String> {
    if format == "parquet" {
        Ok(())
    } else {
        Err(format!(
            "assertion '{assertion_name}' requires format 'parquet', found '{format}'"
        ))
    }
}

fn validate_parquet_column(assertion_name: &str, column: &str) -> Result<(), String> {
    if column.trim().is_empty() {
        Err(format!("{assertion_name}.column must not be empty"))
    } else {
        Ok(())
    }
}

fn require_json_format(assertion_name: &str, format: &str) -> Result<(), String> {
    if format == "json" || format == "jsonl" {
        Ok(())
    } else {
        Err(format!(
            "assertion '{assertion_name}' requires format 'json' or 'jsonl', found '{format}'"
        ))
    }
}

/// A path must be well-formed (`$`, `.key`, `[n]`); the same grammar the runtime uses.
fn validate_json_path(field_name: &str, path: &str) -> Result<(), String> {
    crate::document::json::resolve_path(&serde_json::Value::Null, path)
        .map(|_| ())
        .map_err(|error| format!("{field_name}: {error}"))
}

fn require_html_format(assertion_name: &str, format: &str) -> Result<(), String> {
    if format == "html" {
        Ok(())
    } else {
        Err(format!(
            "assertion '{assertion_name}' requires format 'html', found '{format}'"
        ))
    }
}

fn require_selector_html_format(assertion_name: &str, format: &str) -> Result<(), String> {
    if format == "html" {
        Ok(())
    } else {
        Err(format!(
            "selector assertion '{assertion_name}' is html-only and requires format 'html', found '{format}'. For pdf fingerprints, use text_regex/heading_regex/table assertions over text_path plus page_count/metadata_regex, or supply richer structure from an upstream extractor instead of adding fingerprint heuristics."
        ))
    }
}

fn validate_selector(field_name: &str, selector: &str) -> Result<(), String> {
    if selector.trim().is_empty() {
        return Err(format!("{field_name} must not be empty"));
    }
    scraper::Selector::parse(selector)
        .map_err(|error| format!("invalid CSS selector in {field_name} '{selector}': {error:?}"))?;
    Ok(())
}

fn validate_bounds(name: &str, min: Option<u64>, max: Option<u64>) -> Result<(), String> {
    if min.is_none() && max.is_none() {
        return Err(format!("{name} requires at least one of 'min' or 'max'"));
    }

    if let (Some(min), Some(max)) = (min, max)
        && min > max
    {
        return Err(format!("{name}.min ({min}) must be <= {name}.max ({max})"));
    }

    Ok(())
}

fn validate_usize_bounds(name: &str, min: Option<usize>, max: Option<usize>) -> Result<(), String> {
    if min.is_none() && max.is_none() {
        return Err(format!("{name} requires at least one of 'min' or 'max'"));
    }

    if let (Some(min), Some(max)) = (min, max)
        && min > max
    {
        return Err(format!("{name}.min ({min}) must be <= {name}.max ({max})"));
    }

    Ok(())
}

fn validate_text_align(value: Option<&str>) -> Result<(), String> {
    if value.is_some_and(|value| !matches!(value, "center" | "left" | "right" | "justify")) {
        return Err("computed_text_align must be center, left, right, or justify".to_owned());
    }
    Ok(())
}

fn validate_extract_sections(format: &str, extract: &[ExtractSection]) -> Result<(), String> {
    for section in extract {
        if section.name.trim().is_empty() {
            return Err("extract.name must not be empty".to_owned());
        }
        if section.reporting_date.is_some() && section.r#type != "region" {
            return Err("reporting_date is supported only on HTML region extracts".to_owned());
        }
        if section.computed_text_align.is_some() && section.r#type != "region" {
            return Err("computed_text_align is supported only on HTML region extracts".to_owned());
        }

        match section.r#type.as_str() {
            "range" => {
                require_extract_field(section, section.sheet.as_ref(), "sheet")?;
                require_extract_field(section, section.range.as_ref(), "range")?;
            }
            "table" | "section" => {
                require_extract_field(section, section.anchor_heading.as_ref(), "anchor_heading")?;
            }
            "text_match" => {
                require_extract_field(section, section.anchor.as_ref(), "anchor")?;
                require_extract_field(section, section.pattern.as_ref(), "pattern")?;
                if section.within_chars.is_none() {
                    return Err(format!(
                        "extract '{}' of type '{}' requires field 'within_chars'",
                        section.name, section.r#type
                    ));
                }
            }
            "region" => {
                require_region_html_format(format)?;
                validate_text_align(section.computed_text_align.as_deref())?;
                if let Some(config) = &section.reporting_date {
                    validate_selector("region.reporting_date.selector", &config.selector)?;
                    if config.text_regex.trim().is_empty() {
                        return Err("region.reporting_date.text_regex must not be empty".to_owned());
                    }
                    validate_optional_region_regex(
                        &section.name,
                        "reporting_date.text_regex",
                        Some(&config.text_regex),
                    )?;
                }
                require_extract_field(
                    section,
                    section.anchor_selector.as_ref(),
                    "anchor_selector",
                )?;
                require_extract_field(section, section.stop_selector.as_ref(), "stop_selector")?;
                if let Some(selector) = &section.anchor_selector {
                    validate_selector("region.anchor_selector", selector)?;
                }
                if let Some(selector) = &section.stop_selector {
                    validate_selector("region.stop_selector", selector)?;
                }
                if let Some(selector) = &section.stop_scanning_at_selector {
                    validate_selector("region.stop_scanning_at_selector", selector)?;
                }
                validate_optional_region_regex(
                    &section.name,
                    "stop_scanning_at_text_regex",
                    section.stop_scanning_at_text_regex.as_ref(),
                )?;
                validate_optional_region_regex(
                    &section.name,
                    "anchor_text_regex",
                    section.anchor_text_regex.as_ref(),
                )?;
                validate_optional_region_regex(
                    &section.name,
                    "stop_text_regex",
                    section.stop_text_regex.as_ref(),
                )?;
                for pattern in &section.continue_past {
                    if pattern.trim().is_empty() {
                        return Err(format!(
                            "extract '{}' of type 'region' has empty continue_past pattern",
                            section.name
                        ));
                    }
                    regex::Regex::new(pattern).map_err(|error| {
                        format!(
                            "extract '{}' of type 'region' has invalid continue_past regex '{}': {error}",
                            section.name, pattern
                        )
                    })?;
                }
            }
            "element" => {
                require_element_html_format(format)?;
                require_extract_field(section, section.selector.as_ref(), "selector")?;
                if let Some(selector) = &section.selector {
                    validate_selector("element.selector", selector)?;
                }
                validate_optional_element_regex(section.text_regex.as_deref())?;
            }
            "records" => {
                if format != "xml" {
                    return Err(format!(
                        "extract '{}' of type 'records' requires format 'xml', found '{format}'",
                        section.name
                    ));
                }
                require_extract_field(section, section.record_path.as_ref(), "record_path")?;
                if let Some(record_path) = &section.record_path {
                    crate::document::xml::validate_path(record_path).map_err(|error| {
                        format!("extract '{}' record_path: {error}", section.name)
                    })?;
                }
                let mut seen = std::collections::BTreeSet::new();
                for column in &section.columns {
                    if column.trim().is_empty() || column.contains(['/', ':', '[', ']', '@', '*']) {
                        return Err(format!(
                            "extract '{}' columns must be local child element names (no '/', ':', predicates or '@'), found '{column}'",
                            section.name
                        ));
                    }
                    if !seen.insert(column.as_str()) {
                        return Err(format!(
                            "extract '{}' lists column '{column}' twice",
                            section.name
                        ));
                    }
                }
            }
            other => {
                return Err(format!(
                    "unsupported extract type '{other}'; supported extract types are {}",
                    SUPPORTED_EXTRACT_TYPES.join(", ")
                ));
            }
        }
    }

    Ok(())
}

fn validate_optional_region_regex(
    extract_name: &str,
    field_name: &str,
    pattern: Option<&String>,
) -> Result<(), String> {
    let Some(pattern) = pattern else {
        return Ok(());
    };
    if pattern.trim().is_empty() {
        return Err(format!(
            "extract '{extract_name}' of type 'region' has empty {field_name} pattern"
        ));
    }
    regex::Regex::new(pattern).map_err(|error| {
        format!(
            "extract '{extract_name}' of type 'region' has invalid {field_name} regex '{pattern}': {error}"
        )
    })?;
    Ok(())
}

fn require_region_html_format(format: &str) -> Result<(), String> {
    if format == "html" {
        Ok(())
    } else {
        Err(format!(
            "extract type 'region' is html-only and requires format 'html', found '{format}'. For pdf fingerprints, use text_path-backed section/table/text_match extracts plus page_count/metadata_regex, or supply richer structure from an upstream extractor instead of adding fingerprint heuristics."
        ))
    }
}

fn require_element_html_format(format: &str) -> Result<(), String> {
    if format == "html" {
        Ok(())
    } else {
        Err(format!(
            "extract type 'element' is html-only and requires format 'html', found '{format}'. For pdf fingerprints, use text_path-backed section/table/text_match extracts plus page_count/metadata_regex, or supply DOM structure from an upstream extractor."
        ))
    }
}

fn validate_optional_element_regex(pattern: Option<&str>) -> Result<(), String> {
    let Some(pattern) = pattern else {
        return Ok(());
    };
    if pattern.trim().is_empty() {
        return Err("element extract 'text_regex' must not be empty".to_owned());
    }
    regex::Regex::new(pattern)
        .map(|_| ())
        .map_err(|error| format!("invalid element text_regex '{pattern}': {error}"))
}

fn require_extract_field(
    section: &ExtractSection,
    value: Option<&String>,
    field: &str,
) -> Result<(), String> {
    if value.is_some() {
        Ok(())
    } else {
        Err(format!(
            "extract '{}' of type '{}' requires field '{field}'",
            section.name, section.r#type
        ))
    }
}

fn validate_content_hash(
    extract: &[ExtractSection],
    content_hash: Option<&ContentHashConfig>,
) -> Result<(), String> {
    let Some(content_hash) = content_hash else {
        return Ok(());
    };

    if content_hash.algorithm != "blake3" {
        return Err(format!(
            "unsupported content_hash.algorithm '{}'; supported algorithms are blake3",
            content_hash.algorithm
        ));
    }

    if content_hash.over.is_empty() {
        return Err("content_hash.over must contain at least one extract name".to_owned());
    }

    let extract_names: BTreeSet<&str> = extract
        .iter()
        .map(|section| section.name.as_str())
        .collect();
    for extract_name in &content_hash.over {
        if !extract_names.contains(extract_name.as_str()) {
            return Err(format!(
                "content_hash.over references unknown extract '{extract_name}'"
            ));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_html_definition() -> FingerprintDefinition {
        FingerprintDefinition {
            fingerprint_id: "compile-html.v1".to_owned(),
            format: "html".to_owned(),
            valid_from: None,
            valid_until: None,
            parent: None,
            assertions: vec![
                NamedAssertion {
                    name: Some("header_tokens".to_owned()),
                    assertion: Assertion::HeaderTokenSearch {
                        page: Some(1),
                        index: Some(0),
                        tokens: vec!["(?i)portfolio company".to_owned(), "(?i)coupon".to_owned()],
                        min_matches: 1,
                        max_matches: Some(2),
                    },
                },
                NamedAssertion {
                    name: Some("dominant_columns".to_owned()),
                    assertion: Assertion::DominantColumnCount {
                        count: 6,
                        tolerance: 1,
                        sample_pages: 3,
                    },
                },
                NamedAssertion {
                    name: Some("full_width_row".to_owned()),
                    assertion: Assertion::FullWidthRow {
                        pattern: "(?i)^software$".to_owned(),
                        min_cells: 6,
                    },
                },
                NamedAssertion {
                    name: Some("page_sections".to_owned()),
                    assertion: Assertion::PageSectionCount {
                        min: Some(2),
                        max: Some(5),
                    },
                },
            ],
            extract: vec![ExtractSection {
                name: "schedule_table".to_owned(),
                r#type: "table".to_owned(),
                anchor_heading: Some("(?i)schedule of investments".to_owned()),
                index: Some(0),
                anchor: None,
                pattern: None,
                within_chars: None,
                sheet: None,
                range: None,
                ..Default::default()
            }],
            content_hash: Some(ContentHashConfig {
                algorithm: "blake3".to_owned(),
                over: vec!["schedule_table".to_owned()],
            }),
        }
    }

    #[test]
    fn validate_definition_accepts_supported_html_rules() {
        validate_definition(&base_html_definition()).expect("html definition should validate");
    }

    #[test]
    fn validate_definition_rejects_unsupported_format() {
        let mut definition = base_html_definition();
        // `xml` used to be the example of an unsupported format; it is native now (bd-yq3).
        definition.format = "docx".to_owned();

        let error = validate_definition(&definition).expect_err("unsupported format should fail");
        assert!(error.contains("unsupported format 'docx'"));
    }

    #[test]
    fn validate_definition_rejects_html_assertions_on_non_html_format() {
        let mut definition = base_html_definition();
        definition.format = "markdown".to_owned();

        let error = validate_definition(&definition).expect_err("html-only assertions should fail");
        assert!(error.contains("requires format 'html'"));
    }

    #[test]
    fn validate_definition_rejects_invalid_html_assertion_parameters() {
        let mut definition = base_html_definition();
        definition.assertions[0].assertion = Assertion::HeaderTokenSearch {
            page: Some(0),
            index: None,
            tokens: vec!["".to_owned()],
            min_matches: 2,
            max_matches: Some(1),
        };

        let error = validate_definition(&definition).expect_err("invalid params should fail");
        assert!(error.contains("page must be >= 1"));
    }

    #[test]
    fn validate_definition_rejects_extract_and_content_hash_mismatches() {
        let mut definition = base_html_definition();
        definition.extract[0].anchor_heading = None;
        definition.content_hash = Some(ContentHashConfig {
            algorithm: "sha256".to_owned(),
            over: vec!["missing".to_owned()],
        });

        let error = validate_definition(&definition).expect_err("invalid extract should fail");
        assert!(error.contains("requires field 'anchor_heading'"));
    }

    #[test]
    fn validate_definition_rejects_empty_page_section_count_bounds() {
        let mut definition = base_html_definition();
        definition.assertions[3].assertion = Assertion::PageSectionCount {
            min: None,
            max: None,
        };

        let error = validate_definition(&definition).expect_err("missing bounds should fail");
        assert!(error.contains("requires at least one of 'min' or 'max'"));
    }

    #[test]
    fn validate_definition_accepts_selector_assertions() {
        let mut definition = base_html_definition();
        definition.assertions = vec![
            NamedAssertion {
                name: Some("node_exists".to_owned()),
                assertion: Assertion::NodeExists {
                    selector: "div[style*=\"text-align:center\"]".to_owned(),
                },
            },
            NamedAssertion {
                name: Some("node_count".to_owned()),
                assertion: Assertion::NodeCount {
                    selector: "table".to_owned(),
                    min: Some(1),
                    max: Some(200),
                },
            },
            NamedAssertion {
                name: Some("node_text_regex".to_owned()),
                assertion: Assertion::NodeTextRegex {
                    selector: "div".to_owned(),
                    pattern: "(?i)schedule of investments".to_owned(),
                    min_matches: 1,
                    computed_text_align: None,
                },
            },
            NamedAssertion {
                name: Some("attr_regex".to_owned()),
                assertion: Assertion::AttrRegex {
                    selector: "p".to_owned(),
                    attr: "class".to_owned(),
                    pattern: "(?i)RRH".to_owned(),
                    min_matches: 1,
                },
            },
        ];

        validate_definition(&definition).expect("selector definition should validate");
    }

    #[test]
    fn validate_definition_rejects_malformed_selector() {
        let mut definition = base_html_definition();
        definition.assertions = vec![NamedAssertion {
            name: Some("bad_selector".to_owned()),
            assertion: Assertion::NodeExists {
                selector: "div[".to_owned(),
            },
        }];

        let error = validate_definition(&definition).expect_err("bad selector should fail");
        assert!(error.contains("invalid CSS selector"));
    }

    #[test]
    fn validate_definition_rejects_invalid_region_text_filter_regex() {
        let mut definition = base_html_definition();
        definition.extract = vec![ExtractSection {
            name: "schedule_region".to_owned(),
            r#type: "region".to_owned(),
            anchor_selector: Some("h1".to_owned()),
            anchor_text_regex: Some("(".to_owned()),
            stop_selector: Some("h2".to_owned()),
            ..Default::default()
        }];
        definition.content_hash = None;

        let error = validate_definition(&definition).expect_err("bad region regex should fail");
        assert!(error.contains("invalid anchor_text_regex regex"));
    }

    #[test]
    fn validate_definition_rejects_selector_assertions_on_non_html_format() {
        let mut definition = base_html_definition();
        definition.format = "xlsx".to_owned();
        definition.assertions = vec![NamedAssertion {
            name: Some("selector_on_xlsx".to_owned()),
            assertion: Assertion::NodeExists {
                selector: "h1".to_owned(),
            },
        }];

        let error = validate_definition(&definition).expect_err("selector on xlsx should fail");
        assert!(error.contains("html-only"));
    }

    #[test]
    fn validate_definition_rejects_invalid_selector_assertion_parameters() {
        let mut definition = base_html_definition();
        definition.assertions = vec![NamedAssertion {
            name: Some("invalid_node_count".to_owned()),
            assertion: Assertion::NodeCount {
                selector: "table".to_owned(),
                min: Some(5),
                max: Some(2),
            },
        }];

        let error = validate_definition(&definition).expect_err("invalid node_count should fail");
        assert!(error.contains("node_count.min (5) must be <= node_count.max (2)"));
    }
}
