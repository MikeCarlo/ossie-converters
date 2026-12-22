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
use std::path::{Path, PathBuf};

use crate::error::{ConversionError, Result};
use crate::import::convert_semantic_model_to_ossie;
use crate::tmdl::{deserialize_tmdl_documents, serialize_tmdl_folder};

pub fn import_powerbi_project(path: &Path, translate_dax: bool) -> Result<String> {
    if let Some(model_bim) = tmsl_model(path)? {
        let text = fs::read_to_string(model_bim)?;
        return convert_semantic_model_to_ossie(&text, translate_dax);
    }
    let definition = resolve_definition_dir(path)?;
    let documents = tmdl_documents(&definition)?;
    let bim = deserialize_tmdl_documents(&documents)?;
    convert_semantic_model_to_ossie(&serde_json::to_string(&bim)?, translate_dax)
}

pub fn export_powerbi_project(ossie_yaml: &str, output_dir: &Path, force: bool) -> Result<PathBuf> {
    let bim = crate::export::convert_ossie_to_semantic_model(ossie_yaml)?;
    let name = bim
        .get("name")
        .and_then(|value| value.as_str())
        .unwrap_or("semantic_model");
    let folder = if output_dir
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_ascii_lowercase().ends_with(".semanticmodel"))
        .unwrap_or(false)
    {
        output_dir.to_path_buf()
    } else {
        output_dir.join(format!("{name}.SemanticModel"))
    };
    if !force && folder.is_dir() && folder.read_dir()?.next().is_some() {
        return Err(ConversionError(format!(
            "{} already exists and is not empty; use --force (force=True) to replace its definition",
            folder.display()
        )));
    }
    fs::create_dir_all(&folder)?;
    serialize_tmdl_folder(&bim, &folder.join("definition"))?;
    fs::write(
        folder.join("definition.pbism"),
        "{\n  \"$schema\": \"https://developer.microsoft.com/json-schemas/fabric/item/semanticModel/definitionProperties/1.0.0/schema.json\",\n  \"version\": \"4.0\",\n  \"settings\": {}\n}\n",
    )?;
    Ok(folder)
}

fn resolve_definition_dir(path: &Path) -> Result<PathBuf> {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !path.exists() {
        return Err(ConversionError(format!(
            "{} does not exist",
            path.display()
        )));
    }
    if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("pbip") {
        return definition_from_pbip(&path);
    }
    if path.is_dir() && path.join("database.tmdl").is_file() {
        return Ok(path);
    }
    if path.is_dir() && path.join("definition").join("database.tmdl").is_file() {
        return Ok(path.join("definition"));
    }
    Err(ConversionError(format!(
        "{} is not a .pbip file or a semantic model folder (no definition/database.tmdl)",
        path.display()
    )))
}

fn tmsl_model(path: &Path) -> Result<Option<PathBuf>> {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !path.exists() {
        return Err(ConversionError(format!(
            "{} does not exist",
            path.display()
        )));
    }
    let folder = if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("pbip")
    {
        semantic_model_from_pbip(&path)?
    } else if path.is_dir() {
        path
    } else {
        return Ok(None);
    };
    let model_bim = folder.join("model.bim");
    if !model_bim.is_file() {
        return Ok(None);
    }
    if folder.join("definition").is_dir() {
        return Err(ConversionError(format!(
            "{} has both model.bim and definition/; remove one so the storage format is unambiguous",
            folder.display()
        )));
    }
    Ok(Some(model_bim))
}

fn tmdl_documents(definition_dir: &Path) -> Result<Vec<(String, String)>> {
    if !definition_dir.join("database.tmdl").is_file() {
        return Err(ConversionError(format!(
            "{} has no database.tmdl",
            definition_dir.display()
        )));
    }
    let mut found = Vec::new();
    collect_tmdl(definition_dir, definition_dir, &mut found)?;
    found.sort_by(|a, b| {
        let rank = |name: &str| match name {
            "database.tmdl" => 0,
            "model.tmdl" => 1,
            _ => 2,
        };
        rank(&a.0).cmp(&rank(&b.0)).then(a.0.cmp(&b.0))
    });
    Ok(found)
}

fn collect_tmdl(root: &Path, current: &Path, found: &mut Vec<(String, String)>) -> Result<()> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if name.starts_with('.') {
                continue;
            }
            collect_tmdl(root, &path, found)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("tmdl") {
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            found.push((relative, fs::read_to_string(path)?));
        }
    }
    Ok(())
}

fn definition_from_pbip(pbip: &Path) -> Result<PathBuf> {
    let folder = semantic_model_from_pbip(pbip)?;
    let definition = folder.join("definition");
    if !definition.join("database.tmdl").is_file() {
        return Err(ConversionError(format!(
            "{} byPath does not contain definition/database.tmdl or model.bim",
            pbip.display()
        )));
    }
    Ok(definition)
}

fn semantic_model_from_pbip(pbip: &Path) -> Result<PathBuf> {
    let payload: serde_json::Value = serde_json::from_str(&fs::read_to_string(pbip)?)?;
    let artifacts = payload
        .get("artifacts")
        .and_then(|value| value.as_array())
        .ok_or_else(|| ConversionError("PBIP artifacts must be an array".into()))?;
    let report_rel = artifacts.iter().find_map(|artifact| {
        artifact
            .get("report")
            .and_then(|report| report.get("path"))
            .and_then(|path| path.as_str())
    });
    let Some(report_rel) = report_rel else {
        return Err(ConversionError(format!(
            "{} has no report artifact",
            pbip.display()
        )));
    };
    let report_dir = pbip.parent().unwrap_or(Path::new(".")).join(report_rel);
    let pbir: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(report_dir.join("definition.pbir"))?)?;
    let by_path = pbir
        .get("datasetReference")
        .and_then(|value| value.get("byPath"))
        .and_then(|value| value.get("path"))
        .and_then(|value| value.as_str())
        .ok_or_else(|| {
            ConversionError(format!(
                "{} has no datasetReference.byPath.path string",
                pbip.display()
            ))
        })?;
    Ok(report_dir.join(by_path))
}
