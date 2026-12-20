// Licensed to the Apache Software Foundation (ASF) under one
// or more contributor license agreements.  See the NOTICE file
// distributed with this work for additional information
// regarding copyright ownership.  The ASF licenses this file
// to you under the Apache License, Version 2.0 (the
// "License"); you may not use this file except in compliance
// with the License.  You may obtain a copy of the License at
//
//   http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing,
// software distributed under the License is distributed on an
// "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
// KIND, either express or implied.  See the License for the
// specific language governing permissions and limitations
// under the License.

use serde_json::{json, Map, Value};

use crate::error::{ConversionError, Result};

pub fn deserialize_tmdl(text: &str) -> Result<Value> {
    deserialize_tmdl_documents(&[("model.tmdl".into(), text.to_string())])
}

pub fn deserialize_tmdl_documents(documents: &[(String, String)]) -> Result<Value> {
    let mut database = Map::new();
    let mut model = Map::new();
    let mut tables: Vec<Value> = Vec::new();
    let mut relationships: Vec<Value> = Vec::new();
    for (_, text) in documents {
        parse_document(
            text,
            &mut database,
            &mut model,
            &mut tables,
            &mut relationships,
        )?;
    }
    for table in &mut tables {
        if let Some(object) = table.as_object_mut() {
            mark_calculated_table_columns(object);
        }
    }
    if !tables.is_empty() {
        model.insert("tables".into(), Value::Array(tables));
    }
    if !relationships.is_empty() {
        model.insert("relationships".into(), Value::Array(relationships));
    }
    if !database.contains_key("name") {
        database.insert("name".into(), json!("semantic_model"));
    }
    database.insert("model".into(), Value::Object(model));
    let mut document = Value::Object(database);
    reorder_tom(&mut document, "database");
    Ok(document)
}

/// TOM serializes TMSL properties in a fixed order. The converter copies those
/// properties into the Power BI stash in that order, so the Rust reader emits
/// the same order and the YAML stays byte-identical to the Python converter.
fn reorder_tom(value: &mut Value, kind: &str) {
    match value {
        Value::Array(items) => {
            for item in items {
                reorder_tom(item, kind);
            }
        }
        Value::Object(object) => {
            let order: &[&str] = match kind {
                "database" => &["name", "compatibilityLevel", "model"],
                "model" => &[
                    "description",
                    "culture",
                    "dataAccessOptions",
                    "defaultPowerBIDataSourceVersion",
                    "sourceQueryCulture",
                    "tables",
                    "relationships",
                    "cultures",
                    "perspectives",
                    "roles",
                    "expressions",
                    "queryGroups",
                    "annotations",
                ],
                "table" => &[
                    "name",
                    "isHidden",
                    "isPrivate",
                    "showAsVariationsOnly",
                    "lineageTag",
                    "description",
                    "dataCategory",
                    "calculationGroup",
                    "columns",
                    "partitions",
                    "measures",
                    "hierarchies",
                    "annotations",
                ],
                "column" => &[
                    "type",
                    "name",
                    "dataType",
                    "isNameInferred",
                    "isHidden",
                    "description",
                    "isKey",
                    "isUnique",
                    "sourceColumn",
                    "expression",
                    "formatString",
                    "displayFolder",
                    "sortByColumn",
                    "lineageTag",
                    "dataCategory",
                    "summarizeBy",
                    "variations",
                    "changedProperties",
                    "annotations",
                ],
                "partition" => &["name", "mode", "source"],
                "variation" => &["name", "relationship", "defaultHierarchy", "isDefault"],
                "level" => &["name", "ordinal", "column"],
                "relationship" => &[
                    "name",
                    "toCardinality",
                    "fromTable",
                    "fromColumn",
                    "toTable",
                    "toColumn",
                    "isActive",
                ],
                "hierarchy" => &["name", "lineageTag", "levels", "annotations"],
                _ => &[],
            };
            let child_kind = |key: &str| match (kind, key) {
                ("database", "model") => "model",
                ("model", "tables") => "table",
                ("model", "relationships") => "relationship",
                ("table", "columns") => "column",
                ("table", "partitions") => "partition",
                ("table", "hierarchies") => "hierarchy",
                ("column", "variations") => "variation",
                ("hierarchy", "levels") => "level",
                _ => "",
            };
            for (key, child) in object.iter_mut() {
                let next = child_kind(key);
                if !next.is_empty() {
                    reorder_tom(child, next);
                }
            }
            if order.is_empty() {
                return;
            }
            let mut reordered = Map::new();
            for key in order {
                if let Some(child) = object.remove(*key) {
                    reordered.insert((*key).to_string(), child);
                }
            }
            for (key, child) in object.iter() {
                reordered.insert(key.clone(), child.clone());
            }
            *object = reordered;
        }
        _ => {}
    }
}

fn parse_document(
    text: &str,
    database: &mut Map<String, Value>,
    model: &mut Map<String, Value>,
    tables: &mut Vec<Value>,
    relationships: &mut Vec<Value>,
) -> Result<()> {
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0;
    let mut pending_description: Option<String> = None;
    while index < lines.len() {
        let raw = lines[index];
        let indent = indent_of(raw);
        let line = raw.trim();
        index += 1;
        if line.is_empty() {
            continue;
        }
        if let Some(description) = line.strip_prefix("///") {
            pending_description = Some(description.trim().to_string());
            continue;
        }
        if let Some(rest) = line.strip_prefix("database") {
            let name = rest.trim();
            if !name.is_empty() {
                database.insert("name".into(), json!(unquote_name(name)));
            }
            read_database_properties(&lines, &mut index, indent, database)?;
            continue;
        }
        if line.starts_with("model ") || line == "model" {
            if let Some(description) = pending_description.take() {
                model.insert("description".into(), json!(description));
            }
            read_model_body(&lines, &mut index, indent, model, tables, relationships)?;
            continue;
        }
        if line.starts_with("table ") {
            let mut table = parse_table_header(line, pending_description.take());
            read_table_body(&lines, &mut index, indent, &mut table)?;
            mark_calculated_table_columns(&mut table);
            merge_table(tables, table);
            continue;
        }
        if line.starts_with("relationship ") {
            let mut relationship = Map::new();
            relationship.insert(
                "name".into(),
                json!(unquote_name(line["relationship".len()..].trim())),
            );
            read_properties(&lines, &mut index, indent, &mut relationship)?;
            split_column_ref(&mut relationship, "fromColumn", "fromTable", "fromColumn");
            split_column_ref(&mut relationship, "toColumn", "toTable", "toColumn");
            relationships.push(Value::Object(relationship));
            continue;
        }
        if line.starts_with("ref table ") {
            continue;
        }
        if line.starts_with("annotation ") {
            let (name, value) = parse_annotation(line);
            push_annotation(model, name, value);
            continue;
        }
        if let Some((key, value)) = split_property(line) {
            model.insert(key, value);
        }
    }
    Ok(())
}

fn read_model_body(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    model: &mut Map<String, Value>,
    tables: &mut Vec<Value>,
    relationships: &mut Vec<Value>,
) -> Result<()> {
    let mut pending_description = None;
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        *index += 1;
        if let Some(description) = line.strip_prefix("///") {
            pending_description = Some(description.trim().to_string());
            continue;
        }
        if line.starts_with("table ") {
            let mut table = parse_table_header(line, pending_description.take());
            read_table_body(lines, index, indent, &mut table)?;
            mark_calculated_table_columns(&mut table);
            merge_table(tables, table);
            continue;
        }
        if line.starts_with("relationship ") {
            let mut relationship = Map::new();
            relationship.insert(
                "name".into(),
                json!(unquote_name(line["relationship".len()..].trim())),
            );
            read_properties(lines, index, indent, &mut relationship)?;
            split_column_ref(&mut relationship, "fromColumn", "fromTable", "fromColumn");
            split_column_ref(&mut relationship, "toColumn", "toTable", "toColumn");
            relationships.push(Value::Object(relationship));
            continue;
        }
        if line.starts_with("ref table ") {
            continue;
        }
        if line.starts_with("role ") {
            let mut role = Map::new();
            role.insert(
                "name".into(),
                json!(unquote_name(line["role".len()..].trim())),
            );
            read_role(lines, index, indent, &mut role)?;
            push_child(model, "roles", Value::Object(role));
            continue;
        }
        if line.starts_with("perspective ") {
            let mut perspective = Map::new();
            perspective.insert(
                "name".into(),
                json!(unquote_name(line["perspective".len()..].trim())),
            );
            read_perspective(lines, index, indent, &mut perspective)?;
            push_child(model, "perspectives", Value::Object(perspective));
            continue;
        }
        if line.starts_with("cultureInfo ") {
            let mut culture = Map::new();
            culture.insert(
                "name".into(),
                json!(unquote_name(line["cultureInfo".len()..].trim())),
            );
            skip_block(lines, index, indent);
            push_child(model, "cultures", Value::Object(culture));
            continue;
        }
        if line.starts_with("expression ") {
            let rest = line["expression".len()..].trim();
            let (name, expression) = rest.split_once('=').unwrap_or((rest, ""));
            let mut item = Map::new();
            item.insert("name".into(), json!(unquote_name(name.trim())));
            item.insert("kind".into(), json!("m"));
            item.insert("expression".into(), json!(unquote_value(expression.trim())));
            skip_block(lines, index, indent);
            push_child(model, "expressions", Value::Object(item));
            continue;
        }
        if line.starts_with("queryGroup ") {
            push_child(
                model,
                "queryGroups",
                json!({"folder": unquote_name(line["queryGroup".len()..].trim())}),
            );
            skip_block(lines, index, indent);
            continue;
        }
        if line.starts_with("annotation ") {
            let (name, value) = parse_annotation(line);
            push_annotation(model, name, value);
            continue;
        }
        if line == "dataAccessOptions" {
            let mut options = Map::new();
            read_flag_block(lines, index, indent, &mut options);
            model.insert("dataAccessOptions".into(), Value::Object(options));
            continue;
        }
        if let Some((key, value)) = split_property(line) {
            model.insert(key, value);
        } else {
            model.insert(line.to_string(), json!(true));
        }
    }
    Ok(())
}

fn parse_table_header(line: &str, description: Option<String>) -> Map<String, Value> {
    let mut table = Map::new();
    table.insert(
        "name".into(),
        json!(unquote_name(line["table".len()..].trim())),
    );
    if let Some(description) = description {
        table.insert("description".into(), json!(description));
    }
    table
}

fn read_table_body(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    table: &mut Map<String, Value>,
) -> Result<()> {
    let mut pending_description = None;
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        *index += 1;
        if let Some(description) = line.strip_prefix("///") {
            pending_description = Some(description.trim().to_string());
            continue;
        }
        if line.starts_with("column ") {
            let mut column = parse_column(line, pending_description.take());
            read_column_body(lines, index, indent, &mut column)?;
            push_child(table, "columns", Value::Object(column));
            continue;
        }
        if line.starts_with("measure ") {
            let mut measure =
                parse_measure(lines, index, indent, line, pending_description.take())?;
            read_measure_body(lines, index, indent, &mut measure)?;
            push_child(table, "measures", Value::Object(measure));
            continue;
        }
        if line.starts_with("partition ") {
            let mut partition = parse_partition(lines, index, indent, line)?;
            read_partition_body(lines, index, indent, &mut partition)?;
            push_child(table, "partitions", Value::Object(partition));
            continue;
        }
        if line.starts_with("hierarchy ") {
            let mut hierarchy = Map::new();
            hierarchy.insert(
                "name".into(),
                json!(unquote_name(line["hierarchy".len()..].trim())),
            );
            read_hierarchy(lines, index, indent, &mut hierarchy)?;
            push_child(table, "hierarchies", Value::Object(hierarchy));
            continue;
        }
        if line.starts_with("annotation ") {
            let (name, value) = parse_annotation(line);
            push_annotation(table, name, value);
            continue;
        }
        if line.starts_with("calculationGroup") {
            let mut group = Map::new();
            read_calculation_group(lines, index, indent, &mut group)?;
            table.insert("calculationGroup".into(), Value::Object(group));
            if table.get("partitions").is_none() {
                table.insert(
                    "partitions".into(),
                    json!([{
                        "name": "Partition",
                        "mode": "import",
                        "source": {"type": "calculationGroup"}
                    }]),
                );
            }
            continue;
        }
        apply_property(table, line);
    }
    Ok(())
}

fn parse_column(line: &str, description: Option<String>) -> Map<String, Value> {
    let rest = line["column".len()..].trim();
    let mut column = Map::new();
    if let Some((name, expression)) = rest.split_once('=') {
        column.insert("name".into(), json!(unquote_name(name.trim())));
        column.insert("type".into(), json!("calculated"));
        column.insert("expression".into(), json!(expression.trim()));
    } else {
        column.insert("name".into(), json!(unquote_name(rest)));
    }
    if column.get("type").and_then(Value::as_str) == Some("calculated") {
        // Date-table calculated columns are calculation items in TOM.
    }
    if let Some(description) = description {
        column.insert("description".into(), json!(description));
    }
    column
}

fn read_column_body(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    column: &mut Map<String, Value>,
) -> Result<()> {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        *index += 1;
        if line.starts_with("///") {
            continue;
        }
        if line.starts_with("annotation ") {
            let (name, value) = parse_annotation(line);
            push_annotation(column, name, value);
            continue;
        }
        if line.starts_with("variation ") {
            let mut variation = Map::new();
            variation.insert(
                "name".into(),
                json!(unquote_name(line["variation".len()..].trim())),
            );
            read_variation(lines, index, indent, &mut variation)?;
            push_child(column, "variations", Value::Object(variation));
            continue;
        }
        if let Some(property) = line.strip_prefix("changedProperty") {
            let property = property.trim().trim_start_matches('=').trim();
            push_child(column, "changedProperties", json!({"property": property}));
            continue;
        }
        apply_property(column, line);
    }
    Ok(())
}

fn parse_measure(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    line: &str,
    description: Option<String>,
) -> Result<Map<String, Value>> {
    let rest = line["measure".len()..].trim();
    let (name, expression) = rest
        .split_once('=')
        .ok_or_else(|| ConversionError(format!("invalid measure declaration: {line}")))?;
    let mut measure = Map::new();
    measure.insert("name".into(), json!(unquote_name(name.trim())));
    if let Some(description) = description {
        measure.insert("description".into(), json!(description));
    }
    let expression = expression.trim();
    if expression.is_empty() {
        let body = read_indented_block(lines, index, parent_indent);
        measure.insert("expression".into(), json!(body));
    } else {
        measure.insert("expression".into(), json!(expression));
    }
    Ok(measure)
}

fn read_measure_body(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    measure: &mut Map<String, Value>,
) -> Result<()> {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        *index += 1;
        if line.starts_with("annotation ") {
            let (name, value) = parse_annotation(line);
            push_annotation(measure, name, value);
            continue;
        }
        if line == "kpi" {
            let mut kpi = Map::new();
            read_properties(lines, index, indent, &mut kpi)?;
            measure.insert("kpi".into(), Value::Object(kpi));
            continue;
        }
        if let Some(property) = line.strip_prefix("changedProperty") {
            let property = property.trim().trim_start_matches('=').trim();
            push_child(measure, "changedProperties", json!({"property": property}));
            continue;
        }
        apply_property(measure, line);
    }
    Ok(())
}

fn parse_partition(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    line: &str,
) -> Result<Map<String, Value>> {
    let rest = line["partition".len()..].trim();
    let (name, kind) = rest.split_once('=').unwrap_or((rest, "m"));
    let mut partition = Map::new();
    partition.insert("name".into(), json!(unquote_name(name.trim())));
    partition.insert("source".into(), json!({"type": kind.trim()}));
    let _ = (lines, index, parent_indent);
    Ok(partition)
}

fn read_partition_body(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    partition: &mut Map<String, Value>,
) -> Result<()> {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        *index += 1;
        if line.starts_with("source") {
            let source = partition
                .entry("source")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .unwrap();
            if source.get("type").and_then(Value::as_str) == Some("entity") {
                let mut entity = Map::new();
                read_properties(lines, index, indent, &mut entity)?;
                for (key, value) in entity {
                    source.insert(key, value);
                }
            } else if source.get("type").and_then(Value::as_str) == Some("query") {
                while *index < lines.len() {
                    let raw = lines[*index];
                    if raw.trim().is_empty() {
                        *index += 1;
                        continue;
                    }
                    if indent_of(raw) <= indent {
                        break;
                    }
                    let query_line = raw.trim();
                    *index += 1;
                    if let Some((_, value)) = query_line.split_once('=') {
                        source.insert("query".into(), json!(value.trim()));
                    }
                }
            } else if let Some((_, value)) = line.split_once('=') {
                if !value.trim().is_empty() {
                    source.insert("expression".into(), json!(value.trim()));
                } else {
                    let body = read_indented_block(lines, index, indent);
                    source.insert("expression".into(), json!(body));
                }
            } else {
                let body = read_indented_block(lines, index, indent);
                source.insert("expression".into(), json!(body));
            }
            continue;
        }
        apply_property(partition, line);
    }
    Ok(())
}

fn read_hierarchy(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    hierarchy: &mut Map<String, Value>,
) -> Result<()> {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        *index += 1;
        if line.starts_with("level ") {
            let mut level = Map::new();
            level.insert(
                "name".into(),
                json!(unquote_name(line["level".len()..].trim())),
            );
            read_properties(lines, index, indent, &mut level)?;
            let ordinal = hierarchy
                .get("levels")
                .and_then(Value::as_array)
                .map(|levels| levels.len())
                .unwrap_or(0);
            level.entry("ordinal").or_insert(json!(ordinal));
            push_child(hierarchy, "levels", Value::Object(level));
            continue;
        }
        if line.starts_with("annotation ") {
            let (name, value) = parse_annotation(line);
            push_annotation(hierarchy, name, value);
            continue;
        }
        apply_property(hierarchy, line);
    }
    Ok(())
}

fn read_variation(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    variation: &mut Map<String, Value>,
) -> Result<()> {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        *index += 1;
        if let Some(rest) = line.strip_prefix("defaultHierarchy:") {
            let value = rest.trim();
            if let Some((table, hierarchy)) = value.split_once('.') {
                variation.insert(
                    "defaultHierarchy".into(),
                    json!({
                        "table": unquote_name(table.trim()),
                        "hierarchy": unquote_name(hierarchy.trim().trim_matches('\''))
                    }),
                );
            }
            continue;
        }
        apply_property(variation, line);
    }
    Ok(())
}

fn read_database_properties(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    target: &mut Map<String, Value>,
) -> Result<()> {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        if line.starts_with("model ")
            || line == "model"
            || line.starts_with("table ")
            || line.starts_with("///")
        {
            break;
        }
        *index += 1;
        apply_property(target, line);
    }
    Ok(())
}

fn read_role(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    role: &mut Map<String, Value>,
) -> Result<()> {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        *index += 1;
        if let Some(rest) = line.strip_prefix("tablePermission ") {
            let (name, expression) = rest.split_once('=').unwrap_or((rest, ""));
            push_child(
                role,
                "tablePermissions",
                json!({
                    "name": unquote_name(name.trim()),
                    "filterExpression": expression.trim()
                }),
            );
            continue;
        }
        apply_property(role, line);
    }
    Ok(())
}

fn read_perspective(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    perspective: &mut Map<String, Value>,
) -> Result<()> {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        *index += 1;
        if let Some(name) = line.strip_prefix("perspectiveTable ") {
            let mut table = Map::new();
            table.insert("name".into(), json!(unquote_name(name.trim())));
            read_perspective_table(lines, index, indent, &mut table)?;
            push_child(perspective, "tables", Value::Object(table));
            continue;
        }
        apply_property(perspective, line);
    }
    Ok(())
}

fn read_perspective_table(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    table: &mut Map<String, Value>,
) -> Result<()> {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        *index += 1;
        if let Some(name) = line.strip_prefix("perspectiveMeasure ") {
            push_child(
                table,
                "measures",
                json!({"name": unquote_name(name.trim())}),
            );
            continue;
        }
        apply_property(table, line);
    }
    Ok(())
}

fn read_calculation_group(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    group: &mut Map<String, Value>,
) -> Result<()> {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        *index += 1;
        if let Some(rest) = line.strip_prefix("calculationItem ") {
            let (name, expression) = rest.split_once('=').unwrap_or((rest, ""));
            let ordinal = group
                .get("calculationItems")
                .and_then(Value::as_array)
                .map(|items| items.len())
                .unwrap_or(0);
            push_child(
                group,
                "calculationItems",
                json!({
                    "name": unquote_name(name.trim()),
                    "expression": expression.trim(),
                    "ordinal": ordinal
                }),
            );
            continue;
        }
        apply_property(group, line);
    }
    Ok(())
}

fn read_properties(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    target: &mut Map<String, Value>,
) -> Result<()> {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let line = raw.trim();
        *index += 1;
        if line.starts_with("targetExpression") || line.starts_with("statusExpression") {
            if let Some((key, value)) = line.split_once('=') {
                target.insert(key.trim().to_string(), json!(value.trim()));
            }
            continue;
        }
        apply_property(target, line);
    }
    Ok(())
}

fn read_flag_block(
    lines: &[&str],
    index: &mut usize,
    parent_indent: usize,
    target: &mut Map<String, Value>,
) {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        target.insert(raw.trim().to_string(), json!(true));
        *index += 1;
    }
}

fn apply_property(target: &mut Map<String, Value>, line: &str) {
    if let Some((key, value)) = split_property(line) {
        target.insert(key, value);
    } else if !line.is_empty() {
        target.insert(line.to_string(), json!(true));
    }
}

fn split_property(line: &str) -> Option<(String, Value)> {
    let (key, value) = line.split_once(':')?;
    let key = key.trim();
    let value = value.trim();
    let parsed = if value == "true" {
        json!(true)
    } else if value == "false" {
        json!(false)
    } else if matches!(key, "compatibilityLevel" | "ordinal") {
        value
            .parse::<i64>()
            .map(|number| json!(number))
            .unwrap_or_else(|_| json!(unquote_value(value)))
    } else {
        json!(unquote_value(value))
    };
    Some((key.to_string(), parsed))
}

fn parse_annotation(line: &str) -> (String, String) {
    let rest = line["annotation".len()..].trim();
    if let Some((name, value)) = rest.split_once('=') {
        (name.trim().to_string(), unquote_value(value.trim()))
    } else {
        (rest.to_string(), String::new())
    }
}

fn push_annotation(target: &mut Map<String, Value>, name: String, value: String) {
    let annotations = target
        .entry("annotations")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .unwrap();
    annotations.push(json!({"name": name, "value": value}));
}

fn push_child(target: &mut Map<String, Value>, key: &str, value: Value) {
    target
        .entry(key)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .unwrap()
        .push(value);
}

fn mark_calculated_table_columns(table: &mut Map<String, Value>) {
    let calculated = table
        .get("partitions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|partition| {
            partition
                .get("source")
                .and_then(|source| source.get("type"))
                .and_then(Value::as_str)
                == Some("calculated")
        });
    if !calculated {
        return;
    }
    if let Some(columns) = table.get_mut("columns").and_then(Value::as_array_mut) {
        for column in columns {
            if column.get("expression").is_none() {
                column
                    .as_object_mut()
                    .unwrap()
                    .insert("type".into(), json!("calculatedTableColumn"));
            }
        }
    }
}

fn merge_table(tables: &mut Vec<Value>, table: Map<String, Value>) {
    let name = table
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(existing) = tables
        .iter_mut()
        .find(|item| item.get("name").and_then(Value::as_str) == Some(name.as_str()))
    {
        let object = existing.as_object_mut().unwrap();
        for (key, value) in table {
            object.entry(key).or_insert(value);
        }
    } else {
        tables.push(Value::Object(table));
    }
}

fn split_column_ref(target: &mut Map<String, Value>, key: &str, table_key: &str, column_key: &str) {
    let Some(value) = target.get(key).and_then(Value::as_str).map(str::to_string) else {
        return;
    };
    if let Some((table, column)) = value.split_once('.') {
        target.insert(table_key.into(), json!(unquote_name(table)));
        target.insert(
            column_key.into(),
            json!(unquote_name(column.trim_matches('\''))),
        );
    }
}

fn read_indented_block(lines: &[&str], index: &mut usize, parent_indent: usize) -> String {
    let mut collected = Vec::new();
    let mut block_indent = None;
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            if !collected.is_empty() {
                collected.push(String::new());
            }
            *index += 1;
            continue;
        }
        let indent = indent_of(raw);
        if indent <= parent_indent {
            break;
        }
        let block_indent = *block_indent.get_or_insert(indent);
        let content = if raw.len() >= block_indent {
            raw[block_indent..].trim_end().to_string()
        } else {
            raw.trim().to_string()
        };
        collected.push(content);
        *index += 1;
    }
    while collected
        .last()
        .map(|line| line.is_empty())
        .unwrap_or(false)
    {
        collected.pop();
    }
    collected.join("\n")
}

fn skip_block(lines: &[&str], index: &mut usize, parent_indent: usize) {
    while *index < lines.len() {
        let raw = lines[*index];
        if raw.trim().is_empty() {
            *index += 1;
            continue;
        }
        if indent_of(raw) <= parent_indent {
            break;
        }
        *index += 1;
    }
}

fn indent_of(line: &str) -> usize {
    line.chars()
        .take_while(|ch| *ch == '\t' || *ch == ' ')
        .count()
}

fn unquote_name(name: &str) -> String {
    let name = name.trim();
    if name.starts_with('\'') && name.ends_with('\'') && name.len() >= 2 {
        name[1..name.len() - 1].replace("''", "'")
    } else {
        name.to_string()
    }
}

fn unquote_value(value: &str) -> String {
    value.trim().to_string()
}

pub fn serialize_tmdl_folder(bim: &Value, definition: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(definition.join("tables"))?;
    let level = bim
        .get("compatibilityLevel")
        .map(display_value)
        .unwrap_or_else(|| "1550".into());
    let database_name = bim
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("semantic_model");
    std::fs::write(
        definition.join("database.tmdl"),
        format!(
            "database {}\n\tcompatibilityLevel: {level}\n\n",
            quote_name(database_name)
        ),
    )?;
    let model = bim.get("model").cloned().unwrap_or(json!({}));
    let mut model_text = String::from("model Model\n");
    if let Some(object) = model.as_object() {
        for (key, value) in object {
            if matches!(
                key.as_str(),
                "tables"
                    | "relationships"
                    | "roles"
                    | "perspectives"
                    | "cultures"
                    | "expressions"
                    | "queryGroups"
                    | "annotations"
                    | "dataAccessOptions"
            ) {
                continue;
            }
            write_property(&mut model_text, 1, key, value);
        }
        if let Some(options) = object.get("dataAccessOptions") {
            write_property(&mut model_text, 1, "dataAccessOptions", options);
        }
        if let Some(annotations) = object.get("annotations") {
            write_property(&mut model_text, 0, "annotations", annotations);
        }
    }
    if let Some(tables) = model.get("tables").and_then(Value::as_array) {
        model_text.push('\n');
        for table in tables {
            if let Some(name) = table.get("name").and_then(Value::as_str) {
                model_text.push_str(&format!("ref table {}\n", quote_name(name)));
                std::fs::write(
                    definition.join("tables").join(format!("{name}.tmdl")),
                    serialize_table(table),
                )?;
            }
        }
        model_text.push('\n');
    }
    std::fs::write(definition.join("model.tmdl"), model_text)?;
    let mut relationships = String::new();
    if let Some(items) = model.get("relationships").and_then(Value::as_array) {
        for relationship in items {
            relationships.push_str(&serialize_relationship(relationship));
        }
    }
    std::fs::write(definition.join("relationships.tmdl"), relationships)?;
    Ok(())
}

fn serialize_table(table: &Value) -> String {
    let name = table.get("name").and_then(Value::as_str).unwrap_or("table");
    let mut out = format!("table {}\n", quote_name(name));
    write_ordered_body(
        &mut out,
        table.as_object().unwrap(),
        1,
        &[
            "isHidden",
            "isPrivate",
            "showAsVariationsOnly",
            "lineageTag",
            "description",
            "dataCategory",
        ],
        &[
            "name",
            "columns",
            "measures",
            "partitions",
            "hierarchies",
            "calculationGroup",
            "annotations",
        ],
    );
    if let Some(measures) = table.get("measures").and_then(Value::as_array) {
        for measure in measures {
            out.push('\n');
            out.push_str(&serialize_measure(measure));
        }
    }
    if let Some(columns) = table.get("columns").and_then(Value::as_array) {
        for column in columns {
            out.push('\n');
            out.push_str(&serialize_column(column));
        }
    }
    if let Some(hierarchies) = table.get("hierarchies").and_then(Value::as_array) {
        for hierarchy in hierarchies {
            out.push('\n');
            out.push_str(&serialize_hierarchy(hierarchy));
        }
    }
    if let Some(partitions) = table.get("partitions").and_then(Value::as_array) {
        for partition in partitions {
            out.push('\n');
            out.push_str(&serialize_partition(partition));
        }
    }
    if let Some(annotations) = table.get("annotations") {
        write_property(&mut out, 1, "annotations", annotations);
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push('\n');
    out
}

fn serialize_column(column: &Value) -> String {
    let name = column
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("column");
    let mut out = if let Some(expression) = column.get("expression") {
        format!(
            "\tcolumn {} = {}\n",
            quote_name(name),
            crate::common::text(expression)
        )
    } else {
        format!("\tcolumn {}\n", quote_name(name))
    };
    write_ordered_body(
        &mut out,
        column.as_object().unwrap(),
        2,
        &[
            "dataType",
            "isHidden",
            "formatString",
            "displayFolder",
            "lineageTag",
            "dataCategory",
            "summarizeBy",
            "isNameInferred",
            "sortByColumn",
            "sourceColumn",
        ],
        &[
            "name",
            "expression",
            "variations",
            "type",
            "annotations",
            "changedProperties",
        ],
    );
    // changedProperties are written after variations, matching TOM.
    if let Some(variations) = column.get("variations").and_then(Value::as_array) {
        for variation in variations {
            let variation_name = variation
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Variation");
            out.push_str(&format!("\n\t\tvariation {}\n", quote_name(variation_name)));
            if variation.get("isDefault").and_then(Value::as_bool) == Some(true) {
                out.push_str("\t\t\tisDefault\n");
            }
            if let Some(relationship) = variation.get("relationship").and_then(Value::as_str) {
                out.push_str(&format!("\t\t\trelationship: {relationship}\n"));
            }
            if let Some(hierarchy) = variation.get("defaultHierarchy") {
                let table = hierarchy.get("table").and_then(Value::as_str).unwrap_or("");
                let name = hierarchy
                    .get("hierarchy")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                out.push_str(&format!(
                    "\t\t\tdefaultHierarchy: {}.{}\n",
                    quote_name(table),
                    quote_name(name)
                ));
            }
        }
    }
    if let Some(value) = column.get("changedProperties") {
        write_property(&mut out, 2, "changedProperties", value);
    }
    if let Some(value) = column.get("annotations") {
        write_property(&mut out, 2, "annotations", value);
    }
    out
}

fn serialize_measure(measure: &Value) -> String {
    let name = measure
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("measure");
    let expression = measure
        .get("expression")
        .map(crate::common::text)
        .unwrap_or_default();
    let mut out = format!("\tmeasure {} = {expression}\n", quote_name(name));
    write_ordered_body(
        &mut out,
        measure.as_object().unwrap(),
        2,
        &["formatString", "isHidden", "displayFolder", "lineageTag"],
        &["name", "expression"],
    );
    out
}

fn serialize_partition(partition: &Value) -> String {
    let name = partition
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Partition");
    let source = partition.get("source").cloned().unwrap_or(json!({}));
    let kind = source.get("type").and_then(Value::as_str).unwrap_or("m");
    let mut out = format!("\tpartition {} = {kind}\n", quote_name(name));
    if let Some(mode) = partition.get("mode").and_then(Value::as_str) {
        out.push_str(&format!("\t\tmode: {mode}\n"));
    }
    match kind {
        "query" => {
            out.push_str("\t\tsource\n");
            if let Some(query) = source.get("query") {
                out.push_str(&format!("\t\t\tquery = {}\n", crate::common::text(query)));
            }
        }
        "entity" => {
            out.push_str("\t\tsource\n");
            if let Some(entity) = source.as_object() {
                for (key, value) in entity {
                    if key != "type" {
                        out.push_str(&format!("\t\t\t{key}: {}\n", display_value(value)));
                    }
                }
            }
        }
        _ => {
            if let Some(expression) = source.get("expression") {
                let text = crate::common::text(expression);
                if text.contains('\n') {
                    out.push_str("\t\tsource =\n");
                    for line in text.lines() {
                        out.push_str(&format!("\t\t\t\t{line}\n"));
                    }
                } else {
                    out.push_str(&format!("\t\tsource = {text}\n"));
                }
            }
        }
    }
    out
}

fn serialize_hierarchy(hierarchy: &Value) -> String {
    let name = hierarchy
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Hierarchy");
    let mut out = format!("\thierarchy {}\n", quote_name(name));
    write_ordered_body(
        &mut out,
        hierarchy.as_object().unwrap(),
        2,
        &["lineageTag"],
        &["name", "levels", "annotations"],
    );
    if let Some(levels) = hierarchy.get("levels").and_then(Value::as_array) {
        for level in levels {
            let level_name = level.get("name").and_then(Value::as_str).unwrap_or("level");
            out.push_str(&format!("\n\t\tlevel {}\n", quote_name(level_name)));
            write_ordered_body(
                &mut out,
                level.as_object().unwrap(),
                3,
                &["lineageTag", "column"],
                &["name", "ordinal"],
            );
        }
    }
    if let Some(annotations) = hierarchy.get("annotations") {
        write_property(&mut out, 2, "annotations", annotations);
    }
    out
}

fn serialize_relationship(relationship: &Value) -> String {
    let name = relationship
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("relationship");
    let mut out = format!("relationship {}\n", quote_name(name));
    if let Some(object) = relationship.as_object() {
        for (key, value) in object {
            if matches!(
                key.as_str(),
                "name" | "fromTable" | "fromColumn" | "toTable" | "toColumn"
            ) {
                continue;
            }
            write_property(&mut out, 1, key, value);
        }
    }
    out.push_str(&format!(
        "\tfromColumn: {}.{}\n\ttoColumn: {}.{}\n\n",
        relationship
            .get("fromTable")
            .and_then(Value::as_str)
            .unwrap_or(""),
        relationship
            .get("fromColumn")
            .and_then(Value::as_str)
            .unwrap_or(""),
        relationship
            .get("toTable")
            .and_then(Value::as_str)
            .unwrap_or(""),
        relationship
            .get("toColumn")
            .and_then(Value::as_str)
            .unwrap_or(""),
    ));
    out
}

fn write_property(out: &mut String, indent: usize, key: &str, value: &Value) {
    let pad = "\t".repeat(indent);
    match value {
        Value::Bool(true) => out.push_str(&format!("{pad}{key}\n")),
        Value::Bool(false) => out.push_str(&format!("{pad}{key}: false\n")),
        Value::Array(items) if key == "annotations" => {
            for item in items {
                let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                let value = item.get("value").map(display_value).unwrap_or_default();
                out.push_str(&format!("\n{pad}annotation {name} = {value}\n"));
            }
        }
        Value::Array(items) if key == "changedProperties" => {
            for item in items {
                if let Some(property) = item.get("property").and_then(Value::as_str) {
                    out.push_str(&format!("\n{pad}changedProperty = {property}\n"));
                }
            }
        }
        Value::Object(object) if key == "dataAccessOptions" => {
            out.push_str(&format!("{pad}dataAccessOptions\n"));
            for (flag, enabled) in object {
                if enabled.as_bool() == Some(true) {
                    out.push_str(&format!("{pad}\t{flag}\n"));
                }
            }
        }
        Value::Array(_) | Value::Object(_) => {}
        _ => out.push_str(&format!("{pad}{key}: {}\n", display_value(value))),
    }
}

fn write_ordered_body(
    out: &mut String,
    object: &Map<String, Value>,
    indent: usize,
    order: &[&str],
    skip: &[&str],
) {
    for key in order {
        if let Some(value) = object.get(*key) {
            write_property(out, indent, key, value);
        }
    }
    for (key, value) in object {
        if skip.contains(&key.as_str()) || order.contains(&key.as_str()) {
            continue;
        }
        if matches!(key.as_str(), "annotations" | "changedProperties") {
            continue;
        }
        write_property(out, indent, key, value);
    }
    if !skip.contains(&"changedProperties") {
        if let Some(value) = object.get("changedProperties") {
            write_property(out, indent, "changedProperties", value);
        }
    }
    if let Some(value) = object.get("annotations") {
        if !skip.contains(&"annotations") {
            write_property(out, indent, "annotations", value);
        }
    }
}

fn quote_name(name: &str) -> String {
    if name
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        name.to_string()
    } else {
        format!("'{}'", name.replace('\'', "''"))
    }
}

fn display_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}
