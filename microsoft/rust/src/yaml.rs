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

use serde_json::Value;

use crate::error::Result;

pub fn load_yaml(text: &str) -> Result<Value> {
    let yaml: serde_norway::Value = serde_norway::from_str(text)?;
    Ok(yaml_to_json(yaml))
}

pub fn dump_yaml(value: &Value) -> Result<String> {
    let yaml = json_to_yaml(value);
    Ok(serde_norway::to_string(&yaml)?)
}

fn yaml_to_json(value: serde_norway::Value) -> Value {
    match value {
        serde_norway::Value::Null => Value::Null,
        serde_norway::Value::Bool(flag) => Value::Bool(flag),
        serde_norway::Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                Value::Number(int.into())
            } else if let Some(uint) = number.as_u64() {
                Value::Number(uint.into())
            } else if let Some(float) = number.as_f64() {
                serde_json::Number::from_f64(float)
                    .map(Value::Number)
                    .unwrap_or(Value::Null)
            } else {
                Value::Null
            }
        }
        serde_norway::Value::String(text) => Value::String(text),
        serde_norway::Value::Sequence(items) => {
            Value::Array(items.into_iter().map(yaml_to_json).collect())
        }
        serde_norway::Value::Mapping(map) => {
            let mut object = serde_json::Map::new();
            for (key, value) in map {
                let key = match key {
                    serde_norway::Value::String(text) => text,
                    other => serde_norway::to_string(&other)
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                };
                object.insert(key, yaml_to_json(value));
            }
            Value::Object(object)
        }
        serde_norway::Value::Tagged(tagged) => yaml_to_json(tagged.value),
    }
}

fn json_to_yaml(value: &Value) -> serde_norway::Value {
    match value {
        Value::Null => serde_norway::Value::Null,
        Value::Bool(flag) => serde_norway::Value::Bool(*flag),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                serde_norway::Value::Number(int.into())
            } else if let Some(uint) = number.as_u64() {
                serde_norway::Value::Number(uint.into())
            } else {
                serde_norway::Value::Number(number.as_f64().unwrap_or(0.0).into())
            }
        }
        Value::String(text) => serde_norway::Value::String(text.clone()),
        Value::Array(items) => {
            serde_norway::Value::Sequence(items.iter().map(json_to_yaml).collect())
        }
        Value::Object(map) => {
            let mut mapping = serde_norway::Mapping::new();
            for (key, value) in map {
                mapping.insert(
                    serde_norway::Value::String(key.clone()),
                    json_to_yaml(value),
                );
            }
            serde_norway::Value::Mapping(mapping)
        }
    }
}
