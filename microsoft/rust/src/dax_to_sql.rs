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

use std::collections::{HashMap, HashSet};

use crate::common::sql_identifier;
use crate::dax_parser::{parse_dax, Node};

const COUNTROWS_REASON: &str = "COUNTROWS becomes COUNT(*), which reads no dataset: a model-scoped metric whose aggregate reads no dataset has no defined grain in the spec (COUNTA over a key column is the portable form)";
const FIXED_DECIMAL_REASON: &str = "the column is declared as a fixed decimal and its expression is not known to be one: DAX converts the value to the declared type, which is not translated";
const NO_HOME_FIELD: &str = "the measure aggregates no field of its table, so it is not an aggregate over the dataset (a constant or a row-level expression stays a model-level metric)";

const ATOM: u8 = 5;
const MUL: u8 = 4;
const ADD: u8 = 3;
const CMP: u8 = 2;

#[derive(Clone)]
pub struct RowColumn {
    pub source: Option<String>,
    pub dax: Option<String>,
    pub kind: Option<String>,
    pub nullable: bool,
    pub number: Option<String>,
}

pub type FieldResolver = dyn Fn(&str, &str) -> Option<(String, String, Option<String>)>;

#[derive(Clone)]
struct Sql {
    text: String,
    precedence: u8,
    nullable: bool,
    kind: &'static str,
    number: Option<String>,
}

pub fn translate_measure(
    dax: &str,
    resolve: &FieldResolver,
    _measures: Option<&HashMap<String, String>>,
    dataset: Option<&str>,
) -> (Option<String>, Option<String>) {
    let node = match parse_dax(dax) {
        Ok(node) => node,
        Err(err) => return (None, Some(err.0)),
    };
    let mut translator = Translator {
        resolve: Some(resolve),
        home_dataset: dataset.map(str::to_string),
        home_fields: HashSet::new(),
        filters: Vec::new(),
        row_table: None,
        row_columns: None,
        iter_table: None,
        reads: 0,
        count_home_fields: true,
    };
    match translator.translate(&node) {
        Ok(sql) => {
            if dataset.is_some() && translator.home_fields.is_empty() {
                (None, Some(NO_HOME_FIELD.into()))
            } else {
                (Some(sql.text), None)
            }
        }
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
    let mut translator = Translator {
        resolve: None,
        home_dataset: None,
        home_fields: HashSet::new(),
        filters: Vec::new(),
        row_table: Some(table.to_string()),
        row_columns: Some(columns),
        iter_table: None,
        reads: 0,
        count_home_fields: false,
    };
    match translator.translate(&node) {
        Ok(sql) => {
            if declared_number == Some("fixed decimal")
                && sql.number.as_deref() != Some("fixed decimal")
                && sql.number.as_deref() != Some("whole number")
            {
                return (None, Some(FIXED_DECIMAL_REASON.into()));
            }
            if declared_number == Some("whole number")
                && sql.number.as_deref() != Some("whole number")
            {
                return (
                    None,
                    Some("the column is declared as a whole number and its expression is not known to be one: DAX converts the value to the declared type, which is not translated".into()),
                );
            }
            let _ = declared_kind;
            (Some(sql.text), None)
        }
        Err(reason) => (None, Some(reason)),
    }
}

struct Translator<'a> {
    resolve: Option<&'a FieldResolver>,
    home_dataset: Option<String>,
    home_fields: HashSet<String>,
    filters: Vec<(String, Sql)>,
    row_table: Option<String>,
    row_columns: Option<&'a HashMap<String, RowColumn>>,
    iter_table: Option<String>,
    reads: usize,
    count_home_fields: bool,
}

impl<'a> Translator<'a> {
    fn translate(&mut self, node: &Node) -> Result<Sql, String> {
        match node {
            Node::Number(text) => Ok(Sql {
                text: text.clone(),
                precedence: ATOM,
                nullable: false,
                kind: "number",
                number: Some(if text.contains('.') {
                    "fixed decimal".into()
                } else {
                    "whole number".into()
                }),
            }),
            Node::String(value) => Ok(Sql {
                text: format!("'{}'", value.replace('\'', "''")),
                precedence: ATOM,
                nullable: false,
                kind: "text",
                number: None,
            }),
            Node::Call { name, args } => self.call(name, args),
            Node::Binary { op, left, right } => self.binary(op, left, right),
            Node::Unary { op, operand } if op == "NOT" => {
                let fragment = self.translate(operand)?;
                let boolean = never_blank(&fragment)?;
                Ok(Sql {
                    text: format!("NOT {}", wrap(&boolean, CMP, false)),
                    precedence: CMP,
                    nullable: false,
                    kind: "boolean",
                    number: None,
                })
            }
            Node::Column { table, column } if self.iter_table.is_some() => {
                self.iter_column(table, column)
            }
            Node::Column { table, column } if self.row_table.is_some() => {
                if self.row_table.as_deref() != Some(table.as_str()) {
                    return Err("a column of another table is not translated".into());
                }
                self.row_column(column)
            }
            Node::Column { table, column } => Err(format!(
                "a bare column reference ('{table}'[{column}]) is not a measure; only aggregates over columns are translated"
            )),
            Node::Bracket(column) if self.row_table.is_some() => self.row_column(column),
            Node::Name(name) if matches!(name.to_ascii_uppercase().as_str(), "TRUE" | "FALSE") => {
                Ok(boolean_literal(&name.to_ascii_uppercase()))
            }
            _ => Err(refusal(node)),
        }
    }

    fn call(&mut self, name: &str, args: &[Node]) -> Result<Sql, String> {
        match name {
            "TRUE" | "FALSE" if args.is_empty() => Ok(boolean_literal(name)),
            "BLANK" if args.is_empty() => Ok(Sql {
                text: "NULL".into(),
                precedence: ATOM,
                nullable: true,
                kind: "blank",
                number: None,
            }),
            "COUNTROWS" => Err(COUNTROWS_REASON.into()),
            "SUM"
            | "AVERAGE"
            | "MIN"
            | "MAX"
            | "COUNTA"
            | "COUNT"
            | "DISTINCTCOUNT"
            | "DISTINCTCOUNTNOBLANK" => self.aggregate(name, args),
            "AVERAGEA" | "MINA" | "MAXA" => self.coerced_aggregate(name, args),
            "CALCULATE" => self.calculate(args),
            "EVEN" => self.even(args),
            "ROUNDUP" => self.roundup(args),
            "COALESCE" => self.coalesce(args),
            _ => Err(format!("{name} is not translated")),
        }
    }

    fn aggregate(&mut self, name: &str, args: &[Node]) -> Result<Sql, String> {
        let (table, field, datatype) = self.column_arg(args)?;
        if name == "COUNT" && datatype.as_deref() == Some("Boolean") {
            return Err("DAX COUNT documents TRUE/FALSE columns as unsupported".into());
        }
        let sql_fn = match name {
            "SUM" => "SUM",
            "AVERAGE" => "AVG",
            "MIN" => "MIN",
            "MAX" => "MAX",
            "COUNTA" | "COUNT" => "COUNT",
            "DISTINCTCOUNTNOBLANK" => {
                let text = self.filtered(&format!("COUNT(DISTINCT {field})"), &table, name)?;
                return Ok(number_sql(
                    text,
                    true,
                    aggregate_number(name, datatype.as_deref()),
                ));
            }
            "DISTINCTCOUNT" => {
                let text = format!(
                    "(COUNT(DISTINCT {field}) + MAX(CASE WHEN {field} IS NULL THEN 1 ELSE 0 END))"
                );
                let text = self.filtered(&text, &table, name)?;
                return Ok(number_sql(text, true, None));
            }
            _ => unreachable!(),
        };
        let text = self.filtered(&format!("{sql_fn}({field})"), &table, name)?;
        Ok(number_sql(
            text,
            true,
            aggregate_number(name, datatype.as_deref()),
        ))
    }

    fn coerced_aggregate(&mut self, name: &str, args: &[Node]) -> Result<Sql, String> {
        if args.len() != 1 {
            return Err(format!(
                "{name} is translated only over one fully qualified column (Table[Column])"
            ));
        }
        let (table, field, datatype) = self.column_arg(args)?;
        let kind = column_kind(datatype.as_deref());
        let template = match (name, kind) {
            ("AVERAGEA", "number") => format!("AVG({field})"),
            ("AVERAGEA", "boolean") => {
                format!("AVG(CASE WHEN {field} THEN 1 WHEN NOT {field} THEN 0 END)")
            }
            ("MINA", "number") => format!("MIN({field})"),
            ("MINA", "boolean") => {
                format!("MIN(CASE WHEN {field} IS NULL THEN NULL WHEN {field} THEN 1 ELSE 0 END)")
            }
            ("MAXA", "number") => format!("MAX({field})"),
            ("MAXA", "boolean") => {
                format!("MAX(CASE WHEN {field} IS NULL THEN NULL WHEN {field} THEN 1 ELSE 0 END)")
            }
            (_, "text") => {
                return Err(format!("{name} over a text column is not translated"));
            }
            _ => {
                return Err(format!(
                    "{name} is translated only over a numeric or TRUE/FALSE column"
                ));
            }
        };
        let text = self.filtered(&template, &table, name)?;
        Ok(number_sql(text, true, None))
    }

    fn calculate(&mut self, args: &[Node]) -> Result<Sql, String> {
        if args.is_empty() {
            return Err("CALCULATE takes an expression to evaluate".into());
        }
        let mut added = Vec::new();
        for arg in &args[1..] {
            added.push(self.filter_argument(arg)?);
        }
        let saved = self.filters.clone();
        self.filters.extend(added);
        let result = self.translate(&args[0]);
        self.filters = saved;
        result.map_err(|reason| {
            if reason.contains("CALCULATE") {
                reason
            } else {
                format!("the expression in CALCULATE is not translated: {reason}")
            }
        })
    }

    fn filter_argument(&mut self, arg: &Node) -> Result<(String, Sql), String> {
        match arg {
            Node::Call { name, args } if name == "KEEPFILTERS" => {
                if args.len() != 1 {
                    return Err("KEEPFILTERS takes one filter".into());
                }
                if let Node::Call { name, args } = &args[0] {
                    if name == "FILTER" {
                        return self.filter_table(args);
                    }
                }
                let table = single_table(&args[0])?;
                self.filter_condition(&table, &args[0], "KEEPFILTERS")
            }
            Node::Call { name, args } if name == "FILTER" => self.filter_table(args),
            _ => Err(
                "this CALCULATE filter argument reads no column; only a condition on one table's columns, given as FILTER(table, condition) or KEEPFILTERS(condition), is translated".into(),
            ),
        }
    }

    fn filter_table(&mut self, args: &[Node]) -> Result<(String, Sql), String> {
        if args.len() != 2 {
            return Err("FILTER takes a table and a condition".into());
        }
        let table = match &args[0] {
            Node::Table(name) | Node::Name(name) => name.clone(),
            _ => {
                return Err(
                    "FILTER is translated only over a table named directly; a table expression (ALL, VALUES, ...) is a later tier".into(),
                )
            }
        };
        self.filter_condition(&table, &args[1], "FILTER")
    }

    fn filter_condition(
        &mut self,
        table: &str,
        node: &Node,
        function: &str,
    ) -> Result<(String, Sql), String> {
        let mut inner = Translator {
            resolve: self.resolve,
            home_dataset: self.home_dataset.clone(),
            home_fields: HashSet::new(),
            filters: Vec::new(),
            row_table: None,
            row_columns: None,
            iter_table: Some(table.to_string()),
            reads: 0,
            count_home_fields: false,
        };
        let fragment = inner.translate(node)?;
        let condition = condition_sql(&fragment)?;
        if inner.reads == 0 {
            return Err(format!(
                "the {function} condition reads no column of '{table}'"
            ));
        }
        Ok((table.to_string(), condition))
    }

    fn filtered(&self, text: &str, table: &str, function: &str) -> Result<String, String> {
        if self.filters.is_empty() {
            return Ok(text.to_string());
        }
        for (filter_table, _) in &self.filters {
            if !filter_table.eq_ignore_ascii_case(table) {
                return Err(format!(
                    "the filter is on '{filter_table}' but {function} reads '{table}': applying it would follow relationships between tables, a later tier"
                ));
            }
        }
        let where_sql = self
            .filters
            .iter()
            .map(|(_, condition)| wrap(condition, 1, false))
            .collect::<Vec<_>>()
            .join(" AND ");
        Ok(format!("({text} FILTER (WHERE {where_sql}))"))
    }

    fn even(&mut self, args: &[Node]) -> Result<Sql, String> {
        if args.len() != 1 {
            return Err("EVEN takes 1 argument(s)".into());
        }
        let arg = self.number(&args[0])?;
        let n = arg.text;
        Ok(Sql {
            text: format!("2 * SIGN({n}) * CEIL(CAST(ABS({n}) AS DOUBLE) / 2)"),
            precedence: MUL,
            nullable: arg.nullable,
            kind: "number",
            number: None,
        })
    }

    fn roundup(&mut self, args: &[Node]) -> Result<Sql, String> {
        if args.len() != 2 {
            return Err("ROUNDUP takes 2 argument(s)".into());
        }
        let digits = match &args[1] {
            Node::Number(text) if text.chars().all(|ch| ch.is_ascii_digit()) => {
                text.parse::<u32>().unwrap_or(99)
            }
            _ => 99,
        };
        if digits > 4 {
            return Err(
                "ROUNDUP is translated only with an integer literal number of decimal places from 0 to 4 (a fixed decimal has four)".into(),
            );
        }
        let value = self.number(&args[0])?;
        if value.nullable {
            return Err(
                "ROUNDUP of a value that may be BLANK: its BLANK behaviour is not documented (wrap the argument in COALESCE(x, 0) to translate it)".into(),
            );
        }
        if value.number.as_deref() != Some("fixed decimal") {
            return Err(
                "ROUNDUP is translated only for a fixed decimal (a decimal column, or an expression typed as one): the reference does not settle how a double is rounded (x * 100 in binary floating point gives 110.00000000000001 for 1.1)".into(),
            );
        }
        let condition = wrap(&value, CMP, false);
        let negated = wrap(&value, ADD, true);
        let text = if digits == 0 {
            format!(
                "CASE WHEN {condition} < 0 THEN -CEIL(0 - {negated}) ELSE CEIL({}) END",
                value.text
            )
        } else {
            let scale = 10u32.pow(digits);
            let multiplied = wrap(&value, MUL, false);
            format!(
                "(CASE WHEN {condition} < 0 THEN -CEIL((0 - {negated}) * {scale}) ELSE CEIL({multiplied} * {scale}) END) / {scale}"
            )
        };
        Ok(Sql {
            text,
            precedence: ATOM,
            nullable: false,
            kind: "number",
            number: None,
        })
    }

    fn coalesce(&mut self, args: &[Node]) -> Result<Sql, String> {
        if args.len() != 2 {
            return Err("COALESCE takes 2 arguments".into());
        }
        let left = self.translate(&args[0])?;
        let right = self.translate(&args[1])?;
        Ok(Sql {
            text: format!("COALESCE({}, {})", left.text, right.text),
            precedence: ATOM,
            nullable: left.nullable && right.nullable,
            kind: left.kind,
            number: left.number.or(right.number),
        })
    }

    fn binary(&mut self, op: &str, left: &Node, right: &Node) -> Result<Sql, String> {
        if matches!(op, "+" | "-") {
            let left = self.number(left)?;
            let right = self.number(right)?;
            let left_text = blank_as_zero(&left, false);
            let right_text = blank_as_zero(&right, true);
            let text = format!("{left_text} {op} {right_text}");
            if left.nullable && right.nullable {
                return Ok(Sql {
                    text: format!(
                        "CASE WHEN {} IS NULL AND {} IS NULL THEN NULL ELSE {text} END",
                        left.text, right.text
                    ),
                    precedence: ATOM,
                    nullable: true,
                    kind: "number",
                    number: None,
                });
            }
            return Ok(Sql {
                text,
                precedence: ADD,
                nullable: false,
                kind: "number",
                number: None,
            });
        }
        if matches!(op, "*" | "/") {
            let left = self.number(left)?;
            let right = self.translate(right)?;
            return Ok(Sql {
                text: format!("({} {op} {})", left.text, right.text),
                precedence: ATOM,
                nullable: left.nullable || right.nullable,
                kind: "number",
                number: None,
            });
        }
        if matches!(op, "=" | "<>" | "<" | ">" | "<=" | ">=") {
            return self.comparison(op, left, right);
        }
        if matches!(op, "&&" | "||") {
            let left = never_blank(&self.translate(left)?)?;
            let right = never_blank(&self.translate(right)?)?;
            let sql_op = if op == "&&" { "AND" } else { "OR" };
            return Ok(Sql {
                text: format!(
                    "{} {sql_op} {}",
                    wrap(&left, ADD, false),
                    wrap(&right, ADD, true)
                ),
                precedence: ADD,
                nullable: false,
                kind: "boolean",
                number: None,
            });
        }
        Err(format!("the {op} operator is a later tier"))
    }

    fn comparison(&mut self, op: &str, left: &Node, right: &Node) -> Result<Sql, String> {
        let left = self.translate(left)?;
        let right = self.translate(right)?;
        if left.kind == "boolean"
            || right.kind == "boolean"
            || left.kind == "blank"
            || right.kind == "blank"
        {
            if !matches!(op, "=" | "<>") {
                return Err(format!(
                    "the {op} comparison of a boolean is not translated (only = and <> are verified in Power BI)"
                ));
            }
            for fragment in [&left, &right] {
                if !matches!(fragment.kind, "boolean" | "blank") {
                    return Err(format!(
                        "comparing a boolean with a {} value is not translated (only TRUE, FALSE, BLANK() and booleans are verified)",
                        fragment.kind
                    ));
                }
            }
            let left = never_blank(&left)?;
            let right = never_blank(&right)?;
            return Ok(Sql {
                text: format!(
                    "{} {op} {}",
                    wrap(&left, CMP, true),
                    wrap(&right, CMP, true)
                ),
                precedence: CMP,
                nullable: false,
                kind: "boolean",
                number: None,
            });
        }
        let left = numeric(left)?;
        let right = numeric(right)?;
        Ok(Sql {
            text: format!(
                "{} {op} {}",
                blank_as_zero(&left, false),
                blank_as_zero(&right, false)
            ),
            precedence: CMP,
            nullable: false,
            kind: "boolean",
            number: None,
        })
    }

    fn number(&mut self, node: &Node) -> Result<Sql, String> {
        numeric(self.translate(node)?)
    }

    fn column_arg(&mut self, args: &[Node]) -> Result<(String, String, Option<String>), String> {
        if args.len() != 1 {
            return Err("only a single column argument is translated".into());
        }
        match &args[0] {
            Node::Column { table, column } => {
                let resolve = self.resolve.ok_or_else(|| {
                    "only an aggregate over a single column reference is translated".to_string()
                })?;
                let (dataset, field, datatype) = resolve(table, column).ok_or_else(|| {
                    format!(
                        "column '{table}'[{column}] does not resolve to exactly one dataset field"
                    )
                })?;
                let written = self.field_ref(&dataset, &field)?;
                Ok((dataset, written, datatype))
            }
            _ => Err("only an aggregate over a single column reference is translated".into()),
        }
    }

    fn iter_column(&mut self, table: &str, column: &str) -> Result<Sql, String> {
        let iter = self.iter_table.clone().unwrap_or_default();
        if !table.eq_ignore_ascii_case(&iter) {
            return Err(format!(
                "'{table}'[{column}] is a column of another table than the iterated '{iter}'; reading it needs RELATED, which the Apache Ossie specification does not define yet"
            ));
        }
        let resolve = self
            .resolve
            .ok_or_else(|| "no field resolver".to_string())?;
        let (dataset, field, datatype) = resolve(table, column).ok_or_else(|| {
            format!("column '{table}'[{column}] does not resolve to exactly one dataset field")
        })?;
        let written = self.field_ref(&dataset, &field)?;
        self.reads += 1;
        Ok(Sql {
            text: written,
            precedence: ATOM,
            nullable: true,
            kind: column_kind(datatype.as_deref()),
            number: None,
        })
    }

    fn field_ref(&mut self, dataset: &str, field: &str) -> Result<String, String> {
        let Some(home) = &self.home_dataset else {
            return Ok(qualified(dataset, field));
        };
        if dataset != home {
            return Err(format!(
                "the measure reads '{dataset}', not only its own table '{home}'"
            ));
        }
        if sql_identifier(field) != field {
            return Err(format!(
                "the measure reads '{field}', a field whose name needs quotes (a reserved word or spaces), and a dataset-scoped metric cannot write it bare"
            ));
        }
        if self.count_home_fields {
            self.home_fields.insert(field.to_string());
        }
        Ok(field.to_string())
    }

    fn row_column(&mut self, column: &str) -> Result<Sql, String> {
        let table = self.row_table.clone().unwrap_or_default();
        let columns = self
            .row_columns
            .ok_or_else(|| format!("column '{column}' is not in table '{table}'"))?;
        let Some(info) = columns.get(column) else {
            return Err(format!("column '{column}' is not in table '{table}'"));
        };
        if let Some(dax) = &info.dax {
            let node = parse_dax(dax).map_err(|err| err.0)?;
            return self.translate(&node);
        }
        let source = info.source.clone().unwrap_or_else(|| column.to_string());
        Ok(Sql {
            text: sql_identifier(&source),
            precedence: ATOM,
            nullable: info.nullable,
            kind: match info.kind.as_deref() {
                Some("boolean") => "boolean",
                Some("text") => "text",
                Some("number") => "number",
                _ => "number",
            },
            number: info.number.clone(),
        })
    }
}

fn aggregate_number(name: &str, datatype: Option<&str>) -> Option<String> {
    if matches!(
        name,
        "COUNTA" | "COUNT" | "DISTINCTCOUNT" | "DISTINCTCOUNTNOBLANK"
    ) {
        return Some("whole number".into());
    }
    match datatype {
        Some("Integer") => Some("whole number".into()),
        Some("Decimal") => Some("fixed decimal".into()),
        _ => None,
    }
}

fn column_kind(datatype: Option<&str>) -> &'static str {
    match datatype {
        Some("Integer" | "Decimal" | "Float") => "number",
        Some("Boolean") => "boolean",
        Some("String") => "text",
        Some("Date") => "date",
        _ => "untyped",
    }
}

fn number_sql(text: String, nullable: bool, number: Option<String>) -> Sql {
    Sql {
        text,
        precedence: ATOM,
        nullable,
        kind: "number",
        number,
    }
}

fn boolean_literal(name: &str) -> Sql {
    Sql {
        text: name.to_string(),
        precedence: ATOM,
        nullable: false,
        kind: "boolean",
        number: None,
    }
}

fn numeric(fragment: Sql) -> Result<Sql, String> {
    if matches!(fragment.kind, "number" | "blank") {
        Ok(fragment)
    } else {
        Err(format!(
            "arithmetic or comparison on a {} value is a later tier",
            fragment.kind
        ))
    }
}

fn never_blank(fragment: &Sql) -> Result<Sql, String> {
    if fragment.kind == "blank" {
        return Ok(boolean_literal("FALSE"));
    }
    if fragment.kind != "boolean" {
        return Err("a logical operand must be a comparison or TRUE / FALSE".into());
    }
    if fragment.nullable {
        Ok(Sql {
            text: format!("COALESCE({}, FALSE)", fragment.text),
            precedence: ATOM,
            nullable: false,
            kind: "boolean",
            number: None,
        })
    } else {
        Ok(fragment.clone())
    }
}

fn condition_sql(fragment: &Sql) -> Result<Sql, String> {
    if fragment.kind == "boolean" {
        return never_blank(fragment);
    }
    if matches!(fragment.kind, "number" | "blank") {
        return Ok(Sql {
            text: format!("{} <> 0", blank_as_zero(fragment, false)),
            precedence: CMP,
            nullable: false,
            kind: "boolean",
            number: None,
        });
    }
    Err(format!("a {} value is not a condition", fragment.kind))
}

fn blank_as_zero(fragment: &Sql, strict: bool) -> String {
    if fragment.nullable {
        format!("COALESCE({}, 0)", fragment.text)
    } else {
        wrap(fragment, ADD, strict)
    }
}

fn wrap(fragment: &Sql, precedence: u8, strict: bool) -> String {
    if fragment.precedence < precedence || (strict && fragment.precedence == precedence) {
        format!("({})", fragment.text)
    } else {
        fragment.text.clone()
    }
}

fn qualified(table: &str, column: &str) -> String {
    format!("{}.{}", sql_identifier(table), sql_identifier(column))
}

fn single_table(node: &Node) -> Result<String, String> {
    match node {
        Node::Column { table, .. } => Ok(table.clone()),
        Node::Binary { left, right, .. } => {
            let left = single_table(left).ok();
            let right = single_table(right).ok();
            match (left, right) {
                (Some(left), Some(right)) if left.eq_ignore_ascii_case(&right) => Ok(left),
                (Some(left), None) => Ok(left),
                (None, Some(right)) => Ok(right),
                _ => Err("the filter condition must read columns of one table".into()),
            }
        }
        Node::Unary { operand, .. } => single_table(operand),
        Node::Call { args, .. } => {
            let mut table = None;
            for arg in args {
                if let Ok(found) = single_table(arg) {
                    table = Some(found);
                }
            }
            table.ok_or_else(|| "the filter condition must read columns of one table".into())
        }
        _ => Err("the filter condition must read columns of one table".into()),
    }
}

fn refusal(node: &Node) -> String {
    match node {
        Node::Call { name, .. } => format!("{name} is not translated"),
        _ => "the expression is not translated".into(),
    }
}
