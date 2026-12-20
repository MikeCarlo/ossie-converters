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
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub enum Node {
    Number(String),
    String(String),
    Column {
        table: String,
        column: String,
    },
    Bracket(String),
    Name(String),
    Table(String),
    Call {
        name: String,
        args: Vec<Node>,
    },
    Empty,
    Unary {
        op: String,
        operand: Box<Node>,
    },
    Binary {
        op: String,
        left: Box<Node>,
        right: Box<Node>,
    },
    Var {
        bindings: Vec<(String, Node)>,
        body: Box<Node>,
    },
    TableConstructor(Vec<Node>),
    Row(Vec<Node>),
}

#[derive(Debug)]
pub struct DaxParseError(pub String);

#[derive(Clone)]
struct Tok {
    kind: String,
    text: String,
}

fn token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?sx)
              (?P<ws>\s+)
            | (?P<comment>//[^\n]*|--[^\n]*|/\*.*?\*/)
            | (?P<number>(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?)
            | (?P<string>"(?:[^"]|"")*")
            | (?P<qtable>'(?:[^']|'')*')
            | (?P<bracket>\[(?:[^\]]|\]\])*\])
            | (?P<ident>[A-Za-z_][A-Za-z0-9_.]*)
            | (?P<op>==|<>|<=|>=|&&|\|\||[-+*/^&=<>(),{}])
            "#,
        )
        .unwrap()
    })
}

fn tokenize(text: &str) -> std::result::Result<Vec<Tok>, DaxParseError> {
    let mut tokens = Vec::new();
    let mut position = 0;
    while position < text.len() {
        let rest = &text[position..];
        let Some(caps) = token_re().captures(rest) else {
            let ch = rest.chars().next().unwrap();
            return Err(DaxParseError(format!("unexpected character {ch:?}")));
        };
        let matched = caps.get(0).unwrap();
        position += matched.as_str().len();
        let kind = [
            "ws", "comment", "number", "string", "qtable", "bracket", "ident", "op",
        ]
        .into_iter()
        .find(|name| caps.name(name).is_some())
        .unwrap();
        if kind == "ws" || kind == "comment" {
            continue;
        }
        tokens.push(Tok {
            kind: kind.to_string(),
            text: matched.as_str().to_string(),
        });
    }
    tokens.push(Tok {
        kind: "eof".into(),
        text: String::new(),
    });
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Tok>,
    index: usize,
}

impl Parser {
    fn peek(&self, offset: usize) -> &Tok {
        &self.tokens[self.index + offset]
    }

    fn take(&mut self) -> Tok {
        let token = self.tokens[self.index].clone();
        self.index += 1;
        token
    }

    fn at_op(&self, ops: &[&str]) -> bool {
        let token = self.peek(0);
        token.kind == "op" && ops.contains(&token.text.as_str())
    }

    fn at_keyword(&self, word: &str) -> bool {
        let token = self.peek(0);
        token.kind == "ident" && token.text.eq_ignore_ascii_case(word)
    }

    fn expect_op(&mut self, op: &str) -> std::result::Result<(), DaxParseError> {
        if !self.at_op(&[op]) {
            let found = if self.peek(0).text.is_empty() {
                "end of input".to_string()
            } else {
                format!("{:?}", self.peek(0).text)
            };
            return Err(DaxParseError(format!("expected {op:?}, found {found}")));
        }
        self.take();
        Ok(())
    }

    fn parse(&mut self) -> std::result::Result<Node, DaxParseError> {
        let node = self.expression()?;
        if self.peek(0).kind != "eof" {
            return Err(DaxParseError(format!(
                "unexpected {:?} after the expression",
                self.peek(0).text
            )));
        }
        Ok(node)
    }

    fn expression(&mut self) -> std::result::Result<Node, DaxParseError> {
        if self.at_keyword("VAR") {
            return self.var_block();
        }
        self.or_expr()
    }

    fn var_block(&mut self) -> std::result::Result<Node, DaxParseError> {
        let mut bindings = Vec::new();
        while self.at_keyword("VAR") {
            self.take();
            let name = self.take();
            if name.kind != "ident" {
                return Err(DaxParseError("expected a variable name after VAR".into()));
            }
            self.expect_op("=")?;
            bindings.push((name.text, self.expression()?));
        }
        if !self.at_keyword("RETURN") {
            return Err(DaxParseError(
                "expected RETURN after the VAR definitions".into(),
            ));
        }
        self.take();
        Ok(Node::Var {
            bindings,
            body: Box::new(self.expression()?),
        })
    }

    fn or_expr(&mut self) -> std::result::Result<Node, DaxParseError> {
        let mut node = self.and_expr()?;
        while self.at_op(&["||"]) {
            self.take();
            node = Node::Binary {
                op: "||".into(),
                left: Box::new(node),
                right: Box::new(self.and_expr()?),
            };
        }
        Ok(node)
    }

    fn and_expr(&mut self) -> std::result::Result<Node, DaxParseError> {
        let mut node = self.not_expr()?;
        while self.at_op(&["&&"]) {
            self.take();
            node = Node::Binary {
                op: "&&".into(),
                left: Box::new(node),
                right: Box::new(self.not_expr()?),
            };
        }
        Ok(node)
    }

    fn not_expr(&mut self) -> std::result::Result<Node, DaxParseError> {
        if self.at_keyword("NOT") && !(self.peek(1).kind == "op" && self.peek(1).text == "(") {
            self.take();
            return Ok(Node::Unary {
                op: "NOT".into(),
                operand: Box::new(self.not_expr()?),
            });
        }
        self.comparison()
    }

    fn comparison(&mut self) -> std::result::Result<Node, DaxParseError> {
        let mut node = self.concat()?;
        loop {
            if self.at_op(&["=", "==", "<>", "<", ">", "<=", ">="]) {
                let op = self.take().text;
                node = Node::Binary {
                    op,
                    left: Box::new(node),
                    right: Box::new(self.concat()?),
                };
            } else if self.at_keyword("IN") {
                self.take();
                node = Node::Binary {
                    op: "IN".into(),
                    left: Box::new(node),
                    right: Box::new(self.concat()?),
                };
            } else {
                return Ok(node);
            }
        }
    }

    fn concat(&mut self) -> std::result::Result<Node, DaxParseError> {
        let mut node = self.additive()?;
        while self.at_op(&["&"]) {
            self.take();
            node = Node::Binary {
                op: "&".into(),
                left: Box::new(node),
                right: Box::new(self.additive()?),
            };
        }
        Ok(node)
    }

    fn additive(&mut self) -> std::result::Result<Node, DaxParseError> {
        let mut node = self.multiplicative()?;
        while self.at_op(&["+", "-"]) {
            let op = self.take().text;
            node = Node::Binary {
                op,
                left: Box::new(node),
                right: Box::new(self.multiplicative()?),
            };
        }
        Ok(node)
    }

    fn multiplicative(&mut self) -> std::result::Result<Node, DaxParseError> {
        let mut node = self.sign()?;
        while self.at_op(&["*", "/"]) {
            let op = self.take().text;
            node = Node::Binary {
                op,
                left: Box::new(node),
                right: Box::new(self.sign()?),
            };
        }
        Ok(node)
    }

    fn sign(&mut self) -> std::result::Result<Node, DaxParseError> {
        if self.at_op(&["+", "-"]) {
            let op = self.take().text;
            return Ok(Node::Unary {
                op,
                operand: Box::new(self.sign()?),
            });
        }
        self.power()
    }

    fn power(&mut self) -> std::result::Result<Node, DaxParseError> {
        let mut node = self.primary()?;
        while self.at_op(&["^"]) {
            self.take();
            node = Node::Binary {
                op: "^".into(),
                left: Box::new(node),
                right: Box::new(self.sign()?),
            };
        }
        Ok(node)
    }

    fn primary(&mut self) -> std::result::Result<Node, DaxParseError> {
        let token = self.take();
        match token.kind.as_str() {
            "number" => Ok(Node::Number(token.text)),
            "string" => Ok(Node::String(
                token.text[1..token.text.len() - 1].replace("\"\"", "\""),
            )),
            "bracket" => Ok(Node::Bracket(unbracket(&token.text))),
            "qtable" => {
                let table = token.text[1..token.text.len() - 1].replace("''", "'");
                if self.peek(0).kind == "bracket" {
                    let column = unbracket(&self.take().text);
                    Ok(Node::Column { table, column })
                } else {
                    Ok(Node::Table(table))
                }
            }
            "ident" => {
                if self.at_op(&["("]) {
                    self.take();
                    return Ok(Node::Call {
                        name: token.text.to_uppercase(),
                        args: self.arguments()?,
                    });
                }
                if self.peek(0).kind == "bracket" {
                    let column = unbracket(&self.take().text);
                    return Ok(Node::Column {
                        table: token.text,
                        column,
                    });
                }
                Ok(Node::Name(token.text))
            }
            "op" if token.text == "(" => {
                let node = self.expression()?;
                if !self.at_op(&[","]) {
                    self.expect_op(")")?;
                    return Ok(node);
                }
                let mut values = vec![node];
                while self.at_op(&[","]) {
                    self.take();
                    values.push(self.expression()?);
                }
                self.expect_op(")")?;
                Ok(Node::Row(values))
            }
            "op" if token.text == "{" => self.table_constructor(),
            _ => Err(DaxParseError(format!(
                "unexpected {}",
                if token.text.is_empty() {
                    "end of input".to_string()
                } else {
                    format!("{:?}", token.text)
                }
            ))),
        }
    }

    fn arguments(&mut self) -> std::result::Result<Vec<Node>, DaxParseError> {
        let mut args = Vec::new();
        if self.at_op(&[")"]) {
            self.take();
            return Ok(args);
        }
        loop {
            if self.at_op(&[",", ")"]) {
                args.push(Node::Empty);
            } else {
                args.push(self.expression()?);
            }
            if self.at_op(&[","]) {
                self.take();
                continue;
            }
            self.expect_op(")")?;
            return Ok(args);
        }
    }

    fn table_constructor(&mut self) -> std::result::Result<Node, DaxParseError> {
        let mut rows = Vec::new();
        if !self.at_op(&["}"]) {
            loop {
                rows.push(self.expression()?);
                if !self.at_op(&[","]) {
                    break;
                }
                self.take();
            }
        }
        self.expect_op("}")?;
        Ok(Node::TableConstructor(rows))
    }
}

fn unbracket(text: &str) -> String {
    text[1..text.len() - 1].replace("]]", "]")
}

pub fn parse_dax(text: &str) -> std::result::Result<Node, DaxParseError> {
    let mut body = text.trim().to_string();
    if body.starts_with('=') {
        body = body[1..].to_string();
    }
    if body.trim().is_empty() {
        return Err(DaxParseError("the expression is empty".into()));
    }
    let tokens = tokenize(&body)?;
    Parser { tokens, index: 0 }.parse()
}
