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

use std::cell::RefCell;

thread_local! {
    static WARNINGS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub fn reset_warnings() {
    WARNINGS.with(|warnings| warnings.borrow_mut().clear());
}

pub fn take_warnings() -> Vec<String> {
    WARNINGS.with(|warnings| std::mem::take(&mut *warnings.borrow_mut()))
}

pub fn warn(scope: &str, msg: &str) {
    let message = format!("[{scope}] {msg}");
    WARNINGS.with(|warnings| warnings.borrow_mut().push(message));
}

pub fn warn_unsupported(
    scope: &str,
    present: &serde_json::Map<String, serde_json::Value>,
    catalogue: &[(&str, &str)],
    counterpart: &str,
    fate: &str,
) -> Vec<String> {
    let mut reported: Vec<String> = catalogue
        .iter()
        .filter(|(key, _)| present.contains_key(*key))
        .map(|(key, _)| (*key).to_string())
        .collect();
    reported.sort();
    for key in &reported {
        if let Some((_, description)) = catalogue.iter().find(|(name, _)| name == key) {
            warn(
                scope,
                &format!("{description} ('{key}') has no {counterpart} counterpart; {fate}"),
            );
        }
    }
    reported
}
