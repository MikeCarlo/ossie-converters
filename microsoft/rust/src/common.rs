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
use std::sync::OnceLock;

use crate::error::{ConversionError, Result};
use crate::warn::warn;

pub const OSSIE_VERSION: &str = "0.3.0.dev0";
pub const VENDOR: &str = "POWER_BI";
pub const DIALECT_DAX: &str = "DAX";
pub const DIALECT_ANSI: &str = "ANSI_SQL";
pub const DIALECT_OSSIE_SQL: &str = "OSSIE_SQL_2026";
pub const PORTABLE_SQL: &str = "";
pub const STASH_VERSION: i64 = 2;
pub const DEFAULT_COMPATIBILITY_LEVEL: i64 = 1550;
pub const DATE_ONLY_FORMAT: &str = "yyyy-mm-dd";
pub const TIME_ONLY_FORMAT: &str = "Long Time";
pub const UNDERLYING_DATETIME_TYPE_ANNOTATION: &str = "UnderlyingDateTimeDataType";

pub const PRESERVED: &str = "preserved in the Power BI stash for round trip, but not represented in the Apache Ossie document";
pub const DROPPED: &str = "dropped, because a Power BI semantic model has nowhere to record it";

pub fn auto_date_table_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(LocalDateTable_|DateTableTemplate_)").unwrap())
}

pub fn identifier_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap())
}

const RESERVED: &[&str] = &[
    "and",
    "as",
    "between",
    "by",
    "case",
    "cast",
    "current_date",
    "current_time",
    "current_timestamp",
    "distinct",
    "else",
    "end",
    "extract",
    "false",
    "from",
    "ilike",
    "in",
    "is",
    "like",
    "not",
    "null",
    "or",
    "order",
    "then",
    "true",
    "try_cast",
    "when",
    "where",
    "add",
    "all",
    "alter",
    "autoincrement",
    "check",
    "collate",
    "commit",
    "constraint",
    "create",
    "default",
    "deferrable",
    "delete",
    "drop",
    "escape",
    "except",
    "exists",
    "foreign",
    "group",
    "having",
    "index",
    "insert",
    "intersect",
    "into",
    "isnull",
    "join",
    "limit",
    "nothing",
    "notnull",
    "on",
    "primary",
    "raise",
    "references",
    "returning",
    "select",
    "set",
    "table",
    "to",
    "transaction",
    "union",
    "unique",
    "update",
    "using",
    "values",
];

pub const TMSL_UNSUPPORTED_MODEL: &[(&str, &str)] = &[
    ("roles", "row-level security roles"),
    ("perspectives", "perspectives"),
    ("cultures", "translations and linguistic metadata"),
    (
        "expressions",
        "shared Power Query expressions and parameters",
    ),
    ("dataSources", "data source definitions"),
    ("queryGroups", "Power Query group folders"),
];
pub const TMSL_UNSUPPORTED_TABLE: &[(&str, &str)] = &[
    ("hierarchies", "hierarchies"),
    ("calculationGroup", "a calculation group"),
    ("refreshPolicy", "an incremental refresh policy"),
    ("defaultDetailRowsDefinition", "a detail rows definition"),
];
pub const TMSL_UNSUPPORTED_COLUMN: &[(&str, &str)] = &[
    ("variations", "date table variations"),
    ("sortByColumn", "a sort-by-column"),
];
pub const TMSL_UNSUPPORTED_MEASURE: &[(&str, &str)] = &[
    ("kpi", "a KPI"),
    ("detailRowsDefinition", "a detail rows definition"),
];
pub const OSSIE_UNSUPPORTED: &[(&str, &str)] = &[("label", "a display label")];

pub fn tmsl_to_ossie_datatype(value: &str) -> Option<&'static str> {
    Some(match value {
        "string" => "String",
        "int64" => "Integer",
        "decimal" => "Decimal",
        "double" => "Float",
        "boolean" => "Boolean",
        "dateTime" => "DateTime",
        "binary" | "variant" => "Opaque",
        _ => return None,
    })
}

pub fn ossie_to_tmsl_datatype(value: &str) -> Option<&'static str> {
    Some(match value {
        "String" => "string",
        "Integer" => "int64",
        "Decimal" => "decimal",
        "Float" => "double",
        "Boolean" => "boolean",
        "Date" | "DateTime" | "Time" | "DateTimeTz" => "dateTime",
        _ => return None,
    })
}

pub fn text(value: &Value) -> String {
    match value {
        Value::Array(lines) => lines
            .iter()
            .map(|line| match line {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::String(text) => text.clone(),
        Value::Null => "None".to_string(),
        other => other.to_string(),
    }
}

pub fn is_date_only_format(format_string: Option<&Value>) -> bool {
    let Some(format_string) = format_string else {
        return false;
    };
    if format_string.is_null() {
        return false;
    }
    let normalized = text(format_string).trim().to_string();
    if normalized.is_empty() {
        return false;
    }
    let lower = normalized.to_lowercase();
    if matches!(
        lower.as_str(),
        "long date"
            | "medium date"
            | "short date"
            | "general date"
            | "long time"
            | "medium time"
            | "short time"
    ) {
        return matches!(lower.as_str(), "long date" | "medium date" | "short date");
    }
    let stripped = Regex::new(r#""[^"]*"|\\."#)
        .unwrap()
        .replace_all(&normalized, "");
    let has_date = Regex::new(r"[ymd]").unwrap().is_match(&stripped);
    let has_time = Regex::new(r"(?i)[hns]|AM/PM|A/P|am/pm")
        .unwrap()
        .is_match(&stripped);
    has_date && !has_time
}

pub fn underlying_datetime_type(obj: &Value) -> Option<String> {
    let annotations = obj.get("annotations")?.as_array()?;
    for annotation in annotations {
        if annotation.get("name").and_then(Value::as_str)
            == Some(UNDERLYING_DATETIME_TYPE_ANNOTATION)
        {
            let value = annotation.get("value").and_then(Value::as_str)?;
            if value == "Date" || value == "Time" {
                return Some(value.to_string());
            }
            return None;
        }
    }
    None
}

pub fn read_stash(obj: &Value) -> Result<Map<String, Value>> {
    if obj.get("custom_extensions").is_some() {
        return Err(ConversionError(
            "Legacy 'custom_extensions' are not supported; use 'nonportable_extensions' with object-valued data".into(),
        ));
    }
    let Some(extensions) = obj.get("nonportable_extensions").and_then(Value::as_array) else {
        return Ok(Map::new());
    };
    for ext in extensions {
        if ext.get("vendor_name").and_then(Value::as_str) != Some(VENDOR) {
            continue;
        }
        let Some(raw) = ext.get("data").and_then(Value::as_object) else {
            return Err(ConversionError(format!(
                "{VENDOR} nonportable_extensions data must be an object"
            )));
        };
        let mut data = Map::new();
        let mut version = json!(STASH_VERSION);
        for (key, value) in raw {
            if key == "_v" {
                version = value.clone();
            } else {
                data.insert(key.clone(), value.clone());
            }
        }
        let Some(version) = version.as_i64() else {
            return Err(ConversionError(format!(
                "{VENDOR} nonportable_extensions data has a non-integer version '_v': {version}"
            )));
        };
        if version > STASH_VERSION {
            return Err(ConversionError(format!(
                "{VENDOR} nonportable_extensions data was written by a newer converter (format version {version}, this converter understands {STASH_VERSION}); upgrade ossie-microsoft"
            )));
        }
        return Ok(data);
    }
    Ok(Map::new())
}

pub fn write_stash(obj: &mut Value, data: Map<String, Value>) {
    if data.is_empty() {
        return;
    }
    let mut payload = Map::new();
    payload.insert("_v".into(), json!(STASH_VERSION));
    for (key, value) in data {
        payload.insert(key, value);
    }
    let object = obj.as_object_mut().expect("stash target is an object");
    let extensions = object
        .entry("nonportable_extensions")
        .or_insert_with(|| json!([]));
    let list = extensions.as_array_mut().expect("extensions array");
    for ext in list.iter_mut() {
        if ext.get("vendor_name").and_then(Value::as_str) == Some(VENDOR) {
            ext.as_object_mut()
                .unwrap()
                .insert("data".into(), Value::Object(payload));
            return;
        }
    }
    list.push(json!({"vendor_name": VENDOR, "data": payload}));
}

pub fn sql_identifier(name: &str) -> String {
    if identifier_re().is_match(name) && !RESERVED.contains(&name.to_lowercase().as_str()) {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

pub fn sql_identifier_name(expression: &str, dialect: &str) -> Option<String> {
    let stripped = expression.trim();
    if identifier_re().is_match(stripped) {
        return Some(stripped.to_string());
    }
    if matches!(dialect, DIALECT_ANSI | DIALECT_OSSIE_SQL | "SNOWFLAKE") {
        let re = Regex::new(r#"^"(?:[^"]|"")+"$"#).unwrap();
        if re.is_match(stripped) {
            return Some(stripped[1..stripped.len() - 1].replace("\"\"", "\""));
        }
        return None;
    }
    if dialect == "DATABRICKS" {
        let re = Regex::new(r"^`(?:[^`]|``)+`$").unwrap();
        if re.is_match(stripped) {
            return Some(stripped[1..stripped.len() - 1].replace("``", "`"));
        }
        return None;
    }
    if dialect == "BIGQUERY" {
        let re = Regex::new(r"^`(?:[^`\\.]|\\[`\\])+`$").unwrap();
        if re.is_match(stripped) {
            let inner = &stripped[1..stripped.len() - 1];
            return Some(
                Regex::new(r"\\([`\\])")
                    .unwrap()
                    .replace_all(inner, "$1")
                    .into_owned(),
            );
        }
    }
    None
}

pub fn dialect_expressions(expression: Option<&Value>) -> Result<Vec<(String, String)>> {
    let mut result = Vec::new();
    let Some(expression) = expression else {
        return Ok(result);
    };
    if let Some(entries) = expression
        .get("nonportable_dialects")
        .and_then(Value::as_array)
    {
        for entry in entries {
            let dialect = entry.get("dialect").and_then(Value::as_str);
            let expr = entry.get("expression");
            if let Some(expr) = expr {
                if !expr.is_string() && !expr.is_null() {
                    return Err(ConversionError(format!(
                        "expression must be a string, got {}",
                        type_name(expr)
                    )));
                }
            }
            if let (Some(dialect), Some(expr)) = (dialect, expr.and_then(Value::as_str)) {
                if !dialect.is_empty() && !expr.is_empty() {
                    result.push((dialect.to_string(), expr.to_string()));
                }
            }
        }
    }
    if let Some(sql) = expression.get("sql") {
        if !sql.is_string() && !sql.is_null() {
            return Err(ConversionError(format!(
                "sql must be a string, got {}",
                type_name(sql)
            )));
        }
        if let Some(sql) = sql.as_str() {
            if !sql.is_empty() {
                result.push((PORTABLE_SQL.to_string(), sql.to_string()));
            }
        }
    }
    Ok(result)
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

pub fn make_expression(expression: &str, dialect: &str) -> Value {
    json!({"nonportable_dialects": [{"dialect": dialect, "expression": expression}]})
}

pub fn make_translated_expression(sql: &str, dax_expression: &str) -> Value {
    json!({
        "sql": sql,
        "nonportable_dialects": [{"dialect": DIALECT_DAX, "expression": dax_expression}]
    })
}

/// Remove a key without moving the keys that follow it. `Map::remove` swaps the
/// last entry into the gap, which changes the Power BI stash order and the YAML.
pub fn shift_remove(map: &mut Map<String, Value>, key: &str) -> Option<Value> {
    let mut removed = None;
    let mut kept = Map::new();
    for (name, value) in map.iter() {
        if name == key {
            removed = Some(value.clone());
        } else {
            kept.insert(name.clone(), value.clone());
        }
    }
    *map = kept;
    removed
}

pub fn passthrough(obj: &Map<String, Value>, consumed: &[&str]) -> Map<String, Value> {
    obj.iter()
        .filter(|(key, value)| {
            !consumed.contains(&key.as_str())
                && !value.is_null()
                && value
                    .as_array()
                    .map(|items| !items.is_empty())
                    .unwrap_or(true)
                && value
                    .as_object()
                    .map(|items| !items.is_empty())
                    .unwrap_or(true)
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

pub fn lift_extended_metadata(
    stash: &mut Map<String, Value>,
    include_aggregation: bool,
    scope: &str,
) -> Option<Value> {
    let mut metadata = Map::new();
    if let Some(raw) = stash.get("isHidden").cloned() {
        if let Some(flag) = raw.as_bool() {
            metadata.insert("hidden".into(), json!(flag));
            shift_remove(stash, "isHidden");
        } else {
            warn(
                scope,
                &format!("isHidden {raw} is not a boolean; kept in nonportable_extensions"),
            );
        }
    }
    if let Some(raw) = stash.get("displayFolder").cloned() {
        if let Some(folder) = raw.as_str() {
            if !folder.is_empty() {
                metadata.insert(
                    "group_labels".into(),
                    json!(folder.split(';').collect::<Vec<_>>()),
                );
            }
            shift_remove(stash, "displayFolder");
        } else {
            warn(
                scope,
                &format!("displayFolder {raw} is not a string; kept in nonportable_extensions"),
            );
        }
    }
    if include_aggregation {
        if let Some(raw) = stash.get("summarizeBy").cloned() {
            let mapped = raw.as_str().and_then(|value| match value {
                "sum" => Some("sum"),
                "average" => Some("avg"),
                "min" => Some("min"),
                "max" => Some("max"),
                "count" => Some("count"),
                "distinctCount" => Some("count_distinct"),
                "none" => Some("none"),
                _ => None,
            });
            if let Some(mapped) = mapped {
                metadata.insert("default_aggregation".into(), json!(mapped));
                shift_remove(stash, "summarizeBy");
            } else if raw.as_str() == Some("default") {
                warn(
                    scope,
                    "summarizeBy 'default' is the Power BI engine default, not an Ossie aggregation; default_aggregation omitted and the value kept in nonportable_extensions",
                );
            } else {
                warn(
                    scope,
                    &format!(
                        "summarizeBy {} is not an Ossie default_aggregation; omitted and kept in nonportable_extensions",
                        python_repr(&raw)
                    ),
                );
            }
        }
        if let Some(value) = lift_enum_annotation(
            stash,
            "default_time_granularity",
            &["day", "week", "month", "quarter", "year", "auto"],
            "time granularity",
            scope,
        ) {
            metadata.insert("default_time_granularity".into(), json!(value));
        }
    } else if let Some(value) = lift_enum_annotation(
        stash,
        "desired_direction",
        &["higher_is_better", "lower_is_better", "neutral"],
        "desired direction",
        scope,
    ) {
        metadata.insert("desired_direction".into(), json!(value));
    }
    if metadata.is_empty() {
        None
    } else {
        Some(Value::Object(metadata))
    }
}

fn lift_enum_annotation(
    stash: &mut Map<String, Value>,
    name: &str,
    allowed: &[&str],
    kind: &str,
    scope: &str,
) -> Option<String> {
    let annotations = stash.get("annotations")?.as_array()?.clone();
    for (index, annotation) in annotations.iter().enumerate() {
        if annotation.get("name").and_then(Value::as_str) != Some(name) {
            continue;
        }
        let value = annotation.get("value");
        if let Some(value) = value.and_then(Value::as_str) {
            if allowed.contains(&value) {
                let lifted = value.to_string();
                let mut remaining = annotations;
                remaining.remove(index);
                if remaining.is_empty() {
                    shift_remove(stash, "annotations");
                } else {
                    stash.insert("annotations".into(), Value::Array(remaining));
                }
                return Some(lifted);
            }
        }
        warn(
            scope,
            &format!(
                "{name} {} is not an Ossie {kind}; kept in nonportable_extensions",
                python_repr(value.unwrap_or(&Value::Null))
            ),
        );
        return None;
    }
    None
}

pub fn apply_extended_metadata(
    target: &mut Map<String, Value>,
    source: &Value,
    include_aggregation: bool,
    scope: &str,
) {
    let Some(metadata) = source.get("extended_metadata") else {
        return;
    };
    let Some(metadata) = metadata.as_object() else {
        warn(scope, "extended_metadata is not an object; ignored");
        return;
    };
    if let Some(hidden) = metadata.get("hidden") {
        if let Some(flag) = hidden.as_bool() {
            target.insert("isHidden".into(), json!(flag));
        } else {
            target.remove("isHidden");
            warn(
                scope,
                "extended_metadata.hidden must be a boolean; isHidden omitted",
            );
        }
    }
    if let Some(labels) = metadata.get("group_labels") {
        if let Some(labels) = labels.as_array() {
            if labels.iter().all(Value::is_string) {
                let labels: Vec<&str> = labels.iter().filter_map(Value::as_str).collect();
                if labels.iter().any(|label| label.contains(';')) {
                    warn(
                        scope,
                        "a group label contains ';', which Power BI uses to separate display folders; displayFolder may be ambiguous",
                    );
                }
                if labels.is_empty() {
                    target.remove("displayFolder");
                } else {
                    target.insert("displayFolder".into(), json!(labels.join(";")));
                }
            } else {
                target.remove("displayFolder");
                warn(
                    scope,
                    "extended_metadata.group_labels must be a list of strings; displayFolder omitted",
                );
            }
        } else {
            target.remove("displayFolder");
            warn(
                scope,
                "extended_metadata.group_labels must be a list of strings; displayFolder omitted",
            );
        }
    }
    if include_aggregation {
        if let Some(value) = metadata.get("default_aggregation") {
            let summarize = value.as_str().and_then(|value| match value {
                "sum" => Some("sum"),
                "avg" => Some("average"),
                "min" => Some("min"),
                "max" => Some("max"),
                "count" => Some("count"),
                "count_distinct" => Some("distinctCount"),
                "none" => Some("none"),
                _ => None,
            });
            if let Some(summarize) = summarize {
                target.insert("summarizeBy".into(), json!(summarize));
            } else {
                target.remove("summarizeBy");
                if matches!(value.as_str(), Some("median" | "stddev" | "variance")) {
                    warn(
                        scope,
                        &format!(
                            "default_aggregation {} has no Power BI summarizeBy; summarizeBy omitted",
                            python_repr(value)
                        ),
                    );
                } else {
                    warn(
                        scope,
                        &format!(
                            "default_aggregation {} is not an Ossie aggregation; summarizeBy omitted",
                            python_repr(value)
                        ),
                    );
                }
            }
        }
        apply_enum_annotation(
            target,
            metadata,
            "default_time_granularity",
            &["day", "week", "month", "quarter", "year", "auto"],
            "time granularity",
            scope,
        );
    } else {
        apply_enum_annotation(
            target,
            metadata,
            "desired_direction",
            &["higher_is_better", "lower_is_better", "neutral"],
            "desired direction",
            scope,
        );
    }
}

fn apply_enum_annotation(
    target: &mut Map<String, Value>,
    metadata: &Map<String, Value>,
    key: &str,
    allowed: &[&str],
    kind: &str,
    scope: &str,
) {
    let Some(value) = metadata.get(key) else {
        return;
    };
    if let Some(value) = value.as_str() {
        if allowed.contains(&value) {
            set_annotation(target, key, value);
            return;
        }
    }
    clear_annotation(target, key);
    warn(
        scope,
        &format!(
            "extended_metadata.{key} {} is not an Ossie {kind}; annotation omitted",
            python_repr(value)
        ),
    );
}

pub fn set_annotation(target: &mut Map<String, Value>, name: &str, value: &str) {
    let annotations = target
        .entry("annotations")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .unwrap();
    for annotation in annotations.iter_mut() {
        if annotation.get("name").and_then(Value::as_str) == Some(name) {
            annotation
                .as_object_mut()
                .unwrap()
                .insert("value".into(), json!(value));
            return;
        }
    }
    annotations.push(json!({"name": name, "value": value}));
}

fn clear_annotation(target: &mut Map<String, Value>, name: &str) {
    let Some(annotations) = target.get("annotations").and_then(Value::as_array) else {
        return;
    };
    let remaining: Vec<Value> = annotations
        .iter()
        .filter(|annotation| annotation.get("name").and_then(Value::as_str) != Some(name))
        .cloned()
        .collect();
    if remaining.is_empty() {
        target.remove("annotations");
    } else {
        target.insert("annotations".into(), Value::Array(remaining));
    }
}

pub fn python_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => format!("'{text}'"),
        other => other.to_string(),
    }
}

pub fn prune(mapping: Map<String, Value>) -> Map<String, Value> {
    mapping
        .into_iter()
        .filter(|(_, value)| {
            !value.is_null()
                && value.as_str() != Some("")
                && value
                    .as_array()
                    .map(|items| !items.is_empty())
                    .unwrap_or(true)
                && value
                    .as_object()
                    .map(|items| !items.is_empty())
                    .unwrap_or(true)
        })
        .collect()
}

pub fn as_object_mut(value: &mut Value) -> &mut Map<String, Value> {
    value.as_object_mut().expect("object")
}
