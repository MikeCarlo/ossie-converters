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

use std::fs;
use std::path::PathBuf;

use ossie_microsoft::export::convert_ossie_to_semantic_model;
use ossie_microsoft::import::convert_semantic_model_to_ossie;
use ossie_microsoft::pbip::import_powerbi_project;
use ossie_microsoft::warn::{reset_warnings, take_warnings};
use ossie_microsoft::yaml::load_yaml;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures")
}

#[test]
fn sales_bim_import_export_round_trip_keeps_model_name() {
    reset_warnings();
    let bim = fs::read_to_string(fixtures().join("sales_model.bim")).unwrap();
    let yaml = convert_semantic_model_to_ossie(&bim, false).unwrap();
    let document = load_yaml(&yaml).unwrap();
    assert_eq!(document["name"], "sales_model");
    assert_eq!(document["datasets"].as_array().unwrap().len(), 3);
    let exported = convert_ossie_to_semantic_model(&yaml).unwrap();
    assert_eq!(exported["name"], "sales_model");
    assert!(exported["model"]["tables"].as_array().unwrap().len() >= 3);
    let _ = take_warnings();
}

#[test]
fn sales_tmdl_import_matches_bim_datasets() {
    reset_warnings();
    let bim = fs::read_to_string(fixtures().join("sales_model.bim")).unwrap();
    let tmdl = fs::read_to_string(fixtures().join("sales_model.tmdl")).unwrap();
    let from_bim = load_yaml(&convert_semantic_model_to_ossie(&bim, false).unwrap()).unwrap();
    reset_warnings();
    let from_tmdl = load_yaml(&convert_semantic_model_to_ossie(&tmdl, false).unwrap()).unwrap();
    assert_eq!(from_bim["name"], from_tmdl["name"]);
    assert_eq!(
        from_bim["datasets"].as_array().unwrap().len(),
        from_tmdl["datasets"].as_array().unwrap().len()
    );
    let _ = take_warnings();
}

#[test]
fn mini_pbip_import_exports_orders() {
    reset_warnings();
    let yaml = import_powerbi_project(&fixtures().join("mini-pbip/mini.pbip"), false).unwrap();
    let document = load_yaml(&yaml).unwrap();
    assert_eq!(document["datasets"][0]["name"], "Orders");
    let _ = take_warnings();
}

#[test]
fn snowflake_0_1_1_export_translates_sum() {
    reset_warnings();
    let yaml = fs::read_to_string(fixtures().join("snowflake_semantic_view_0_1_1.yaml")).unwrap();
    let bim = convert_ossie_to_semantic_model(&yaml).unwrap();
    let expression = bim["model"]["tables"][0]["measures"][0]["expression"]
        .as_str()
        .unwrap();
    assert_eq!(expression, "SUM('orders'[net_amount])");
    let _ = take_warnings();
}
