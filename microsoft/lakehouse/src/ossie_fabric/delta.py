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

"""Delta log schema parsing and Delta-to-Ossie type mapping.

Column types come from a commit's ``metaData.schemaString``. Spark stores that
string as a JSON struct. ``timestamp`` is an instant (mapped to ``DateTimeTz``);
``timestamp_ntz`` has no offset (mapped to ``DateTime``). Nested, binary, and
unknown types become ``Opaque`` and the original type string is kept on the field.
"""

from __future__ import annotations

import json
import re
from urllib.parse import quote

from ossie_fabric.model import Column

ONELAKE_HOST = "onelake.dfs.fabric.microsoft.com"
# How many newest JSON commits to open before falling back to the oldest commit.
MAX_SCHEMA_COMMITS = 100
COMMIT_JSON = re.compile(r"^(\d+)\.json$")

_INTEGER = {"byte", "tinyint", "short", "smallint", "integer", "int", "long", "bigint"}
_STRING = {"string", "varchar", "char", "utf8"}
_FLOAT = {"float", "real", "double"}
_DECIMAL = {"decimal", "numeric"}
_BOOL = {"boolean", "bool"}
_INSTANT = {"timestamp", "timestamptz", "timestamp_ltz", "timestamp_tz"}
_WALL_TIME = {"timestamp_ntz", "timestampntz"}


def render_delta_type(type_value: object) -> str:
    """Stable string form of a Delta field type, including struct, array, map, and decimal."""
    if isinstance(type_value, str):
        text = type_value.strip()
        return text or "unknown"
    if isinstance(type_value, dict):
        kind = type_value.get("type")
        if kind == "struct":
            parts: list[str] = []
            fields = type_value.get("fields")
            if isinstance(fields, list):
                for field in fields:
                    if isinstance(field, dict):
                        parts.append(f"{field.get('name')}:{render_delta_type(field.get('type'))}")
            return f"struct<{','.join(parts)}>"
        if kind == "array":
            return f"array<{render_delta_type(type_value.get('elementType'))}>"
        if kind == "map":
            key = render_delta_type(type_value.get("keyType"))
            value = render_delta_type(type_value.get("valueType"))
            return f"map<{key},{value}>"
        if kind == "decimal":
            precision = type_value.get("precision")
            scale = type_value.get("scale")
            if isinstance(precision, int) and not isinstance(precision, bool) and isinstance(scale, int):
                if not isinstance(scale, bool):
                    return f"decimal({precision},{scale})"
            return "decimal"
        if isinstance(kind, str) and kind.strip():
            return kind.strip()
    return "unknown"


def type_head(rendered: str) -> str:
    """Type name without parameters: ``decimal(10,2)`` and ``array<string>`` both yield the head."""
    return re.split(r"[<(]", rendered.strip().lower(), maxsplit=1)[0].strip()


def ossie_datatype(rendered: str) -> str:
    """Map one rendered Delta type onto an Ossie datatype."""
    head = type_head(rendered)
    if head in _STRING:
        return "String"
    if head in _INTEGER:
        return "Integer"
    if head in _FLOAT:
        return "Float"
    if head in _DECIMAL:
        return "Decimal"
    if head in _BOOL:
        return "Boolean"
    if head == "date":
        return "Date"
    if head == "time":
        return "Time"
    if head in _WALL_TIME:
        return "DateTime"
    if head in _INSTANT:
        return "DateTimeTz"
    return "Opaque"


def default_is_time(datatype: str) -> bool:
    """Ossie default: temporal datatypes are time dimensions unless set otherwise."""
    return datatype in {"Date", "Time", "DateTime", "DateTimeTz"}


def versions_to_scan(versions_newest_first: list[int], limit: int = MAX_SCHEMA_COMMITS) -> tuple[list[int], bool]:
    """Versions to open, newest first.

    The boolean is true when the oldest commit was appended because the log is
    longer than ``limit``. A schema taken from that oldest commit may be stale.
    """
    if limit < 1:
        raise ValueError("limit must be at least 1")
    if len(versions_newest_first) <= limit:
        return list(versions_newest_first), False
    scanned = list(versions_newest_first[:limit])
    oldest = versions_newest_first[-1]
    if oldest not in scanned:
        scanned.append(oldest)
        return scanned, True
    return scanned, False


def metadata_from_commit(body: bytes) -> dict[str, object] | None:
    """Return the last ``metaData`` action that carries ``schemaString``.

    A truncated range read can end mid-line. Incomplete JSON lines are skipped.
    The file must be valid UTF-8; undecodable bytes raise ``ValueError``.
    """
    try:
        text = body.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ValueError("Delta commit is not UTF-8") from exc
    found: dict[str, object] | None = None
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        try:
            action = json.loads(stripped)
        except json.JSONDecodeError:
            continue
        if not isinstance(action, dict):
            continue
        meta = action.get("metaData")
        if isinstance(meta, dict) and isinstance(meta.get("schemaString"), str):
            found = meta
    return found


def columns_from_metadata(meta: dict[str, object]) -> tuple[list[Column], list[str]]:
    """Parse ``schemaString`` and ``partitionColumns``. Raises ``ValueError`` when the schema is unusable."""
    schema_string = meta.get("schemaString")
    if not isinstance(schema_string, str):
        raise ValueError("schemaString is missing")
    try:
        parsed = json.loads(schema_string)
    except json.JSONDecodeError as exc:
        raise ValueError("schemaString is not JSON") from exc
    if not isinstance(parsed, dict) or not isinstance(parsed.get("fields"), list):
        raise ValueError("schemaString is not a struct")
    columns: list[Column] = []
    for field in parsed["fields"]:
        if not isinstance(field, dict):
            continue
        name = field.get("name")
        if not isinstance(name, str) or not name.strip():
            continue
        nullable = field.get("nullable") if isinstance(field.get("nullable"), bool) else None
        description = None
        metadata = field.get("metadata")
        if isinstance(metadata, dict):
            comment = metadata.get("comment")
            if isinstance(comment, str) and comment.strip():
                description = comment
        columns.append(
            Column(
                name=name,
                delta_type=render_delta_type(field.get("type")),
                nullable=nullable,
                description=description,
            )
        )
    partition_raw = meta.get("partitionColumns")
    partition = [item for item in partition_raw if isinstance(item, str)] if isinstance(partition_raw, list) else []
    return columns, partition


def commit_versions(names: list[str]) -> list[int]:
    """Numeric versions of ``NNNN.json`` commit files, newest first."""
    versions: list[int] = []
    for name in names:
        base = name.rsplit("/", 1)[-1]
        match = COMMIT_JSON.match(base)
        if match:
            versions.append(int(match.group(1)))
    return sorted(set(versions), reverse=True)


def has_parquet_checkpoint(names: list[str]) -> bool:
    return any(".checkpoint.parquet" in name or ".checkpoint." in name.rsplit("/", 1)[-1] for name in names)


def delta_log_directory_url(location: str) -> str | None:
    """ADLS directory URL for ``location``'s ``_delta_log``, or None when it is not OneLake."""
    parsed = _parse_abfss(location)
    if parsed is None:
        return None
    filesystem, path = parsed
    segments = [filesystem, *path.split("/"), "_delta_log"]
    base = _onelake_url(segments)
    if base is None:
        return None
    return base + "?resource=directory"


def delta_file_url(location: str, listed_name: str) -> str | None:
    """File URL for a path returned by an OneLake directory listing."""
    parsed = _parse_abfss(location)
    if parsed is None:
        return None
    filesystem, _path = parsed
    relative = listed_name.strip("/")
    if not relative:
        return None
    return _onelake_url([filesystem, *relative.split("/")])


def _parse_abfss(location: str) -> tuple[str, str] | None:
    if not isinstance(location, str) or not location.startswith("abfss://"):
        return None
    rest = location[len("abfss://") :]
    authority, separator, path = rest.partition("/")
    if not separator or "@" not in authority:
        return None
    filesystem, _, host = authority.partition("@")
    if host.lower() != ONELAKE_HOST:
        return None
    filesystem = filesystem.strip()
    path = path.strip("/")
    if not filesystem or not path:
        return None
    if any(part in ("", ".", "..") for part in [filesystem, *path.split("/")]):
        return None
    return filesystem, path


def _onelake_url(segments: list[str]) -> str | None:
    if any(part in ("", ".", "..") for part in segments):
        return None
    quoted = "/".join(quote(part, safe="") for part in segments)
    return f"https://{ONELAKE_HOST}/{quoted}"
