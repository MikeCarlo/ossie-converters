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

pub fn quote_table(name: &str) -> String {
    format!("'{}'", name.replace('\'', "''"))
}

pub fn quote_column(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

pub fn quote_string(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

pub fn readable_dialect(dialect: &str) -> bool {
    matches!(
        dialect,
        "ANSI_SQL" | "OSSIE_SQL_2026" | "SNOWFLAKE" | "DATABRICKS" | "BIGQUERY"
    )
}

pub fn translate(
    expression: &str,
    dialect: &str,
    resolve_column: &dyn Fn(&str) -> Option<(String, String)>,
    resolve_table: &dyn Fn() -> Option<String>,
) -> (Option<String>, Option<String>) {
    if !readable_dialect(dialect) {
        return (
            None,
            Some(format!(
                "'{dialect}' is not a SQL dialect this converter can parse"
            )),
        );
    }
    let sql = expression.trim();
    if let Some(dax) = translate_concat(sql, resolve_column) {
        return (Some(dax), None);
    }
    if let Some((left, right)) = split_div(sql) {
        let (num, reason) = translate_aggregate(left, resolve_column, resolve_table);
        if num.is_none() {
            return (None, reason);
        }
        let denom_sql = strip_nullif_zero(right).unwrap_or(right);
        let (den, reason) = translate_aggregate(denom_sql, resolve_column, resolve_table);
        if den.is_none() {
            return (None, reason);
        }
        return (
            Some(format!("DIVIDE({}, {})", num.unwrap(), den.unwrap())),
            None,
        );
    }
    translate_aggregate(sql, resolve_column, resolve_table)
}

pub fn translate_concatenation(
    expression: &str,
    dialect: &str,
    resolve_column: &dyn Fn(&str) -> Option<(String, String)>,
) -> (Option<String>, Option<String>) {
    if !readable_dialect(dialect) {
        return (
            None,
            Some(format!(
                "'{dialect}' is not a SQL dialect this converter can parse"
            )),
        );
    }
    match translate_concat(expression.trim(), resolve_column) {
        Some(dax) => (Some(dax), None),
        None => (
            None,
            Some("only string concatenation is translated for a calculated column".into()),
        ),
    }
}

fn translate_concat(
    sql: &str,
    resolve_column: &dyn Fn(&str) -> Option<(String, String)>,
) -> Option<String> {
    if !sql.contains("||") {
        return None;
    }
    let mut parts = Vec::new();
    for part in sql.split("||") {
        let part = part.trim();
        if (part.starts_with('\'') && part.ends_with('\''))
            || (part.starts_with('"') && part.ends_with('"'))
        {
            parts.push(quote_string(&part[1..part.len() - 1].replace("''", "'")));
            continue;
        }
        let (table, column) = resolve_column(part)?;
        parts.push(format!("{}{}", quote_table(&table), quote_column(&column)));
    }
    Some(parts.join(" & "))
}

fn split_div(sql: &str) -> Option<(&str, &str)> {
    let mut depth: i32 = 0;
    for (index, ch) in sql.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            '/' if depth == 0 => return Some((sql[..index].trim(), sql[index + 1..].trim())),
            _ => {}
        }
    }
    None
}

fn strip_nullif_zero(sql: &str) -> Option<&str> {
    let re = Regex::new(r"(?i)^NULLIF\s*\((.*),\s*0\s*\)$").unwrap();
    re.captures(sql)
        .map(|caps| caps.get(1).unwrap().as_str().trim())
}

fn translate_aggregate(
    sql: &str,
    resolve_column: &dyn Fn(&str) -> Option<(String, String)>,
    resolve_table: &dyn Fn() -> Option<String>,
) -> (Option<String>, Option<String>) {
    let re = Regex::new(
        r"(?i)^(SUM|MIN|MAX|COUNT|AVG|AVERAGE|MEDIAN|STDDEV|STDDEV_SAMP|STDDEV_POP|VARIANCE|VAR_SAMP|VAR_POP)\s*\(\s*(DISTINCT\s+)?(\*|.*?)\s*\)$",
    )
    .unwrap();
    let Some(caps) = re.captures(sql) else {
        return (
            None,
            Some("only a single aggregate over one column translates unambiguously to DAX".into()),
        );
    };
    let func = caps.get(1).unwrap().as_str().to_uppercase();
    let distinct = caps.get(2).is_some();
    let arg = caps.get(3).unwrap().as_str().trim();
    if func == "COUNT" && arg == "*" {
        if distinct {
            return (
                None,
                Some("'COUNT(DISTINCT *)' has no DAX equivalent".into()),
            );
        }
        let Some(table) = resolve_table() else {
            return (
                None,
                Some("'COUNT(*)' needs exactly one dataset to count rows of".into()),
            );
        };
        return (Some(format!("COUNTROWS({})", quote_table(&table))), None);
    }
    if arg == "*" {
        return (
            None,
            Some("only an aggregate over a single column reference is translated".into()),
        );
    }
    let Some((table, column)) = resolve_column(arg) else {
        return (
            None,
            Some(format!(
                "column '{arg}' does not resolve to exactly one dataset field"
            )),
        );
    };
    let dax_fn = match (func.as_str(), distinct) {
        ("COUNT", true) => "DISTINCTCOUNTNOBLANK",
        ("COUNT", false) => "COUNTA",
        (_, true) => {
            return (
                None,
                Some(format!("'DISTINCT' inside '{func}' has no DAX equivalent")),
            )
        }
        ("SUM", false) => "SUM",
        ("MIN", false) => "MIN",
        ("MAX", false) => "MAX",
        ("AVG" | "AVERAGE", false) => "AVERAGE",
        ("MEDIAN", false) => "MEDIAN",
        ("STDDEV" | "STDDEV_SAMP", false) => "STDEV.S",
        ("STDDEV_POP", false) => "STDEV.P",
        ("VARIANCE" | "VAR_SAMP", false) => "VAR.S",
        ("VAR_POP", false) => "VAR.P",
        _ => {
            return (
                None,
                Some("only supported aggregate expressions can be used in a metric".into()),
            )
        }
    };
    (
        Some(format!(
            "{dax_fn}({}{})",
            quote_table(&table),
            quote_column(&column)
        )),
        None,
    )
}
