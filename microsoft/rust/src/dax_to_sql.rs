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

use std::collections::HashMap;

use crate::common::sql_identifier;
use crate::dax_parser::{parse_dax, Node};

const COUNTROWS_REASON: &str = "COUNTROWS becomes COUNT(*), which reads no dataset: a model-scoped metric whose aggregate reads no dataset has no defined grain in the spec (COUNTA over a key column is the portable form)";
const FIXED_DECIMAL_REASON: &str = "the column is declared as a fixed decimal and its expression is not known to be one: DAX converts the value to the declared type, which is not translated";

#[derive(Clone)]
pub struct RowColumn {
    pub source: Option<String>,
    pub dax: Option<String>,
    pub kind: Option<String>,
    pub nullable: bool,
    pub number: Option<String>,
}

pub type FieldResolver = dyn Fn(&str, &str) -> Option<(String, String, Option<String>)>;

pub fn translate_measure(
    dax: &str,
    resolve: &FieldResolver,
    _measures: Option<&HashMap<String, String>>,
) -> (Option<String>, Option<String>) {
    let node = match parse_dax(dax) {
        Ok(node) => node,
        Err(err) => return (None, Some(err.0)),
    };
    match translate_measure_node(&node, resolve) {
        Ok(sql) => (Some(sql), None),
        Err(reason) => (None, Some(reason)),
    }
}

pub fn translate_column(
    dax: &str,
    table: &str,
    columns: &HashMap<String, RowColumn>,
    declared_kind: Option<&str>,
    declared_number: Option<&str>,
) -> (Option<String>, Option<String>) {
    let node = match parse_dax(dax) {
        Ok(node) => node,
        Err(err) => return (None, Some(err.0)),
    };
    match translate_column_node(&node, table, columns) {
        Ok((sql, number)) => {
            if declared_number == Some("fixed decimal")
                && number.as_deref() != Some("fixed decimal")
                && number.as_deref() != Some("whole number")
            {
                return (None, Some(FIXED_DECIMAL_REASON.into()));
            }
            if declared_number == Some("whole number") && number.as_deref() != Some("whole number")
            {
                return (
                    None,
                    Some("the column is declared as a whole number and its expression is not known to be one: DAX converts the value to the declared type, which is not translated".into()),
                );
            }
            let _ = declared_kind;
            (Some(sql), None)
        }
        Err(reason) => (None, Some(reason)),
    }
}

fn translate_measure_node(node: &Node, resolve: &FieldResolver) -> Result<String, String> {
    match node {
        Node::Call { name, args } => translate_measure_call(name, args, resolve),
        Node::Binary { op, left, right } if matches!(op.as_str(), "+" | "-" | "*" | "/") => {
            let left = translate_measure_node(left, resolve)?;
            let right = translate_measure_node(right, resolve)?;
            Ok(format!("({left} {op} {right})"))
        }
        _ => Err(refusal(node)),
    }
}

fn translate_measure_call(
    name: &str,
    args: &[Node],
    resolve: &FieldResolver,
) -> Result<String, String> {
    if name == "COUNTROWS" {
        return Err(COUNTROWS_REASON.into());
    }
    let sql_fn = match name {
        "SUM" => "SUM",
        "AVERAGE" => "AVG",
        "MIN" => "MIN",
        "MAX" => "MAX",
        "COUNTA" => "COUNT",
        "COUNT" => "COUNT",
        "DISTINCTCOUNTNOBLANK" => return distinct_noblank(args, resolve),
        "DISTINCTCOUNT" => return distinct_count(args, resolve),
        _ => return Err(format!("{name} is not translated")),
    };
    let (table, column, datatype) = column_arg(args, resolve)?;
    if name == "COUNT" && datatype.as_deref() == Some("Boolean") {
        return Err("DAX COUNT documents TRUE/FALSE columns as unsupported".into());
    }
    Ok(format!("{sql_fn}({})", qualified(&table, &column)))
}

fn distinct_noblank(args: &[Node], resolve: &FieldResolver) -> Result<String, String> {
    let (table, column, _) = column_arg(args, resolve)?;
    Ok(format!("COUNT(DISTINCT {})", qualified(&table, &column)))
}

fn distinct_count(args: &[Node], resolve: &FieldResolver) -> Result<String, String> {
    let (table, column, _) = column_arg(args, resolve)?;
    let col = qualified(&table, &column);
    Ok(format!(
        "(COUNT(DISTINCT {col}) + MAX(CASE WHEN {col} IS NULL THEN 1 ELSE 0 END))"
    ))
}

fn column_arg(
    args: &[Node],
    resolve: &FieldResolver,
) -> Result<(String, String, Option<String>), String> {
    if args.len() != 1 {
        return Err("only a single column argument is translated".into());
    }
    match &args[0] {
        Node::Column { table, column } => resolve(table, column).ok_or_else(|| {
            format!("column '{table}'[{column}] does not resolve to exactly one dataset field")
        }),
        _ => Err("only an aggregate over a single column reference is translated".into()),
    }
}

fn translate_column_node(
    node: &Node,
    table: &str,
    columns: &HashMap<String, RowColumn>,
) -> Result<(String, Option<String>), String> {
    match node {
        Node::Number(text) => {
            let number = if text.contains('.') {
                None
            } else {
                Some("whole number".into())
            };
            Ok((text.clone(), number))
        }
        Node::Column {
            table: ref_table,
            column,
        } => {
            if ref_table != table {
                return Err("a column of another table is not translated".into());
            }
            column_sql(column, table, columns)
        }
        Node::Bracket(column) => column_sql(column, table, columns),
        Node::Binary { op, left, right } if matches!(op.as_str(), "+" | "-" | "*") => {
            let (left_sql, left_num) = translate_column_node(left, table, columns)?;
            let (right_sql, right_num) = translate_column_node(right, table, columns)?;
            let number = match (left_num.as_deref(), right_num.as_deref(), op.as_str()) {
                (Some("whole number"), Some("whole number"), _) => Some("whole number".into()),
                (Some("fixed decimal"), Some("whole number"), "*")
                | (Some("whole number"), Some("fixed decimal"), "*") => {
                    Some("fixed decimal".into())
                }
                (Some("fixed decimal"), Some("whole number"), "+" | "-")
                | (Some("whole number"), Some("fixed decimal"), "+" | "-")
                | (Some("fixed decimal"), Some("fixed decimal"), "+" | "-") => {
                    Some("fixed decimal".into())
                }
                _ => None,
            };
            Ok((format!("({left_sql} {op} {right_sql})"), number))
        }
        _ => Err(refusal(node)),
    }
}

fn column_sql(
    column: &str,
    table: &str,
    columns: &HashMap<String, RowColumn>,
) -> Result<(String, Option<String>), String> {
    let Some(info) = columns.get(column) else {
        return Err(format!("column '{column}' is not in table '{table}'"));
    };
    if let Some(dax) = &info.dax {
        return translate_column_node(&parse_dax(dax).map_err(|err| err.0)?, table, columns);
    }
    let source = info.source.clone().unwrap_or_else(|| column.to_string());
    Ok((sql_identifier(&source), info.number.clone()))
}

fn qualified(table: &str, column: &str) -> String {
    format!("{}.{}", sql_identifier(table), sql_identifier(column))
}

fn refusal(node: &Node) -> String {
    match node {
        Node::Call { name, .. } => format!("{name} is not translated"),
        _ => "the expression is not translated".into(),
    }
}
