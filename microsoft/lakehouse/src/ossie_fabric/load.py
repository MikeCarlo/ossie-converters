# Licensed to the Apache Software Foundation (ASF) under one
# or more contributor license agreements.  See the NOTICE file
# distributed with this work for additional information
# regarding copyright ownership.  The ASF licenses this file
# to you under the Apache License, Version 2.0 (the
# "License"); you may not use this file except in compliance
# with the License.  You may obtain a copy of the License at
#
#   http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing,
# software distributed under the License is distributed on an
# "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
# KIND, either express or implied.  See the License for the
# specific language governing permissions and limitations
# under the License.

"""UTF-8 JSON and YAML loading that rejects duplicate keys and does not invent datetimes."""

from __future__ import annotations

import json
import math
from pathlib import Path

import yaml

from ossie_fabric.errors import ConversionError


class UniqueLoader(yaml.SafeLoader):
    """Safe YAML loader that rejects duplicate keys and leaves timestamps as strings."""


def _construct_mapping(loader: UniqueLoader, node: yaml.Node, deep: bool = False) -> dict[object, object]:
    loader.flatten_mapping(node)
    mapping: dict[object, object] = {}
    for key_node, value_node in node.value:
        key = loader.construct_object(key_node, deep=deep)
        if key in mapping:
            raise ValueError(f"duplicate key {key!r}")
        mapping[key] = loader.construct_object(value_node, deep=deep)
    return mapping


UniqueLoader.add_constructor(yaml.resolver.BaseResolver.DEFAULT_MAPPING_TAG, _construct_mapping)
UniqueLoader.yaml_implicit_resolvers = {
    key: [(tag, pattern) for tag, pattern in patterns if tag != "tag:yaml.org,2002:timestamp"]
    for key, patterns in yaml.SafeLoader.yaml_implicit_resolvers.items()
}


def _unique_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate key {key!r}")
        result[key] = value
    return result


def parse_text(text: str, path: Path) -> object:
    """Parse JSON when the suffix or the first character says so, otherwise YAML."""
    stripped = text.lstrip("\ufeff").lstrip()
    try:
        if path.suffix.lower() == ".json" or stripped.startswith("{") or stripped.startswith("["):
            return json.loads(text, object_pairs_hook=_unique_object)
        loaded = yaml.load(text, Loader=UniqueLoader)
    except (json.JSONDecodeError, yaml.YAMLError, ValueError) as exc:
        raise ConversionError(f"could not parse '{path}': {exc}") from exc
    return loaded


def dump_document(document: object, path: Path) -> str:
    """Serialize ``document``. ``.json`` paths are JSON; everything else is YAML."""
    if path.suffix.lower() == ".json":
        return json.dumps(document, indent=2, ensure_ascii=False, allow_nan=False) + "\n"
    text = yaml.safe_dump(document, sort_keys=False, allow_unicode=True, width=1000)
    if not text.endswith("\n"):
        text += "\n"
    return text


def ensure_json(value: object, where: str) -> object:
    """Return ``value`` when it is JSON data. Reject dates, timestamps, and non-finite floats."""
    if value is None or isinstance(value, str) or isinstance(value, bool):
        return value
    if isinstance(value, int):
        return value
    if isinstance(value, float):
        if not math.isfinite(value):
            raise ConversionError(f"{where} contains a non-finite number")
        return value
    if isinstance(value, list):
        return [ensure_json(item, where) for item in value]
    if isinstance(value, dict):
        cleaned: dict[str, object] = {}
        for key, item in value.items():
            if not isinstance(key, str):
                raise ConversionError(f"{where} has a non-string key")
            cleaned[key] = ensure_json(item, where)
        return cleaned
    raise ConversionError(f"{where} contains a non-JSON value ({type(value).__name__})")
