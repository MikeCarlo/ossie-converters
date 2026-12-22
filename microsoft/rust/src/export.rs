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
use crate::error::{ConversionError, Result};
use crate::sql_to_dax;
use crate::warn::{warn, warn_unsupported};
use crate::yaml::load_yaml;

const STASH_CONTROL_KEYS: &[&str] = &[
    "excludedMeasures",
    "excludedRelationships",
    "excludedTables",
    "document",
    "descriptionSource",
];
const TABLE_CONTROL_KEYS: &[&str] = &["excludedColumns"];
const RELATIONSHIP_CONTROL_KEYS: &[&str] = &["flipped", "name", "normalizedEndpoints"];
const MEASURE_CONTROL_KEYS: &[&str] = &["table", "name", "tableIndex"];
const COLUMN_CONTROL_KEYS: &[&str] = &["dataType", "sourceColumn"];

type ConvertedDatasets = (Vec<Value>, HashMap<String, HashSet<String>>, Vec<Value>);

pub fn convert_ossie_to_semantic_model(input: &str) -> Result<Value> {
    convert_ossie_to_semantic_model_with_bindings(input, None, false)
}

pub fn convert_ossie_to_semantic_model_with_bindings(
    input: &str,
    source_bindings: Option<&Value>,
    require_source_bindings: bool,
) -> Result<Value> {
    let mut document = load_yaml(input)?;
    if document.get("semantic_model").is_some() {
        document = unwrap_ossie_0_1_1(&document)?;
    }
    if document.get("dialects").is_some() || document.get("vendors").is_some() {
        return Err(ConversionError(
            "Root dialects and vendors are not supported by the Ossie spec".into(),
        ));
    }
    if document
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
    {
        return Err(ConversionError(
            "document requires 'name' and 'datasets' at the root".into(),
        ));
    }
    let datasets = document
        .get("datasets")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            ConversionError("document 'datasets' must be a non-empty list of named objects".into())
        })?;
    if datasets.is_empty()
        || datasets
            .iter()
            .any(|dataset| dataset.get("name").and_then(Value::as_str).is_none())
    {
        return Err(ConversionError(
            "document 'datasets' must be a non-empty list of named objects".into(),
        ));
    }
    if let Some(version) = document.get("version").and_then(Value::as_str) {
        if version != OSSIE_VERSION {
            warn(
                "document",
                &format!(
                    "document targets Apache Ossie spec {version}, this converter targets {OSSIE_VERSION}; conversion may be incomplete"
                ),
            );
        }
    }

    let stash = read_stash(&document)?;
    warn_foreign_extensions("model", &document);
    warn_unsupported(
        "model",
        document.as_object().unwrap(),
        OSSIE_UNSUPPORTED,
        "Power BI",
        DROPPED,
    );

    let (mut tables, table_columns, generated_partitions) =
        convert_datasets(datasets, source_bindings, require_source_bindings)?;
    if let Some(excluded) = stash.get("excludedTables").and_then(Value::as_array) {
        tables.extend(excluded.iter().cloned());
    }
    let mut seen_measures = HashMap::new();
    let mut positions: HashMap<(usize, String), usize> = HashMap::new();
    apply_dataset_metrics(&mut tables, datasets, &mut seen_measures, &mut positions)?;
    apply_measures(
        &mut tables,
        document
            .get("metrics")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        &mut seen_measures,
        None,
        &mut positions,
    )?;
    restore_measure_order(&mut tables, &positions);
    restore_excluded_measures(
        &mut tables,
        stash
            .get("excludedMeasures")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    );

    let mut relationships = convert_relationships(
        document
            .get("relationships")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        &table_columns,
    )?;
    if let Some(excluded) = stash.get("excludedRelationships").and_then(Value::as_array) {
        relationships.extend(excluded.iter().cloned());
    }

    let mut model = Map::new();
    model.insert("tables".into(), Value::Array(tables));
    if !generated_partitions.is_empty() {
        let (expressions, expression_name) =
            merge_direct_lake_expressions(stash.get("expressions"), None)?;
        model.insert("expressions".into(), expressions);
        if let Some(tables) = model.get_mut("tables").and_then(Value::as_array_mut) {
            for table in tables {
                if let Some(partitions) = table.get_mut("partitions").and_then(Value::as_array_mut)
                {
                    for partition in partitions {
                        if partition.get("mode").and_then(Value::as_str) == Some("directLake") {
                            if let Some(source) =
                                partition.get_mut("source").and_then(Value::as_object_mut)
                            {
                                source.insert("expressionSource".into(), json!(expression_name));
                            }
                        }
                    }
                }
            }
        }
    }
    let description = document.get("description").cloned();
    if description.as_ref().and_then(Value::as_str).is_some()
        && stash.get("descriptionSource").and_then(Value::as_str) != Some("document")
    {
        model.insert("description".into(), description.clone().unwrap());
    }
    if !relationships.is_empty() {
        model.insert("relationships".into(), Value::Array(relationships));
    }
    let document_properties = stash
        .get("document")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (key, value) in &stash {
        if !STASH_CONTROL_KEYS.contains(&key.as_str()) {
            model.entry(key.clone()).or_insert(value.clone());
        }
    }
    model.entry("culture").or_insert(json!("en-US"));
    apply_ai_context(&mut model, document.get("ai_context"));

    let mut bim = Map::new();
    bim.insert(
        "name".into(),
        document
            .get("name")
            .cloned()
            .unwrap_or(json!("semantic_model")),
    );
    if description.as_ref().and_then(Value::as_str).is_some()
        && stash.get("descriptionSource").and_then(Value::as_str) == Some("document")
    {
        bim.insert("description".into(), description.unwrap());
    }
    for (key, value) in document_properties {
        bim.insert(key, value);
    }
    bim.entry("compatibilityLevel")
        .or_insert(json!(DEFAULT_COMPATIBILITY_LEVEL));
    if !generated_partitions.is_empty() || source_bindings.is_some() {
        let minimum = if !generated_partitions.is_empty() {
            1702
        } else {
            1400
        };
        let level = bim
            .get("compatibilityLevel")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                ConversionError(
                    "POWER_BI nonportable_extensions document 'compatibilityLevel' must be an integer when generating Power BI partitions".into(),
                )
            })?;
        bim.insert("compatibilityLevel".into(), json!(level.max(minimum)));
    }
    if bim
        .get("compatibilityLevel")
        .and_then(Value::as_i64)
        .map(|level| level >= 1465)
        .unwrap_or(false)
    {
        model
            .entry("defaultPowerBIDataSourceVersion")
            .or_insert(json!("powerBI_V3"));
    }
    bim.insert("model".into(), Value::Object(model));
    Ok(Value::Object(bim))
}

fn unwrap_ossie_0_1_1(document: &Value) -> Result<Value> {
    if document.get("version").and_then(Value::as_str) != Some("0.1.1") {
        return Err(ConversionError(
            "Legacy 'semantic_model' wrappers are only supported for Ossie 0.1.1; place model properties at the document root for other versions".into(),
        ));
    }
    let models = document
        .get("semantic_model")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            ConversionError(
                "Ossie 0.1.1 'semantic_model' must contain exactly one model object".into(),
            )
        })?;
    if models.len() != 1 || !models[0].is_object() {
        return Err(ConversionError(
            "Ossie 0.1.1 'semantic_model' must contain exactly one model object".into(),
        ));
    }
    for key in ["dialects", "vendors"] {
        if document.get(key).is_some() {
            warn(
                "document",
                &format!("legacy root '{key}' declaration is discarded during migration"),
            );
        }
    }
    let mut normalized = normalize_wrapped_object(&models[0])?;
    let mut result = Map::new();
    result.insert("version".into(), json!(OSSIE_VERSION));
    for (key, value) in normalized.as_object_mut().unwrap().clone() {
        result.insert(key, value);
    }
    Ok(Value::Object(result))
}

fn normalize_wrapped_object(obj: &Value) -> Result<Value> {
    let mut normalized = obj.as_object().cloned().unwrap_or_default();
    if let Some(expression) = obj.get("expression").and_then(Value::as_object) {
        if expression.contains_key("dialects") {
            if expression.contains_key("nonportable_dialects") {
                return Err(ConversionError(
                    "A wrapped expression cannot mix legacy dialects and nonportable_dialects"
                        .into(),
                ));
            }
            let mut expression = expression.clone();
            let dialects = expression.remove("dialects").unwrap();
            expression.insert("nonportable_dialects".into(), dialects);
            normalized.insert("expression".into(), Value::Object(expression));
        }
    }
    if obj.get("custom_extensions").is_some() {
        if obj.get("nonportable_extensions").is_some() {
            return Err(ConversionError(
                "A wrapped model object cannot mix legacy and current extensions".into(),
            ));
        }
        let mut extensions = Vec::new();
        for ext in normalized
            .remove("custom_extensions")
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
        {
            let vendor = ext
                .get("vendor_name")
                .or_else(|| ext.get("vendor"))
                .cloned()
                .unwrap_or(Value::Null);
            let mut data = json!({});
            if vendor.as_str() == Some(VENDOR) {
                data = ext
                    .get("data")
                    .or_else(|| ext.get("content"))
                    .cloned()
                    .unwrap_or(json!({}));
                if let Some(text) = data.as_str() {
                    data = serde_json::from_str(text).map_err(|_| {
                        ConversionError("Legacy POWER_BI extension data is invalid JSON".into())
                    })?;
                }
            }
            extensions.push(json!({"vendor_name": vendor, "data": data}));
        }
        normalized.insert("nonportable_extensions".into(), Value::Array(extensions));
    }
    for key in ["datasets", "fields", "metrics", "relationships"] {
        if let Some(children) = obj.get(key).and_then(Value::as_array) {
            let mut converted = Vec::new();
            for child in children {
                if child.is_object() {
                    converted.push(normalize_wrapped_object(child)?);
                } else {
                    converted.push(child.clone());
                }
            }
            normalized.insert(key.into(), Value::Array(converted));
        }
    }
    Ok(Value::Object(normalized))
}

fn convert_datasets(
    datasets: &[Value],
    source_bindings: Option<&Value>,
    require_source_bindings: bool,
) -> Result<ConvertedDatasets> {
    let mut tables = Vec::new();
    let mut table_columns = HashMap::new();
    let mut generated_partitions = Vec::new();
    for dataset in datasets {
        let (table, generated) =
            convert_dataset(dataset, source_bindings, require_source_bindings)?;
        if let Some(generated) = generated {
            generated_partitions.push(generated);
        }
        let name = table
            .get("name")
            .and_then(Value::as_str)
            .unwrap()
            .to_string();
        let columns = table
            .get("columns")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|column| {
                column
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect();
        table_columns.insert(name, columns);
        tables.push(table);
    }
    Ok((tables, table_columns, generated_partitions))
}

fn convert_dataset(
    dataset: &Value,
    source_bindings: Option<&Value>,
    require_source_bindings: bool,
) -> Result<(Value, Option<Value>)> {
    let name = dataset.get("name").and_then(Value::as_str).unwrap();
    let scope = format!("dataset '{name}'");
    let mut stash = read_stash(dataset)?;
    let mut partitions = stash.get("partitions").cloned();
    let binding = source_bindings.and_then(|bindings| bindings.get(name));
    if source_bindings.is_some() && binding.is_none() && partitions.is_none() {
        let message = "missing Snowflake source binding; add this dataset to --source-bindings";
        if require_source_bindings {
            return Err(ConversionError(format!("[{scope}] {message}")));
        }
        warn(&scope, &format!("{message}. Using the default partition"));
    }
    warn_foreign_extensions(&scope, dataset);
    warn_unsupported(
        &scope,
        dataset.as_object().unwrap(),
        OSSIE_UNSUPPORTED,
        "Power BI",
        DROPPED,
    );
    let key_columns = key_columns(dataset, &scope);
    let unique_columns = unique_columns(dataset, &scope);
    let column_index = dataset_column_index(dataset)?;
    let mut columns = Vec::new();
    for field in dataset
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if field.get("name").and_then(Value::as_str).is_none() {
            continue;
        }
        let mut column = convert_field(field, &scope, &column_index, name)?;
        let field_name = field.get("name").and_then(Value::as_str).unwrap();
        if key_columns.contains(field_name) {
            column
                .as_object_mut()
                .unwrap()
                .insert("isKey".into(), json!(true));
        } else if unique_columns.contains(field_name) {
            column
                .as_object_mut()
                .unwrap()
                .insert("isUnique".into(), json!(true));
        }
        columns.push(column);
    }
    let mut table = Map::new();
    table.insert("name".into(), json!(name));
    table.insert("columns".into(), Value::Array(columns));
    if let Some(description) = dataset.get("description") {
        table.insert("description".into(), description.clone());
    }
    if let Some(excluded) = stash.get("excludedColumns").and_then(Value::as_array) {
        let mut cols = table
            .get("columns")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for column in excluded.iter().rev() {
            cols.insert(0, column.clone());
        }
        table.insert("columns".into(), Value::Array(cols));
    }
    let mut generated_partition = None;
    if let Some(binding) = binding {
        stash.remove("refreshPolicy");
        partitions = Some(json!([snowflake_import_partition(name, binding)]));
    } else if partitions.is_none() {
        let generated = convert_partition(
            name,
            dataset
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or(name),
        );
        if generated.get("mode").and_then(Value::as_str) == Some("directLake") {
            generated_partition = Some(generated.clone());
        }
        partitions = Some(json!([generated]));
    }
    table.insert("partitions".into(), partitions.unwrap());
    for (key, value) in stash {
        if !TABLE_CONTROL_KEYS.contains(&key.as_str()) && key != "partitions" {
            table.entry(key).or_insert(value);
        }
    }
    apply_ai_context(&mut table, dataset.get("ai_context"));
    Ok((Value::Object(table), generated_partition))
}

fn convert_field(
    field: &Value,
    dataset_scope: &str,
    column_index: &HashMap<String, (String, String)>,
    _dataset_name: &str,
) -> Result<Value> {
    let name = field.get("name").and_then(Value::as_str).unwrap();
    let scope = format!("{dataset_scope} field '{name}'");
    let stash = read_stash(field)?;
    warn_foreign_extensions(&scope, field);
    warn_unsupported(
        &scope,
        field.as_object().unwrap(),
        OSSIE_UNSUPPORTED,
        "Power BI",
        DROPPED,
    );
    let mut column = Map::new();
    column.insert("name".into(), json!(name));
    let expressions = dialect_expressions(field.get("expression"))?;
    if let Some(source_column) = source_column(&expressions, name, &stash) {
        column.insert("sourceColumn".into(), json!(source_column));
    } else {
        let (dialect, expression) = preferred_expression(&expressions);
        column.insert("type".into(), json!("calculated"));
        if dialect != DIALECT_DAX {
            let (dax, reason) =
                sql_to_dax::translate_concatenation(&expression, &dialect, &|column_name| {
                    column_index.get(&column_name.to_lowercase()).cloned()
                });
            if let Some(dax) = dax {
                column.insert("expression".into(), json!(dax));
            } else {
                untranslatable(&scope, "calculated column", &dialect, reason.as_deref());
                column.insert("expression".into(), json!("BLANK()"));
            }
            set_annotation(&mut column, "OssieExpressionDialect", &dialect);
            set_annotation(&mut column, "OssieExpression", &expression);
        } else {
            column.insert("expression".into(), tmsl_text(&expression));
        }
    }
    if let Some(datatype) = column_datatype(field, &stash, &scope) {
        column.insert("dataType".into(), json!(datatype));
    }
    if let Some(description) = field.get("description") {
        column.insert("description".into(), description.clone());
    }
    let logical_type = field.get("datatype").and_then(Value::as_str);
    if !stash.contains_key("formatString")
        && logical_type != underlying_datetime_type(&Value::Object(stash.clone())).as_deref()
    {
        if logical_type == Some("Date") {
            column.insert("formatString".into(), json!(DATE_ONLY_FORMAT));
        } else if logical_type == Some("Time") {
            column.insert("formatString".into(), json!(TIME_ONLY_FORMAT));
        }
    }
    for (key, value) in &stash {
        if !COLUMN_CONTROL_KEYS.contains(&key.as_str()) {
            column.entry(key.clone()).or_insert(value.clone());
        }
    }
    apply_underlying_datetime_type(&mut column, logical_type);
    apply_extended_metadata(&mut column, field, true, &scope);
    apply_ai_context(&mut column, field.get("ai_context"));
    Ok(Value::Object(column))
}

fn source_column(
    expressions: &[(String, String)],
    name: &str,
    stash: &Map<String, Value>,
) -> Option<String> {
    if expressions.is_empty() {
        return Some(name.to_string());
    }
    let (dialect, expression) = preferred_expression(expressions);
    if dialect == DIALECT_DAX {
        return None;
    }
    if matches!(
        dialect.as_str(),
        DIALECT_ANSI | DIALECT_OSSIE_SQL | "SNOWFLAKE"
    ) {
        if let Some(stashed) = stash.get("sourceColumn").and_then(Value::as_str) {
            if !stashed.is_empty()
                && (stashed == expression || sql_identifier(stashed) == expression.trim())
            {
                return Some(stashed.to_string());
            }
        }
    }
    sql_identifier_name(&expression, &dialect)
}

fn preferred_expression(expressions: &[(String, String)]) -> (String, String) {
    if let Some((_, expr)) = expressions
        .iter()
        .find(|(dialect, _)| dialect == DIALECT_DAX)
    {
        return (DIALECT_DAX.into(), expr.clone());
    }
    if let Some((_, expr)) = expressions
        .iter()
        .find(|(dialect, _)| dialect == PORTABLE_SQL)
    {
        return (DIALECT_OSSIE_SQL.into(), expr.clone());
    }
    for dialect in [DIALECT_ANSI, DIALECT_OSSIE_SQL] {
        if let Some((_, expr)) = expressions.iter().find(|(name, _)| name == dialect) {
            return (dialect.into(), expr.clone());
        }
    }
    let mut readable: Vec<_> = expressions
        .iter()
        .filter(|(dialect, _)| sql_to_dax::readable_dialect(dialect))
        .cloned()
        .collect();
    readable.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(item) = readable.into_iter().next() {
        return item;
    }
    let mut all = expressions.to_vec();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all.into_iter()
        .next()
        .unwrap_or((String::new(), String::new()))
}

fn column_datatype(field: &Value, stash: &Map<String, Value>, scope: &str) -> Option<String> {
    let datatype = field.get("datatype").and_then(Value::as_str);
    if datatype == Some("Time")
        && underlying_datetime_type(&Value::Object(stash.clone())).as_deref() == Some("Time")
    {
        return ossie_to_tmsl_datatype("Time").map(str::to_string);
    }
    if let Some(stashed) = stash.get("dataType").and_then(Value::as_str) {
        if tmsl_to_ossie_datatype(stashed) == datatype {
            return Some(stashed.to_string());
        }
    }
    map_ossie_datatype(datatype, scope)
}

fn map_ossie_datatype(datatype: Option<&str>, scope: &str) -> Option<String> {
    let datatype = datatype?;
    if datatype == "Opaque" {
        warn(
            scope,
            "'Opaque' has no Power BI equivalent; data type left unspecified",
        );
        return None;
    }
    let tmsl = ossie_to_tmsl_datatype(datatype);
    if tmsl.is_none() {
        warn(
            scope,
            &format!("unrecognized Apache Ossie data type '{datatype}'; left unspecified"),
        );
        return None;
    }
    match datatype {
        "Time" => warn(
            scope,
            "Power BI has no time-only data type; stored as dateTime with a date part",
        ),
        "DateTimeTz" => warn(
            scope,
            "Power BI has no timezone-aware data type; the UTC offset is lost",
        ),
        "Decimal" => warn(
            scope,
            "Power BI 'Fixed Decimal Number' keeps only 4 decimal places (19 significant digits) and the Apache Ossie 'Decimal' leaves precision and scale unspecified; values with more decimal places are not kept",
        ),
        _ => {}
    }
    tmsl.map(str::to_string)
}

fn apply_dataset_metrics(
    tables: &mut [Value],
    datasets: &[Value],
    seen: &mut HashMap<String, String>,
    positions: &mut HashMap<(usize, String), usize>,
) -> Result<()> {
    for dataset in datasets {
        let metrics = dataset
            .get("metrics")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if metrics.is_empty() {
            continue;
        }
        apply_measures(
            tables,
            metrics,
            seen,
            dataset.get("name").and_then(Value::as_str),
            positions,
        )?;
    }
    Ok(())
}

fn restore_measure_order(tables: &mut [Value], positions: &HashMap<(usize, String), usize>) {
    for (table_index, table) in tables.iter_mut().enumerate() {
        let Some(measures) = table.get_mut("measures").and_then(Value::as_array_mut) else {
            continue;
        };
        let slots: Vec<usize> = measures
            .iter()
            .enumerate()
            .filter_map(|(slot, measure)| {
                let name = measure.get("name").and_then(Value::as_str)?;
                positions
                    .contains_key(&(table_index, name.to_string()))
                    .then_some(slot)
            })
            .collect();
        let mut ordered: Vec<Value> = slots.iter().map(|slot| measures[*slot].clone()).collect();
        ordered.sort_by_key(|measure| {
            let name = measure.get("name").and_then(Value::as_str).unwrap_or("");
            positions[&(table_index, name.to_string())]
        });
        for (slot, measure) in slots.into_iter().zip(ordered) {
            measures[slot] = measure;
        }
    }
}

fn apply_measures(
    tables: &mut [Value],
    metrics: Vec<Value>,
    seen: &mut HashMap<String, String>,
    home_table: Option<&str>,
    positions: &mut HashMap<(usize, String), usize>,
) -> Result<()> {
    for metric in metrics {
        if metric.get("name").and_then(Value::as_str).is_none() {
            continue;
        }
        let metric_name = metric.get("name").and_then(Value::as_str).unwrap();
        let scope = format!("metric '{metric_name}'");
        let stash = read_stash(&metric)?;
        let measure_name = stash
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(metric_name)
            .to_string();
        warn_foreign_extensions(&scope, &metric);
        warn_unsupported(
            &scope,
            metric.as_object().unwrap(),
            OSSIE_UNSUPPORTED,
            "Power BI",
            DROPPED,
        );
        let expressions = dialect_expressions(metric.get("expression"))?;
        if expressions.is_empty() {
            warn(&scope, "metric has no expression; skipped");
            continue;
        }
        let table_index = if let Some(home) = home_table {
            tables
                .iter()
                .position(|table| table.get("name").and_then(Value::as_str) == Some(home))
        } else if let Some(home) = stash.get("table").and_then(Value::as_str) {
            tables
                .iter()
                .position(|table| table.get("name").and_then(Value::as_str) == Some(home))
        } else {
            None
        };
        let table_index = if let Some(index) = table_index {
            index
        } else if let Some(home) = home_table {
            warn(
                &scope,
                &format!("home table '{home}' is missing; the measure was not exported"),
            );
            continue;
        } else {
            warn(
                &scope,
                &format!(
                    "no home table recorded; the measure is placed on '{}'",
                    tables[0].get("name").and_then(Value::as_str).unwrap_or("")
                ),
            );
            0
        };
        let exported_name = unique_measure_name(&measure_name, seen);
        if exported_name != measure_name {
            warn(
                &scope,
                &format!(
                    "measure name '{measure_name}' collides with {}; renamed to '{exported_name}'",
                    seen.get(&measure_name.to_lowercase())
                        .cloned()
                        .unwrap_or_default()
                ),
            );
        }
        let (dialect, expression) = preferred_expression(&expressions);
        let dax = if dialect == DIALECT_DAX {
            expression.clone()
        } else {
            let index = column_index(tables, home_table);
            let table_count = tables.len();
            let first_table = tables[0]
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let home = home_table.map(str::to_string);
            let (dax, reason) = sql_to_dax::translate(
                &expression,
                &dialect,
                &|name| index.get(&name.to_lowercase()).cloned(),
                &|| {
                    if let Some(home) = &home {
                        Some(home.clone())
                    } else if table_count == 1 {
                        Some(first_table.clone())
                    } else {
                        None
                    }
                },
            );
            if let Some(dax) = dax {
                dax
            } else {
                untranslatable(&scope, "measure", &dialect, reason.as_deref());
                "BLANK()".into()
            }
        };
        let mut measure = Map::new();
        measure.insert("name".into(), json!(exported_name));
        measure.insert("expression".into(), tmsl_text(&dax));
        if let Some(description) = metric.get("description") {
            measure.insert("description".into(), description.clone());
        }
        if metric.get("datatype").is_some() && !stash.contains_key("dataType") {
            warn(
                &scope,
                &format!(
                    "Power BI infers a measure's data type from its DAX expression, so datatype '{}' is not applied",
                    metric.get("datatype").and_then(Value::as_str).unwrap_or("")
                ),
            );
        }
        for (key, value) in &stash {
            if !MEASURE_CONTROL_KEYS.contains(&key.as_str()) {
                measure.entry(key.clone()).or_insert(value.clone());
            }
        }
        apply_extended_metadata(&mut measure, &metric, false, &scope);
        if dialect != DIALECT_DAX {
            set_annotation(&mut measure, "OssieExpressionDialect", &dialect);
            set_annotation(&mut measure, "OssieExpression", &expression);
        }
        apply_ai_context(&mut measure, metric.get("ai_context"));
        let table = tables[table_index].as_object_mut().unwrap();
        let measures = table
            .entry("measures")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap();
        measures.push(Value::Object(measure));
        if let Some(index) = stash.get("tableIndex").and_then(Value::as_u64) {
            positions.insert((table_index, exported_name.clone()), index as usize);
        }
        let origin = if let Some(home) = home_table {
            format!("dataset-scoped metric '{home}.{measure_name}'")
        } else {
            format!("metric '{measure_name}'")
        };
        seen.insert(exported_name.to_lowercase(), origin);
    }
    Ok(())
}

fn unique_measure_name(base: &str, seen: &HashMap<String, String>) -> String {
    let mut name = base.to_string();
    let mut n = 2;
    while seen.contains_key(&name.to_lowercase()) {
        name = format!("{base}_{n}");
        n += 1;
    }
    name
}

fn column_index(tables: &[Value], home_table: Option<&str>) -> HashMap<String, (String, String)> {
    let mut seen: HashMap<String, HashSet<(String, String)>> = HashMap::new();
    let mut home_aliases = HashMap::new();
    for table in tables {
        let table_name = table.get("name").and_then(Value::as_str).unwrap_or("");
        for column in table
            .get("columns")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let column_name = column.get("name").and_then(Value::as_str).unwrap_or("");
            let target = (table_name.to_string(), column_name.to_string());
            for key in [
                column.get("sourceColumn").and_then(Value::as_str),
                Some(column_name),
            ]
            .into_iter()
            .flatten()
            {
                seen.entry(key.to_lowercase())
                    .or_default()
                    .insert(target.clone());
                seen.entry(format!("{table_name}.{key}").to_lowercase())
                    .or_default()
                    .insert(target.clone());
                if home_table == Some(table_name) {
                    home_aliases.insert(key.to_lowercase(), target.clone());
                    home_aliases.insert(format!("source.{key}").to_lowercase(), target.clone());
                }
            }
        }
    }
    let mut index = HashMap::new();
    for (key, hits) in seen {
        if hits.len() == 1 {
            index.insert(key, hits.into_iter().next().unwrap());
        }
    }
    index.extend(home_aliases);
    index
}

fn convert_relationships(
    relationships: Vec<Value>,
    table_columns: &HashMap<String, HashSet<String>>,
) -> Result<Vec<Value>> {
    let mut converted = Vec::new();
    for relationship in relationships {
        let scope = format!(
            "relationship '{}'",
            relationship
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unnamed>")
        );
        let stash = read_stash(&relationship)?;
        warn_foreign_extensions(&scope, &relationship);
        warn_unsupported(
            &scope,
            relationship.as_object().unwrap(),
            OSSIE_UNSUPPORTED,
            "Power BI",
            DROPPED,
        );
        let from_columns = relationship
            .get("from_columns")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let to_columns = relationship
            .get("to_columns")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if from_columns.len() != 1 || to_columns.len() != 1 {
            warn(
                &scope,
                "Power BI relationships join a single column pair; composite relationships have no equivalent and are skipped",
            );
            continue;
        }
        let mut from_table = relationship
            .get("from")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut to_table = relationship
            .get("to")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut from_column = from_columns[0].as_str().unwrap_or("").to_string();
        let mut to_column = to_columns[0].as_str().unwrap_or("").to_string();
        if !endpoints_exist(
            &scope,
            table_columns,
            &from_table,
            &from_column,
            &to_table,
            &to_column,
        ) {
            continue;
        }
        let endpoints = vec![
            from_table.clone(),
            from_column.clone(),
            to_table.clone(),
            to_column.clone(),
        ];
        let metadata_is_current =
            relationship_metadata_is_current(&relationship, &stash, &endpoints);
        let mut unflipped = false;
        if metadata_is_current && stash.get("flipped").and_then(Value::as_bool) == Some(true) {
            std::mem::swap(&mut from_table, &mut to_table);
            std::mem::swap(&mut from_column, &mut to_column);
            unflipped = true;
        }
        let generated = format!(
            "{}_{}_to_{}_{}",
            endpoints[0], endpoints[1], endpoints[2], endpoints[3]
        );
        let name = match relationship.get("name").and_then(Value::as_str) {
            None => stash
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            Some(name) if name == generated => stash
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(name)
                .to_string(),
            Some(name) => name.to_string(),
        };
        let mut tmsl = Map::new();
        tmsl.insert("name".into(), json!(name));
        tmsl.insert("fromTable".into(), json!(from_table));
        tmsl.insert("fromColumn".into(), json!(from_column));
        tmsl.insert("toTable".into(), json!(to_table));
        tmsl.insert("toColumn".into(), json!(to_column));
        let mut portable_applied = false;
        if let Some(portable) = relationship.get("cardinality").and_then(Value::as_str) {
            let mapped = if unflipped {
                match portable {
                    "ManyToOne" => "OneToMany",
                    "OneToMany" => "ManyToOne",
                    other => other,
                }
            } else {
                portable
            };
            let pair = match mapped {
                "ManyToOne" => Some(("many", "one")),
                "OneToMany" => Some(("one", "many")),
                "OneToOne" => Some(("one", "one")),
                _ => None,
            };
            if let Some((from_c, to_c)) = pair {
                let stashed = (
                    stash
                        .get("fromCardinality")
                        .map(text)
                        .unwrap_or_else(|| "many".into())
                        .to_lowercase(),
                    stash
                        .get("toCardinality")
                        .map(text)
                        .unwrap_or_else(|| "one".into())
                        .to_lowercase(),
                );
                if !(metadata_is_current
                    && (stash.contains_key("fromCardinality")
                        || stash.contains_key("toCardinality"))
                    && stashed == (from_c.to_string(), to_c.to_string()))
                {
                    tmsl.insert("fromCardinality".into(), json!(from_c));
                    tmsl.insert("toCardinality".into(), json!(to_c));
                    portable_applied = true;
                }
            } else {
                warn(
                    &scope,
                    &format!(
                        "invalid Ossie cardinality '{portable}'; expected ManyToOne, OneToMany, or OneToOne"
                    ),
                );
            }
        }
        let guarded: &[&str] = if stash.contains_key("normalizedEndpoints") {
            &[
                "fromCardinality",
                "toCardinality",
                "crossFilteringBehavior",
                "isActive",
                "relyOnReferentialIntegrity",
            ]
        } else {
            &["fromCardinality", "toCardinality"]
        };
        for (key, value) in &stash {
            if portable_applied && matches!(key.as_str(), "fromCardinality" | "toCardinality") {
                continue;
            }
            if !RELATIONSHIP_CONTROL_KEYS.contains(&key.as_str())
                && (metadata_is_current || !guarded.contains(&key.as_str()))
            {
                tmsl.entry(key.clone()).or_insert(value.clone());
            }
        }
        if portable_applied
            && tmsl.get("fromCardinality").and_then(Value::as_str) == Some("one")
            && tmsl.get("toCardinality").and_then(Value::as_str) == Some("one")
        {
            tmsl.entry("crossFilteringBehavior")
                .or_insert(json!("bothDirections"));
        }
        apply_ai_context(&mut tmsl, relationship.get("ai_context"));
        converted.push(Value::Object(prune(tmsl)));
    }
    Ok(converted)
}

fn relationship_metadata_is_current(
    relationship: &Value,
    stash: &Map<String, Value>,
    endpoints: &[String],
) -> bool {
    if let Some(normalized) = stash.get("normalizedEndpoints").and_then(Value::as_array) {
        let values: Vec<String> = normalized
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        return values == endpoints;
    }
    relationship.get("name").and_then(Value::as_str)
        == Some(&format!(
            "{}_{}_to_{}_{}",
            endpoints[0], endpoints[1], endpoints[2], endpoints[3]
        ))
}

fn endpoints_exist(
    scope: &str,
    table_columns: &HashMap<String, HashSet<String>>,
    from_table: &str,
    from_column: &str,
    to_table: &str,
    to_column: &str,
) -> bool {
    for (table, column) in [(from_table, from_column), (to_table, to_column)] {
        let Some(columns) = table_columns.get(table) else {
            warn(
                scope,
                &format!("table '{table}' is not in the model; relationship skipped"),
            );
            return false;
        };
        if !columns.contains(column) {
            warn(
                scope,
                &format!("column '{table}'[{column}] is not in the model; relationship skipped"),
            );
            return false;
        }
    }
    true
}

fn restore_excluded_measures(tables: &mut [Value], excluded: Vec<Value>) {
    for item in excluded {
        let home = item.get("table").and_then(Value::as_str);
        let measure = item.get("measure").cloned();
        let (Some(home), Some(measure)) = (home, measure) else {
            continue;
        };
        if let Some(table) = tables
            .iter_mut()
            .find(|table| table.get("name").and_then(Value::as_str) == Some(home))
        {
            let measures = table
                .as_object_mut()
                .unwrap()
                .entry("measures")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .unwrap();
            measures.push(measure);
        }
    }
}

fn convert_partition(table_name: &str, source: &str) -> Value {
    let source = source.trim();
    if table_reference_parts(source).is_none() {
        warn(
            &format!("dataset '{table_name}'"),
            "Direct Lake cannot read a query source; using an import partition",
        );
        return json!({
            "name": table_name,
            "mode": "import",
            "source": {"type": "m", "expression": m_expression(source).lines().collect::<Vec<_>>()}
        });
    }
    let parts = table_reference_parts(source).unwrap();
    let mut partition_source = Map::new();
    partition_source.insert("type".into(), json!("entity"));
    partition_source.insert("entityName".into(), json!(parts.last().unwrap()));
    if parts.len() > 1 {
        partition_source.insert("schemaName".into(), json!(parts[parts.len() - 2]));
    }
    partition_source.insert("expressionSource".into(), json!("DatabaseQuery"));
    json!({
        "name": table_name,
        "mode": "directLake",
        "source": partition_source
    })
}

fn merge_direct_lake_expressions(
    preserved: Option<&Value>,
    source: Option<&Value>,
) -> Result<(Value, String)> {
    let mut expressions = preserved
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let existing = expressions.iter().find(|expression| {
        expression
            .get("name")
            .and_then(Value::as_str)
            .map(|name| name.eq_ignore_ascii_case("DatabaseQuery"))
            .unwrap_or(false)
    });
    if let Some(existing) = existing {
        if source.is_none() {
            let name = existing
                .get("name")
                .and_then(Value::as_str)
                .unwrap()
                .to_string();
            return Ok((Value::Array(expressions), name));
        }
    }
    let mut desired = direct_lake_expression(source);
    let used: HashSet<String> = expressions
        .iter()
        .filter_map(|expression| {
            expression
                .get("name")
                .and_then(Value::as_str)
                .map(|name| name.to_lowercase())
        })
        .collect();
    let mut name = "DatabaseQuery".to_string();
    let mut suffix = 1;
    while used.contains(&name.to_lowercase()) {
        name = format!("DatabaseQuery_{suffix}");
        suffix += 1;
    }
    desired
        .as_object_mut()
        .unwrap()
        .insert("name".into(), json!(name.clone()));
    expressions.push(desired);
    Ok((Value::Array(expressions), name))
}

fn direct_lake_expression(source: Option<&Value>) -> Value {
    let workspace = source
        .and_then(|value| value.get("workspaceId"))
        .and_then(Value::as_str)
        .unwrap_or("00000000-0000-0000-0000-000000000000");
    let item = source
        .and_then(|value| value.get("itemId"))
        .and_then(Value::as_str)
        .unwrap_or("00000000-0000-0000-0000-000000000000");
    if source
        .and_then(|value| value.get("workspaceId"))
        .and_then(Value::as_str)
        .is_none()
        || source
            .and_then(|value| value.get("itemId"))
            .and_then(Value::as_str)
            .is_none()
    {
        warn(
            "DatabaseQuery",
            "no workspaceId/itemId given; the Direct Lake source uses placeholder ids",
        );
    }
    let url = format!("https://onelake.dfs.fabric.microsoft.com/{workspace}/{item}");
    json!({
        "name": "DatabaseQuery",
        "kind": "m",
        "expression": [
            "let",
            format!("    Source = AzureStorage.DataLake({})", m_string(&url)),
            "in",
            "    Source"
        ]
    })
}

fn table_reference_parts(source: &str) -> Option<Vec<String>> {
    if Regex::new(r"(?i)^\s*(select|with)\b")
        .unwrap()
        .is_match(source)
    {
        return None;
    }
    let raw: Vec<String> = split_qualified_name(source)
        .into_iter()
        .map(|part| part.trim().to_string())
        .collect();
    if raw.is_empty() || raw.len() > 3 {
        return None;
    }
    let ident = Regex::new(r"^[A-Za-z_][A-Za-z0-9_$@#]*$").unwrap();
    let delimited = Regex::new(r#"^\[([^\]]+)\]$|^"([^"]+)"$|^`([^`]+)`$"#).unwrap();
    let mut parts = Vec::new();
    for part in raw {
        if delimited.captures(&part).is_none() && !ident.is_match(&part) {
            return None;
        }
        let unquoted = if let Some(caps) = delimited.captures(&part) {
            caps.iter()
                .skip(1)
                .flatten()
                .next()
                .unwrap()
                .as_str()
                .to_string()
        } else {
            part
        };
        if unquoted.is_empty() {
            return None;
        }
        parts.push(unquoted);
    }
    Some(parts)
}

fn split_qualified_name(source: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut closing = None;
    for ch in source.chars() {
        if let Some(close) = closing {
            current.push(ch);
            if ch == close {
                closing = None;
            }
        } else if matches!(ch, '"' | '`' | '[') {
            current.push(ch);
            closing = Some(if ch == '[' { ']' } else { ch });
        } else if ch == '.' {
            parts.push(current);
            current = String::new();
        } else {
            current.push(ch);
        }
    }
    parts.push(current);
    parts
}

fn m_expression(source: &str) -> String {
    if table_reference_parts(source).is_none() {
        let query = source.trim_end().trim_end_matches(';');
        return format!(
            "let\n    Source = Sql.Database({}, {}, [Query={}])\nin\n    Source",
            m_string("localhost"),
            m_string("database"),
            m_string(query)
        );
    }
    let mut parts = table_reference_parts(source).unwrap();
    while parts.len() < 3 {
        parts.insert(
            0,
            if parts.len() == 1 {
                "dbo".into()
            } else {
                "database".into()
            },
        );
    }
    format!(
        "let\n    Source = Sql.Database({}, {}),\n    Navigation = Source{{[Schema={}, Item={}]}}[Data]\nin\n    Navigation",
        m_string("localhost"),
        m_string(&parts[0]),
        m_string(&parts[1]),
        m_string(&parts[2])
    )
}

fn tmsl_text(value: &str) -> Value {
    if value.contains('\n') {
        json!(value.replace("\r\n", "\n").split('\n').collect::<Vec<_>>())
    } else {
        json!(value)
    }
}

fn m_string(value: &str) -> String {
    let escaped = value
        .replace("#(", "#(#)(")
        .replace('"', "\"\"")
        .replace('\r', "#(cr)")
        .replace('\n', "#(lf)")
        .replace('\t', "#(tab)");
    format!("\"{escaped}\"")
}

fn snowflake_import_partition(table_name: &str, binding: &Value) -> Value {
    let mut options = vec!["Implementation=\"2.0\"".to_string()];
    if let Some(role) = binding.get("role").and_then(Value::as_str) {
        options.push(format!("Role={}", m_string(role)));
    }
    let kind = binding
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("table");
    let mut chars = kind.chars();
    let kind = match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Table".into(),
    };
    json!({
        "name": table_name,
        "mode": "import",
        "source": {
            "type": "m",
            "expression": [
                "let",
                format!("    Source = Snowflake.Databases({}, {}, [{}]),", m_string(binding["server"].as_str().unwrap_or("")), m_string(binding["warehouse"].as_str().unwrap_or("")), options.join(", ")),
                format!("    Database = Source{{[Name={}, Kind=\"Database\"]}}[Data],", m_string(binding["database"].as_str().unwrap_or(""))),
                format!("    Schema = Database{{[Name={}, Kind=\"Schema\"]}}[Data],", m_string(binding["schema"].as_str().unwrap_or(""))),
                format!("    Navigation = Schema{{[Name={}, Kind=\"{}\"]}}[Data]", m_string(binding["table"].as_str().unwrap_or("")), kind),
                "in",
                "    Navigation"
            ]
        }
    })
}

fn key_columns(dataset: &Value, scope: &str) -> HashSet<String> {
    let primary = dataset
        .get("primary_key")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if primary.len() > 1 {
        let names: Vec<_> = primary.iter().filter_map(Value::as_str).collect();
        warn(
            scope,
            &format!(
                "Power BI has no composite key; primary key ({}) is not marked on the table",
                names.join(", ")
            ),
        );
        return HashSet::new();
    }
    primary
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn unique_columns(dataset: &Value, scope: &str) -> HashSet<String> {
    let mut columns = HashSet::new();
    for unique in dataset
        .get("unique_keys")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(items) = unique.as_array() else {
            continue;
        };
        if items.len() > 1 {
            let names: Vec<_> = items.iter().filter_map(Value::as_str).collect();
            warn(
                scope,
                &format!(
                    "Power BI has no composite unique constraint; unique key ({}) is not marked on the table",
                    names.join(", ")
                ),
            );
            continue;
        }
        columns.extend(items.iter().filter_map(Value::as_str).map(str::to_string));
    }
    columns
}

fn dataset_column_index(dataset: &Value) -> Result<HashMap<String, (String, String)>> {
    let mut seen: HashMap<String, HashSet<(String, String)>> = HashMap::new();
    let table = dataset.get("name").and_then(Value::as_str).unwrap_or("");
    for field in dataset
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = field.get("name").and_then(Value::as_str) else {
            continue;
        };
        let target = (table.to_string(), name.to_string());
        let mut aliases = HashSet::from([name.to_string()]);
        let expressions = dialect_expressions(field.get("expression"))?;
        if !expressions.is_empty() {
            let (dialect, expression) = preferred_expression(&expressions);
            if dialect != DIALECT_DAX {
                if let Some(candidate) = sql_identifier_name(&expression, &dialect) {
                    aliases.insert(candidate);
                }
            }
        }
        for alias in aliases {
            for key in [alias.clone(), format!("{table}.{alias}")] {
                seen.entry(key.to_lowercase())
                    .or_default()
                    .insert(target.clone());
            }
        }
    }
    Ok(seen
        .into_iter()
        .filter(|(_, matches)| matches.len() == 1)
        .map(|(key, matches)| (key, matches.into_iter().next().unwrap()))
        .collect())
}

fn apply_underlying_datetime_type(column: &mut Map<String, Value>, datatype: Option<&str>) {
    let original = underlying_datetime_type(&Value::Object(column.clone()));
    if datatype == Some("Time") || (datatype == Some("Date") && original.as_deref() == Some("Time"))
    {
        set_annotation(
            column,
            UNDERLYING_DATETIME_TYPE_ANNOTATION,
            datatype.unwrap(),
        );
    } else if original.is_some() && datatype.is_some() && original.as_deref() != datatype {
        if let Some(annotations) = column.get("annotations").and_then(Value::as_array) {
            let remaining: Vec<Value> = annotations
                .iter()
                .filter(|entry| {
                    entry.get("name").and_then(Value::as_str)
                        != Some(UNDERLYING_DATETIME_TYPE_ANNOTATION)
                })
                .cloned()
                .collect();
            if remaining.is_empty() {
                column.remove("annotations");
            } else {
                column.insert("annotations".into(), Value::Array(remaining));
            }
        }
    }
    if matches!(datatype, Some("DateTime" | "DateTimeTz"))
        && underlying_datetime_type(&Value::Object(column.clone())).is_none()
        && is_date_only_format(column.get("formatString"))
    {
        column.remove("formatString");
    }
}

fn apply_ai_context(target: &mut Map<String, Value>, ai_context: Option<&Value>) {
    let Some(ai_context) = ai_context else {
        return;
    };
    let value = if let Some(text) = ai_context.as_str() {
        text.to_string()
    } else {
        serde_json::to_string(ai_context).unwrap_or_default()
    };
    set_annotation(target, "OssieAIContext", &value);
}

fn warn_foreign_extensions(scope: &str, obj: &Value) {
    let mut vendors = Vec::new();
    for ext in obj
        .get("nonportable_extensions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(vendor) = ext.get("vendor_name").and_then(Value::as_str) {
            if vendor != VENDOR && !vendors.iter().any(|item| item == vendor) {
                vendors.push(vendor.to_string());
            }
        }
    }
    for vendor in vendors {
        warn(
            scope,
            &format!(
                "foreign nonportable_extensions for vendor '{vendor}' have no Power BI equivalent and are dropped"
            ),
        );
    }
}

fn untranslatable(scope: &str, kind: &str, dialect: &str, reason: Option<&str>) {
    let detail = reason
        .map(|reason| format!(" ({reason})"))
        .unwrap_or_default();
    warn(
        scope,
        &format!(
            "a '{dialect}' expression could not be translated to DAX{detail}, and Power BI evaluates a measure or calculated column only as DAX; the {kind} uses BLANK() and preserves the original dialect and expression as annotations. Supply a 'DAX' expression to convert it."
        ),
    );
}

pub fn bim_to_json(bim: &Value) -> String {
    serde_json::to_string_pretty(bim).unwrap() + "\n"
}
