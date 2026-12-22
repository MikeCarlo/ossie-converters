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

use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

use crate::common::*;
use crate::dax_to_sql::{translate_column, translate_measure, RowColumn};
use crate::error::{ConversionError, Result};
use crate::tmdl::deserialize_tmdl;
use crate::warn::{warn, warn_unsupported};
use crate::yaml::dump_yaml;

const MODEL_CONSUMED: &[&str] = &["description", "tables", "relationships"];
const DOCUMENT_CONSUMED: &[&str] = &["name", "description", "model"];
const TABLE_CONSUMED: &[&str] = &["name", "description", "columns", "measures"];
const COLUMN_CONSUMED: &[&str] = &[
    "name",
    "description",
    "dataType",
    "sourceColumn",
    "expression",
    "isKey",
    "isUnique",
];
const MEASURE_CONSUMED: &[&str] = &["name", "description", "expression"];
const RELATIONSHIP_CONSUMED: &[&str] = &[
    "name",
    "fromTable",
    "fromColumn",
    "toTable",
    "toColumn",
    "fromCardinality",
    "toCardinality",
    "isActive",
];

pub fn convert_semantic_model_to_ossie(input: &str, translate_dax: bool) -> Result<String> {
    let bim = as_tmsl(input)?;
    dump_yaml(&build_ossie_document(&bim, translate_dax)?)
}

pub fn as_tmsl(input: &str) -> Result<Value> {
    let stripped = input.trim_start_matches('\u{feff}').trim_start();
    if stripped.starts_with('{') {
        return Ok(serde_json::from_str(stripped)?);
    }
    deserialize_tmdl(input)
}

pub fn build_ossie_document(bim_file: &Value, translate_dax: bool) -> Result<Value> {
    let model = bim_file
        .get("model")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            ConversionError("model.bim is missing the required 'model' object".into())
        })?;

    let tables_value = model
        .get("tables")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let all_tables: Vec<(usize, Value)> = tables_value
        .iter()
        .enumerate()
        .filter(|(_, table)| table.get("name").and_then(Value::as_str).is_some())
        .map(|(index, table)| (index, table.clone()))
        .collect();
    let tables: Vec<(usize, Value)> = all_tables
        .iter()
        .filter(|(_, table)| exclusion_reason(table).is_none())
        .cloned()
        .collect();
    if tables.is_empty() {
        return Err(ConversionError(
            "model.bim has no tables that can be exported as Apache Ossie datasets".into(),
        ));
    }

    let mut excluded_tables = Vec::new();
    let mut metric_tables = Vec::new();
    for (index, table) in &all_tables {
        if exclusion_reason(table).is_some() {
            excluded_tables.push(table.clone());
        }
        if is_measure_table(table) {
            metric_tables.push((*index, table.clone()));
        }
    }
    let exported_names: HashSet<String> = tables
        .iter()
        .filter_map(|(_, table)| {
            table
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();

    let mut semantic_model = Map::new();
    semantic_model.insert(
        "name".into(),
        json!(bim_file
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("semantic_model")),
    );
    warn_unsupported(
        "model",
        model,
        TMSL_UNSUPPORTED_MODEL,
        "Apache Ossie",
        PRESERVED,
    );
    let description = model
        .get("description")
        .filter(|value| !value.is_null() && value.as_str() != Some(""))
        .or_else(|| bim_file.get("description"));
    if let Some(description) = description {
        if !description.is_null() && description.as_str() != Some("") {
            semantic_model.insert("description".into(), json!(text(description)));
        }
    }
    let (model_ai, mut model_stash) =
        split_ai_context(&Value::Object(model.clone()), MODEL_CONSUMED);
    if let Some(ai) = model_ai {
        semantic_model.insert("ai_context".into(), ai);
    }

    let mut datasets = Vec::new();
    for (index, table) in &tables {
        datasets.push(convert_table(table, *index, translate_dax)?);
    }
    semantic_model.insert("datasets".into(), Value::Array(datasets.clone()));

    let (relationships, excluded_relationships) = convert_relationships(
        model
            .get("relationships")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        &exported_names,
    )?;
    if !relationships.is_empty() {
        semantic_model.insert("relationships".into(), Value::Array(relationships));
    }

    let resolve = if translate_dax {
        Some(build_field_resolver(&datasets))
    } else {
        None
    };
    let (metrics, excluded_measures) =
        convert_metrics(&metric_tables, translate_dax, resolve.as_ref())?;
    excluded_tables = strip_converted_measures(excluded_tables, &metrics)?;
    let metrics = if translate_dax {
        scope_metrics_to_their_table(
            metrics,
            semantic_model
                .get_mut("datasets")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| ConversionError("datasets are missing".into()))?,
            resolve.as_ref(),
            &measure_bodies(&metric_tables),
        )?
    } else {
        metrics
    };
    if !metrics.is_empty() {
        semantic_model.insert("metrics".into(), Value::Array(metrics.clone()));
    }

    stash_model(
        &mut semantic_model,
        bim_file,
        model,
        &mut model_stash,
        excluded_tables,
        excluded_relationships,
        excluded_measures,
    );
    let mut document = Map::new();
    document.insert("version".into(), json!(OSSIE_VERSION));
    for (key, value) in semantic_model {
        document.insert(key, value);
    }
    Ok(Value::Object(document))
}

fn exclusion_reason(table: &Value) -> Option<&'static str> {
    if table.get("isPrivate").and_then(Value::as_bool) == Some(true) {
        return Some("table is private");
    }
    if table.get("calculationGroup").is_some() {
        return Some("calculation groups are not converted to Apache Ossie");
    }
    if is_calculated_table(table) {
        return Some("calculated tables are not converted to Apache Ossie");
    }
    if auto_date_table_re().is_match(table.get("name").and_then(Value::as_str).unwrap_or("")) {
        return Some("table is an auto-generated date table");
    }
    None
}

fn is_calculated_table(table: &Value) -> bool {
    table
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
        })
}

fn is_measure_table(table: &Value) -> bool {
    if exclusion_reason(table).is_none() {
        return true;
    }
    is_calculated_table(table)
        && table.get("isPrivate").and_then(Value::as_bool) != Some(true)
        && table.get("calculationGroup").is_none()
        && !auto_date_table_re().is_match(table.get("name").and_then(Value::as_str).unwrap_or(""))
}

fn convert_table(table: &Value, _index: usize, translate_dax: bool) -> Result<Value> {
    let name = table.get("name").and_then(Value::as_str).unwrap();
    let mut dataset = Map::new();
    dataset.insert("name".into(), json!(name));
    dataset.insert("source".into(), json!(table_source(table)));
    let scope = format!("table '{name}'");
    let row_columns = if translate_dax {
        Some(row_columns(table))
    } else {
        None
    };
    warn_unsupported(
        &scope,
        table.as_object().unwrap(),
        TMSL_UNSUPPORTED_TABLE,
        "Apache Ossie",
        PRESERVED,
    );

    let mut primary_key = Vec::new();
    let mut unique_keys = Vec::new();
    let mut fields = Vec::new();
    let mut field_stashes = Vec::new();
    let mut excluded_columns = Vec::new();
    for column in table
        .get("columns")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if column.get("name").and_then(Value::as_str).is_none() {
            continue;
        }
        if column.get("type").and_then(Value::as_str) == Some("rowNumber") {
            excluded_columns.push(column.clone());
            continue;
        }
        let (field, stash, _, _) = convert_column(column, &scope, name, row_columns.as_ref())?;
        if column.get("isKey").and_then(Value::as_bool) == Some(true) {
            primary_key.push(json!(column.get("name").unwrap()));
        } else if column.get("isUnique").and_then(Value::as_bool) == Some(true) {
            unique_keys.push(json!([column.get("name").unwrap()]));
        }
        fields.push(field.clone());
        field_stashes.push((fields.len() - 1, stash));
    }
    if !primary_key.is_empty() {
        dataset.insert("primary_key".into(), Value::Array(primary_key));
    }
    if !unique_keys.is_empty() {
        dataset.insert("unique_keys".into(), Value::Array(unique_keys));
    }
    if let Some(description) = table.get("description") {
        if !description.is_null() && description.as_str() != Some("") {
            dataset.insert("description".into(), json!(text(description)));
        }
    }
    let (ai, mut table_stash) = split_ai_context(table, TABLE_CONSUMED);
    if let Some(ai) = ai {
        dataset.insert("ai_context".into(), ai);
    }
    if !fields.is_empty() {
        dataset.insert("fields".into(), Value::Array(fields.clone()));
    }
    let mut dataset_value = Value::Object(dataset);
    if let Some(fields) = dataset_value
        .get_mut("fields")
        .and_then(Value::as_array_mut)
    {
        for (index, stash) in field_stashes {
            write_stash(&mut fields[index], stash);
        }
    }
    if !excluded_columns.is_empty() {
        table_stash.insert("excludedColumns".into(), Value::Array(excluded_columns));
    }
    write_stash(&mut dataset_value, table_stash);
    Ok(dataset_value)
}

fn table_source(table: &Value) -> String {
    for partition in table
        .get("partitions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(source) = partition.get("source") else {
            continue;
        };
        let source_type = source.get("type").and_then(Value::as_str);
        if source_type == Some("query") {
            if let Some(query) = source.get("query") {
                return text(query).trim().to_string();
            }
        }
        if source_type == Some("entity") {
            if let Some(entity) = source.get("entityName").and_then(Value::as_str) {
                return match source.get("schemaName").and_then(Value::as_str) {
                    Some(schema) => format!("{schema}.{entity}"),
                    None => entity.to_string(),
                };
            }
        }
        if matches!(source_type, Some("m" | "calculated")) {
            if let Some(expression) = source.get("expression") {
                let expression = text(expression).trim().to_string();
                if source_type == Some("calculated") {
                    return expression;
                }
                if let Some(qualified) = qualified_name_from_m(&expression) {
                    return qualified;
                }
            }
        }
    }
    table
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn qualified_name_from_m(expression: &str) -> Option<String> {
    qualified_name_from_sql_server_m(expression)
        .or_else(|| qualified_name_from_bigquery_m(expression))
        .or_else(|| qualified_name_from_snowflake_m(expression))
}

fn qualified_name_from_sql_server_m(expression: &str) -> Option<String> {
    let item = Regex::new(r#"Item\s*=\s*"([^"]+)""#)
        .unwrap()
        .captures(expression)?;
    let mut parts = vec![item.get(1).unwrap().as_str().to_string()];
    if let Some(schema) = Regex::new(r#"Schema\s*=\s*"([^"]+)""#)
        .unwrap()
        .captures(expression)
    {
        parts.insert(0, schema.get(1).unwrap().as_str().to_string());
        if let Some(database) = Regex::new(r#"Sql\.Databases?\s*\(\s*"[^"]*"\s*,\s*"([^"]+)""#)
            .unwrap()
            .captures(expression)
        {
            parts.insert(0, database.get(1).unwrap().as_str().to_string());
        }
    }
    Some(parts.join("."))
}

fn qualified_name_from_bigquery_m(expression: &str) -> Option<String> {
    if !expression.contains("GoogleBigQuery.Database") {
        return None;
    }
    let mut project = None;
    let mut dataset = None;
    let mut table = None;
    let step_re = Regex::new(r"\{\[([^\]]*)\]\}").unwrap();
    let name_re = Regex::new(r#"Name\s*=\s*"([^"]+)""#).unwrap();
    let kind_re = Regex::new(r#"Kind\s*=\s*"([^"]+)""#).unwrap();
    for step in step_re.captures_iter(expression) {
        let body = step.get(1).unwrap().as_str();
        let Some(name) = name_re.captures(body) else {
            continue;
        };
        let name = name.get(1).unwrap().as_str().to_string();
        let kind = kind_re
            .captures(body)
            .map(|caps| caps.get(1).unwrap().as_str().to_string());
        match kind.as_deref() {
            Some("Schema") => dataset = Some(name),
            Some("View" | "Table") => table = Some(name),
            None if project.is_none() => project = Some(name),
            _ => {}
        }
    }
    let table = table?;
    let mut parts = vec![table];
    if let Some(dataset) = dataset {
        parts.insert(0, dataset);
        if let Some(project) = project {
            parts.insert(0, project);
        }
    }
    Some(parts.join("."))
}

fn qualified_name_from_snowflake_m(expression: &str) -> Option<String> {
    let identifier = r#"(?:[A-Za-z_]\w*|#"(?:[^"]|"")*")"#;
    let connection = Regex::new(&format!(r"({identifier})\s*=\s*Snowflake\.Databases\s*\("))
        .unwrap()
        .captures(expression)?;
    let selected = Regex::new(&format!(r"\bin\s+({identifier})\s*$"))
        .unwrap()
        .captures(expression)?;
    let unquote = |value: &str| {
        let value = if value.starts_with("#\"") {
            &value[2..value.len() - 1]
        } else {
            value
        };
        value.replace("\"\"", "\"").replace("#(#)(", "#(")
    };
    let mut paths: HashMap<String, Vec<String>> = HashMap::new();
    paths.insert(unquote(connection.get(1).unwrap().as_str()), Vec::new());
    let step_re = Regex::new(&format!(
        r#"({identifier})\s*=\s*({identifier})\s*\{{\s*\[((?:[^\]"\[]|"(?:[^"]|"")*")*)\]\s*\}}\s*\[Data\]"#
    ))
    .unwrap();
    let prop_re = Regex::new(r#"(Name|Kind)\s*=\s*"((?:[^"]|"")*)""#).unwrap();
    for step in step_re.captures_iter(expression) {
        let parent = paths.get(&unquote(step.get(2).unwrap().as_str())).cloned();
        let props: HashMap<_, _> = prop_re
            .captures_iter(step.get(3).unwrap().as_str())
            .map(|caps| {
                (
                    caps.get(1).unwrap().as_str().to_string(),
                    caps.get(2).unwrap().as_str().to_string(),
                )
            })
            .collect();
        let (Some(parent), Some(name)) = (parent, props.get("Name")) else {
            continue;
        };
        let expected = ["Database", "Schema", "Table"];
        let kind = props.get("Kind").map(String::as_str);
        let ok = if parent.len() < 3 {
            if parent.len() == 2 {
                matches!(kind, Some("Table" | "View"))
            } else {
                kind == Some(expected[parent.len()])
            }
        } else {
            false
        };
        if ok {
            let mut next = parent;
            next.push(unquote(name));
            paths.insert(unquote(step.get(1).unwrap().as_str()), next);
        }
    }
    let parts = paths.get(&unquote(selected.get(1).unwrap().as_str()))?;
    if parts.len() != 3 {
        return None;
    }
    Some(
        parts
            .iter()
            .map(|part| {
                if Regex::new(r"^[A-Z_][A-Z0-9_$]*$").unwrap().is_match(part) {
                    part.clone()
                } else {
                    format!("\"{}\"", part.replace('"', "\"\""))
                }
            })
            .collect::<Vec<_>>()
            .join("."),
    )
}

type ConvertedColumn = (Value, Map<String, Value>, Option<String>, Option<String>);

fn convert_column(
    column: &Value,
    table_scope: &str,
    table_name: &str,
    row_columns: Option<&HashMap<String, RowColumn>>,
) -> Result<ConvertedColumn> {
    let name = column.get("name").and_then(Value::as_str).unwrap();
    let scope = format!("{table_scope} column '{name}'");
    warn_unsupported(
        &scope,
        column.as_object().unwrap(),
        TMSL_UNSUPPORTED_COLUMN,
        "Apache Ossie",
        PRESERVED,
    );
    let mut reason = None;
    let mut detail = None;
    let expression = if column.get("type").and_then(Value::as_str) == Some("calculated") {
        let dax = text(column.get("expression").unwrap_or(&json!("")));
        let (expr, why, why_detail) =
            calculated_column_expression(&dax, &scope, table_name, row_columns, name);
        reason = why;
        detail = why_detail;
        expr
    } else {
        let source_column = column
            .get("sourceColumn")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or(name);
        json!({"sql": sql_identifier(source_column)})
    };
    let mut field = Map::new();
    field.insert("name".into(), json!(name));
    field.insert("expression".into(), expression);
    let tmsl_type = column.get("dataType").and_then(Value::as_str);
    let mut datatype = if tmsl_type == Some("dateTime") {
        underlying_datetime_type(column)
    } else {
        None
    };
    if datatype.is_none() {
        datatype = map_datatype(tmsl_type, column.get("formatString"), &scope);
    }
    if let Some(datatype) = &datatype {
        field.insert("datatype".into(), json!(datatype));
    }
    if let Some(description) = column.get("description") {
        if !description.is_null() && description.as_str() != Some("") {
            field.insert("description".into(), json!(text(description)));
        }
    }
    let (ai, mut stash) = split_ai_context(column, COLUMN_CONSUMED);
    if let Some(ai) = ai {
        field.insert("ai_context".into(), ai);
    }
    for key in ["isKey", "isUnique"] {
        if column.get(key).and_then(Value::as_bool) == Some(false) {
            stash.insert(key.into(), json!(false));
        }
    }
    if datatype
        .as_deref()
        .map(|value| matches!(value, "Date" | "Time" | "DateTime" | "DateTimeTz"))
        .unwrap_or(false)
        || column.get("dataCategory").and_then(Value::as_str) == Some("Time")
    {
        field.insert("dimension".into(), json!({"is_time": true}));
    }
    if column.get("type").and_then(Value::as_str) == Some("calculated") {
        crate::common::shift_remove(&mut stash, "type");
    }
    if !is_reversible_datatype(tmsl_type, datatype.as_deref()) {
        if let Some(tmsl_type) = tmsl_type {
            stash.insert("dataType".into(), json!(tmsl_type));
        }
    }
    if let Some(extended) = lift_extended_metadata(&mut stash, true, &scope) {
        field.insert("extended_metadata".into(), extended);
    }
    Ok((Value::Object(field), stash, reason, detail))
}

fn is_reversible_datatype(tmsl_type: Option<&str>, datatype: Option<&str>) -> bool {
    let Some(tmsl_type) = tmsl_type else {
        return true;
    };
    if matches!(datatype, Some("Date" | "Time")) && tmsl_type == "dateTime" {
        return true;
    }
    if tmsl_type == "decimal" {
        return false;
    }
    datatype.and_then(ossie_to_tmsl_datatype) == Some(tmsl_type)
}

fn map_datatype(
    tmsl_type: Option<&str>,
    format_string: Option<&Value>,
    scope: &str,
) -> Option<String> {
    let tmsl_type = tmsl_type?;
    if matches!(tmsl_type, "automatic" | "unknown") {
        warn(
            scope,
            &format!("data type '{tmsl_type}' carries no type information; datatype omitted"),
        );
        return None;
    }
    let datatype = tmsl_to_ossie_datatype(tmsl_type);
    let Some(datatype) = datatype else {
        warn(
            scope,
            &format!("unrecognized TMSL data type '{tmsl_type}'; datatype omitted"),
        );
        return None;
    };
    if matches!(tmsl_type, "binary" | "variant") {
        warn(
            scope,
            &format!("'{tmsl_type}' has no portable equivalent; mapped to 'Opaque'"),
        );
    } else if tmsl_type == "dateTime" && is_date_only_format(format_string) {
        return Some("Date".into());
    }
    Some(datatype.into())
}

fn row_columns(table: &Value) -> HashMap<String, RowColumn> {
    let mut columns = HashMap::new();
    for column in table
        .get("columns")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = column.get("name").and_then(Value::as_str) else {
            continue;
        };
        if column.get("type").and_then(Value::as_str) == Some("rowNumber") {
            continue;
        }
        let calculated = column.get("type").and_then(Value::as_str) == Some("calculated");
        columns.insert(
            name.to_string(),
            RowColumn {
                source: if calculated {
                    None
                } else {
                    Some(
                        column
                            .get("sourceColumn")
                            .and_then(Value::as_str)
                            .unwrap_or(name)
                            .to_string(),
                    )
                },
                dax: if calculated {
                    Some(text(column.get("expression").unwrap_or(&json!(""))))
                } else {
                    None
                },
                kind: row_kind(column),
                nullable: column.get("isNullable").and_then(Value::as_bool) != Some(false),
                number: match column.get("dataType").and_then(Value::as_str) {
                    Some("int64") => Some("whole number".into()),
                    Some("decimal") => Some("fixed decimal".into()),
                    _ => None,
                },
            },
        );
    }
    columns
}

fn row_kind(column: &Value) -> Option<String> {
    let data_type = column.get("dataType").and_then(Value::as_str);
    let calculated = column.get("type").and_then(Value::as_str) == Some("calculated");
    if calculated && (data_type.is_none() || matches!(data_type, Some("automatic" | "unknown"))) {
        return None;
    }
    if data_type == Some("dateTime") {
        let annotated = underlying_datetime_type(column);
        if annotated.as_deref() == Some("Time") {
            return Some("time".into());
        }
        if annotated.as_deref() == Some("Date") || is_date_only_format(column.get("formatString")) {
            return Some("date".into());
        }
        return Some("datetime".into());
    }
    match data_type {
        Some("string") => Some("text".into()),
        Some("int64" | "decimal" | "double") => Some("number".into()),
        Some("boolean") => Some("boolean".into()),
        other if calculated => other.map(str::to_string),
        _ => None,
    }
}

fn calculated_column_expression(
    dax: &str,
    scope: &str,
    table_name: &str,
    row_columns: Option<&HashMap<String, RowColumn>>,
    name: &str,
) -> (Value, Option<String>, Option<String>) {
    let Some(row_columns) = row_columns else {
        return (
            make_expression(dax, DIALECT_DAX),
            Some("dax_translation_disabled".into()),
            None,
        );
    };
    let declared = &row_columns[name];
    let (sql, reason) = translate_column(
        dax,
        table_name,
        row_columns,
        declared.kind.as_deref(),
        declared.number.as_deref(),
    );
    if let Some(sql) = sql {
        (make_translated_expression(&sql, dax), None, None)
    } else {
        warn(
            scope,
            &format!(
                "DAX calculated column kept as-is; not translated to OSSIE_SQL_2026 ({})",
                reason.clone().unwrap_or_default()
            ),
        );
        (
            make_expression(dax, DIALECT_DAX),
            Some("dax_translation_refused".into()),
            reason,
        )
    }
}

type Resolver = Box<dyn Fn(&str, &str) -> Option<(String, String, Option<String>)>>;

fn build_field_resolver(datasets: &[Value]) -> Resolver {
    let mut known = HashMap::new();
    for dataset in datasets {
        let Some(dataset_name) = dataset.get("name").and_then(Value::as_str) else {
            continue;
        };
        for field in dataset
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(field_name) = field.get("name").and_then(Value::as_str) {
                known.insert(
                    (dataset_name.to_string(), field_name.to_string()),
                    field
                        .get("datatype")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                );
            }
        }
    }
    Box::new(move |table, column| {
        known
            .get(&(table.to_string(), column.to_string()))
            .map(|datatype| (table.to_string(), column.to_string(), datatype.clone()))
    })
}

fn convert_metrics(
    tables: &[(usize, Value)],
    translate_dax: bool,
    resolve: Option<&Resolver>,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut metrics = Vec::new();
    let mut excluded = Vec::new();
    let mut seen = HashSet::new();
    let measures = if translate_dax {
        Some(measure_bodies(tables))
    } else {
        None
    };
    for (_, table) in tables {
        let table_name = table.get("name").and_then(Value::as_str).unwrap();
        for (index, measure) in table
            .get("measures")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            if measure.get("name").and_then(Value::as_str).is_none() {
                continue;
            }
            let measure_name = measure.get("name").and_then(Value::as_str).unwrap();
            let scope = format!("table '{table_name}' measure '{measure_name}'");
            warn_unsupported(
                &scope,
                measure.as_object().unwrap(),
                TMSL_UNSUPPORTED_MEASURE,
                "Apache Ossie",
                PRESERVED,
            );
            let expression = measure.get("expression").map(text).unwrap_or_default();
            if expression.trim().is_empty() {
                warn(
                    &scope,
                    "measure has no expression; excluded from the Apache Ossie model and preserved in nonportable_extensions",
                );
                excluded.push(json!({"table": table_name, "measure": measure}));
                continue;
            }
            let mut name = measure_name.to_string();
            if seen.contains(&name) {
                name = format!("{table_name}.{name}");
                warn(
                    &scope,
                    &format!("duplicate measure name; renamed to '{name}'"),
                );
            }
            seen.insert(name.clone());
            let converted = if !translate_dax {
                make_expression(&expression, DIALECT_DAX)
            } else if let Some(resolve) = resolve {
                let (sql, reason) =
                    translate_measure(&expression, resolve.as_ref(), measures.as_ref(), None);
                if let Some(sql) = sql {
                    make_translated_expression(&sql, &expression)
                } else {
                    warn(
                        &scope,
                        &format!(
                            "DAX measure kept as-is; not translated to OSSIE_SQL_2026 ({})",
                            reason.unwrap_or_default()
                        ),
                    );
                    make_expression(&expression, DIALECT_DAX)
                }
            } else {
                make_expression(&expression, DIALECT_DAX)
            };
            let mut metric = Map::new();
            metric.insert("name".into(), json!(name));
            metric.insert("expression".into(), converted);
            if let Some(description) = measure.get("description") {
                if !description.is_null() && description.as_str() != Some("") {
                    metric.insert("description".into(), json!(text(description)));
                }
            }
            if let Some(datatype) = map_datatype(
                measure.get("dataType").and_then(Value::as_str),
                measure.get("formatString"),
                &scope,
            ) {
                metric.insert("datatype".into(), json!(datatype));
            }
            let (ai, mut stash) = split_ai_context(measure, MEASURE_CONSUMED);
            if let Some(ai) = ai {
                metric.insert("ai_context".into(), ai);
            }
            if let Some(extended) = lift_extended_metadata(&mut stash, false, &scope) {
                metric.insert("extended_metadata".into(), extended);
            }
            stash.insert("table".into(), json!(table_name));
            if translate_dax {
                stash.insert("tableIndex".into(), json!(index));
            }
            if name != measure_name {
                stash.insert("name".into(), json!(measure_name));
            }
            let mut metric_value = Value::Object(metric);
            write_stash(&mut metric_value, stash);
            metrics.push(metric_value);
        }
    }
    Ok((metrics, excluded))
}

fn scope_metrics_to_their_table(
    metrics: Vec<Value>,
    datasets: &mut [Value],
    resolve: Option<&Resolver>,
    measures: &HashMap<String, String>,
) -> Result<Vec<Value>> {
    let Some(resolve) = resolve else {
        return Ok(metrics);
    };
    let mut remaining = Vec::new();
    for metric in metrics {
        let stash = read_stash(&metric)?;
        let table_name = stash.get("table").and_then(Value::as_str).unwrap_or("");
        let Some(dataset_index) = datasets
            .iter()
            .position(|dataset| dataset.get("name").and_then(Value::as_str) == Some(table_name))
        else {
            remaining.push(metric);
            continue;
        };
        let Some(scoped) =
            dataset_scoped_expression(&metric, &datasets[dataset_index], resolve, measures)?
        else {
            remaining.push(metric);
            continue;
        };
        let mut moved = metric;
        if let Some(object) = moved.as_object_mut() {
            object.insert("expression".into(), scoped);
        }
        let dataset = datasets[dataset_index]
            .as_object_mut()
            .ok_or_else(|| ConversionError("dataset is not an object".into()))?;
        dataset
            .entry("metrics")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| ConversionError("dataset metrics are not a list".into()))?
            .push(moved);
    }
    Ok(remaining)
}

fn dataset_scoped_expression(
    metric: &Value,
    dataset: &Value,
    resolve: &Resolver,
    measures: &HashMap<String, String>,
) -> Result<Option<Value>> {
    let fields: HashSet<String> = dataset
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|field| {
            field
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();
    let metric_name = metric.get("name").and_then(Value::as_str).unwrap_or("");
    if fields.contains(metric_name) {
        return Ok(None);
    }
    let expression = metric.get("expression").cloned().unwrap_or(Value::Null);
    let portable = expression.get("sql").and_then(Value::as_str);
    let dax = expression
        .get("nonportable_dialects")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|entry| entry.get("dialect").and_then(Value::as_str) == Some(DIALECT_DAX))
        .and_then(|entry| entry.get("expression").and_then(Value::as_str));
    let (Some(_), Some(dax)) = (portable, dax) else {
        return Ok(None);
    };
    let dataset_name = dataset.get("name").and_then(Value::as_str).unwrap_or("");
    let (sql, _) = translate_measure(dax, resolve.as_ref(), Some(measures), Some(dataset_name));
    let Some(sql) = sql else {
        return Ok(None);
    };
    let mut scoped = expression;
    if let Some(object) = scoped.as_object_mut() {
        if object.contains_key("sql") {
            object.insert("sql".into(), json!(sql));
        }
    }
    Ok(Some(scoped))
}

fn measure_bodies(tables: &[(usize, Value)]) -> HashMap<String, String> {
    let mut bodies = HashMap::new();
    for (_, table) in tables {
        for measure in table
            .get("measures")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(name) = measure.get("name").and_then(Value::as_str) {
                bodies.insert(
                    name.to_string(),
                    measure.get("expression").map(text).unwrap_or_default(),
                );
            }
        }
    }
    bodies
}

fn strip_converted_measures(excluded_tables: Vec<Value>, metrics: &[Value]) -> Result<Vec<Value>> {
    let mut converted = HashSet::new();
    for metric in metrics {
        let stash = read_stash(metric)?;
        let table_name = stash.get("table").and_then(Value::as_str);
        let measure_name = stash
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| metric.get("name").and_then(Value::as_str));
        if let (Some(table_name), Some(measure_name)) = (table_name, measure_name) {
            converted.insert((table_name.to_lowercase(), measure_name.to_lowercase()));
        }
    }
    if converted.is_empty() {
        return Ok(excluded_tables);
    }
    let mut result = Vec::new();
    for table in excluded_tables {
        let Some(measures) = table.get("measures").and_then(Value::as_array) else {
            result.push(table);
            continue;
        };
        let table_name = table.get("name").and_then(Value::as_str).unwrap_or("");
        let remaining: Vec<Value> = measures
            .iter()
            .filter(|measure| {
                measure
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|name| {
                        !converted.contains(&(table_name.to_lowercase(), name.to_lowercase()))
                    })
                    .unwrap_or(true)
            })
            .cloned()
            .collect();
        if remaining.len() == measures.len() {
            result.push(table);
            continue;
        }
        let mut preserved = table;
        if remaining.is_empty() {
            preserved.as_object_mut().unwrap().remove("measures");
        } else {
            preserved
                .as_object_mut()
                .unwrap()
                .insert("measures".into(), Value::Array(remaining));
        }
        result.push(preserved);
    }
    Ok(result)
}

fn convert_relationships(
    relationships: Vec<Value>,
    exported_names: &HashSet<String>,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut converted = Vec::new();
    let mut excluded = Vec::new();
    let mut seen = HashSet::new();
    for relationship in relationships {
        let scope = format!(
            "relationship '{}'",
            relationship
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unnamed>")
        );
        let from_table = relationship.get("fromTable").and_then(Value::as_str);
        let from_column = relationship.get("fromColumn").and_then(Value::as_str);
        let to_table = relationship.get("toTable").and_then(Value::as_str);
        let to_column = relationship.get("toColumn").and_then(Value::as_str);
        let (Some(mut from_table), Some(mut from_column), Some(mut to_table), Some(mut to_column)) =
            (from_table, from_column, to_table, to_column)
        else {
            warn(&scope, "relationship is missing an endpoint; skipped");
            excluded.push(relationship);
            continue;
        };
        if relationship.get("isActive").and_then(Value::as_bool) == Some(false) {
            warn(
                &scope,
                "inactive relationships have no Apache Ossie counterpart; skipped",
            );
            excluded.push(relationship);
            continue;
        }
        if !exported_names.contains(from_table) || !exported_names.contains(to_table) {
            warn(
                &scope,
                "relationship references a table that is not exported; skipped",
            );
            excluded.push(relationship);
            continue;
        }
        let from_cardinality = relationship
            .get("fromCardinality")
            .map(text)
            .unwrap_or_else(|| "many".into())
            .to_lowercase();
        let to_cardinality = relationship
            .get("toCardinality")
            .map(text)
            .unwrap_or_else(|| "one".into())
            .to_lowercase();
        if from_cardinality == "many" && to_cardinality == "many" {
            warn(
                &scope,
                "many-to-many relationships have no Apache Ossie counterpart; skipped",
            );
            excluded.push(relationship);
            continue;
        }
        let flipped = from_cardinality == "one" && to_cardinality == "many";
        if flipped {
            std::mem::swap(&mut from_table, &mut to_table);
            std::mem::swap(&mut from_column, &mut to_column);
        }
        let name = format!("{from_table}_{from_column}_to_{to_table}_{to_column}");
        if !seen.insert(name.clone()) {
            warn(&scope, &format!("duplicate relationship '{name}'; skipped"));
            excluded.push(relationship);
            continue;
        }
        let mut converted_relationship = Map::new();
        converted_relationship.insert("name".into(), json!(name));
        converted_relationship.insert("from".into(), json!(from_table));
        converted_relationship.insert("to".into(), json!(to_table));
        converted_relationship.insert("from_columns".into(), json!([from_column]));
        converted_relationship.insert("to_columns".into(), json!([to_column]));
        if from_cardinality == "one" && to_cardinality == "one" {
            converted_relationship.insert("cardinality".into(), json!("OneToOne"));
        }
        let (ai, mut stash) = split_ai_context(&relationship, RELATIONSHIP_CONSUMED);
        if let Some(ai) = ai {
            converted_relationship.insert("ai_context".into(), ai);
        }
        if let Some(original) = relationship.get("name") {
            stash.insert("name".into(), original.clone());
        }
        for key in ["fromCardinality", "toCardinality"] {
            if let Some(value) = relationship.get(key) {
                stash.insert(key.into(), value.clone());
            }
        }
        if let Some(value) = relationship.get("isActive") {
            stash.insert("isActive".into(), value.clone());
        }
        if flipped {
            stash.insert("flipped".into(), json!(true));
        }
        if flipped
            || [
                "crossFilteringBehavior",
                "isActive",
                "relyOnReferentialIntegrity",
                "fromCardinality",
                "toCardinality",
            ]
            .iter()
            .any(|key| relationship.get(*key).is_some())
        {
            stash.insert(
                "normalizedEndpoints".into(),
                json!([from_table, from_column, to_table, to_column]),
            );
        }
        let mut value = Value::Object(converted_relationship);
        write_stash(&mut value, stash);
        converted.push(value);
    }
    Ok((converted, excluded))
}

fn split_ai_context(obj: &Value, consumed: &[&str]) -> (Option<Value>, Map<String, Value>) {
    let mut stash = passthrough(obj.as_object().unwrap(), consumed);
    let Some(annotations) = stash.get("annotations").and_then(Value::as_array).cloned() else {
        return (None, stash);
    };
    let mut ai_context = None;
    let mut remaining = Vec::new();
    for annotation in annotations {
        if annotation.get("name").and_then(Value::as_str) == Some("OssieAIContext") {
            if ai_context.is_none() {
                if let Some(value) = annotation.get("value") {
                    ai_context = Some(decode_ai_context(value));
                }
            }
        } else {
            remaining.push(annotation);
        }
    }
    if remaining.is_empty() {
        crate::common::shift_remove(&mut stash, "annotations");
    } else {
        stash.insert("annotations".into(), Value::Array(remaining));
    }
    (ai_context, stash)
}

fn decode_ai_context(value: &Value) -> Value {
    let Some(text) = value.as_str() else {
        return value.clone();
    };
    let Ok(decoded) = serde_json::from_str::<Value>(text) else {
        return value.clone();
    };
    let Some(object) = decoded.as_object() else {
        return value.clone();
    };
    if object
        .get("instructions")
        .map(|item| !item.is_string())
        .unwrap_or(false)
    {
        return value.clone();
    }
    for key in ["synonyms", "examples"] {
        if let Some(items) = object.get(key) {
            if !items
                .as_array()
                .map(|items| items.iter().all(Value::is_string))
                .unwrap_or(false)
            {
                return value.clone();
            }
        }
    }
    decoded
}

fn stash_model(
    semantic_model: &mut Map<String, Value>,
    bim_file: &Value,
    model: &Map<String, Value>,
    stash: &mut Map<String, Value>,
    excluded_tables: Vec<Value>,
    excluded_relationships: Vec<Value>,
    excluded_measures: Vec<Value>,
) {
    let document = passthrough(bim_file.as_object().unwrap(), DOCUMENT_CONSUMED);
    if model
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
        && bim_file.get("description").is_some()
    {
        stash.insert("descriptionSource".into(), json!("document"));
    } else if model.get("description").is_some() && bim_file.get("description").is_some() {
        let mut document = document;
        document.insert(
            "description".into(),
            bim_file.get("description").unwrap().clone(),
        );
        if !document.is_empty() {
            stash.insert("document".into(), Value::Object(document));
        }
        finish_stash(
            semantic_model,
            stash,
            excluded_tables,
            excluded_relationships,
            excluded_measures,
        );
        return;
    }
    if !document.is_empty() {
        stash.insert("document".into(), Value::Object(document));
    }
    finish_stash(
        semantic_model,
        stash,
        excluded_tables,
        excluded_relationships,
        excluded_measures,
    );
}

fn finish_stash(
    semantic_model: &mut Map<String, Value>,
    stash: &mut Map<String, Value>,
    excluded_tables: Vec<Value>,
    excluded_relationships: Vec<Value>,
    excluded_measures: Vec<Value>,
) {
    if !excluded_tables.is_empty() {
        for table in &excluded_tables {
            let name = table.get("name").and_then(Value::as_str).unwrap_or("");
            let reason = exclusion_reason(table).unwrap_or("excluded");
            warn(
                &format!("table '{name}'"),
                &format!(
                    "{reason}; excluded from the Apache Ossie model and preserved in nonportable_extensions"
                ),
            );
        }
        stash.insert("excludedTables".into(), Value::Array(excluded_tables));
    }
    if !excluded_relationships.is_empty() {
        stash.insert(
            "excludedRelationships".into(),
            Value::Array(excluded_relationships),
        );
    }
    if !excluded_measures.is_empty() {
        stash.insert("excludedMeasures".into(), Value::Array(excluded_measures));
    }
    let mut model = Value::Object(semantic_model.clone());
    write_stash(&mut model, stash.clone());
    *semantic_model = model.as_object().unwrap().clone();
}
