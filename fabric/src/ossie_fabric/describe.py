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

"""Read a saved DESCRIBE result and turn it into an offline Fabric catalog.

Spark SQL ``DESCRIBE TABLE`` / ``DESCRIBE TABLE EXTENDED`` exports three columns:
``col_name``, ``data_type``, and ``comment``. The SQL analytics endpoint has no
``DESCRIBE TABLE``. The realistic T-SQL export is ``INFORMATION_SCHEMA.COLUMNS``
(or ``sp_describe_first_result_set``), usually downloaded as CSV or JSON.
Neither file requires a Fabric sign-in.
"""

from __future__ import annotations

import csv
import json
from pathlib import Path

from ossie_fabric.errors import ConversionError

_DESCRIBE_SUFFIXES = {".csv", ".tsv", ".json", ".jsonl"}
_SPARK_NAME = "col_name"
_TSQL_TO_DELTA = {
    "bigint": "bigint",
    "int": "int",
    "integer": "int",
    "smallint": "smallint",
    "tinyint": "tinyint",
    "bit": "boolean",
    "decimal": "decimal",
    "numeric": "decimal",
    "money": "decimal(19,4)",
    "smallmoney": "decimal(10,4)",
    "float": "double",
    "real": "float",
    "date": "date",
    "time": "time",
    "datetime": "timestamp_ntz",
    "datetime2": "timestamp_ntz",
    "smalldatetime": "timestamp_ntz",
    "datetimeoffset": "timestamp",
    "char": "string",
    "varchar": "string",
    "nchar": "string",
    "nvarchar": "string",
    "text": "string",
    "ntext": "string",
    "uniqueidentifier": "string",
    "xml": "string",
    "sql_variant": "string",
    "binary": "binary",
    "varbinary": "binary",
    "image": "binary",
}


def is_describe_file(path: Path) -> bool:
    """True when the path is a DESCRIBE or INFORMATION_SCHEMA export, not a connection file."""
    suffix = path.suffix.lower()
    if suffix in {".csv", ".tsv", ".jsonl"}:
        return True
    if suffix != ".json":
        return False
    text = path.read_text(encoding="utf-8-sig").lstrip()
    return text.startswith("[")


def describe_file_to_document(
    path: Path,
    *,
    table: str | None = None,
    schema: str | None = None,
) -> dict[str, object]:
    """Build a connection document with an embedded catalog. Does not call Fabric."""
    rows = _read_rows(path)
    if not rows:
        raise ConversionError(f"DESCRIBE file '{path}' has no rows.")
    kind = _kind(rows[0])
    if kind == "spark":
        parsed = _parse_spark(rows)
    else:
        parsed = _parse_tsql(rows, table)
    table_name = _one_name(parsed.get("table"), table, "table", path)
    if not table_name:
        raise ConversionError(
            f"DESCRIBE file '{path}' does not name the table. Pass --table."
        )
    schema_name = _one_name(parsed.get("schema"), schema, "schema", path) or "dbo"
    columns = parsed["columns"]
    if not columns:
        raise ConversionError(f"DESCRIBE file '{path}' has no columns.")
    table_doc: dict[str, object] = {
        "name": table_name,
        "schema": schema_name,
        "columns": columns,
    }
    if parsed.get("format"):
        table_doc["format"] = parsed["format"]
    if parsed.get("location"):
        table_doc["location"] = parsed["location"]
    if parsed.get("description"):
        table_doc["description"] = parsed["description"]
    if parsed.get("partition_columns"):
        table_doc["partition_columns"] = parsed["partition_columns"]
    return {
        "api": "fabric-lakehouse",
        "model_name": table_name,
        "catalog": {"tables": [table_doc]},
    }


def _read_rows(path: Path) -> list[dict[str, str]]:
    suffix = path.suffix.lower()
    text = path.read_text(encoding="utf-8-sig")
    if suffix == ".jsonl" or (suffix == ".json" and text.lstrip().startswith("{")):
        return [_object_row(json.loads(line), index) for index, line in enumerate(_nonempty_lines(text), start=1)]
    if suffix == ".json":
        loaded = json.loads(text)
        if not isinstance(loaded, list):
            raise ConversionError(f"DESCRIBE JSON '{path}' must be an array of rows.")
        return [_object_row(item, index) for index, item in enumerate(loaded, start=1)]
    delimiter = "\t" if suffix == ".tsv" or _looks_tab_separated(text) else ","
    reader = csv.DictReader(text.splitlines(), delimiter=delimiter)
    if not reader.fieldnames:
        raise ConversionError(f"DESCRIBE file '{path}' has no header.")
    rows = []
    for item in reader:
        rows.append({_header(key): (value or "").strip() for key, value in item.items() if key})
    return rows


def _parse_spark(rows: list[dict[str, str]]) -> dict[str, object]:
    columns: list[dict[str, object]] = []
    meta: dict[str, str] = {}
    partitions: list[str] = []
    section = "columns"
    for row in rows:
        name = row.get("col_name", "").strip()
        data_type = row.get("data_type", "").strip()
        comment = _comment(row.get("comment"))
        if name.startswith("#"):
            title = name.lower()
            if "partition" in title:
                section = "partition"
            elif "col_name" in title:
                continue
            else:
                section = "meta"
            continue
        if not name and not data_type:
            if columns:
                section = "meta"
            continue
        if section == "columns":
            column: dict[str, object] = {"name": name, "type": data_type or "unknown"}
            if comment:
                column["description"] = comment
            columns.append(column)
            continue
        if section == "partition":
            if name and not name.startswith("#"):
                partitions.append(name)
            continue
        meta[name.lower()] = data_type
    table, schema = _spark_table(meta.get("table") or meta.get("name") or "")
    if not schema and meta.get("database"):
        schema = meta["database"]
    result: dict[str, object] = {"columns": columns, "format": "Delta"}
    if table:
        result["table"] = table
    if schema:
        result["schema"] = schema
    if meta.get("comment"):
        result["description"] = meta["comment"]
    if meta.get("location"):
        result["location"] = meta["location"]
    if partitions:
        result["partition_columns"] = partitions
    return result


def _parse_tsql(rows: list[dict[str, str]], requested_table: str | None) -> dict[str, object]:
    grouped: dict[tuple[str, str], list[dict[str, object]]] = {}
    order: list[tuple[str, str]] = []
    for row in rows:
        table = row.get("table_name", "").strip()
        schema = row.get("table_schema", "").strip()
        key = (schema, table)
        if key not in grouped:
            grouped[key] = []
            order.append(key)
        name = row.get("column_name") or row.get("name") or ""
        if not name.strip():
            continue
        raw_type = row.get("system_type_name") or row.get("data_type") or "unknown"
        column: dict[str, object] = {"name": name.strip(), "type": _tsql_type(row, raw_type)}
        nullable = _nullable(row.get("is_nullable"))
        if nullable is not None:
            column["nullable"] = nullable
        comment = _comment(row.get("comment") or row.get("column_comment"))
        if comment:
            column["description"] = comment
        grouped[key].append(column)
    chosen = _select_table(order, requested_table)
    schema, table = chosen
    result: dict[str, object] = {"columns": grouped[chosen]}
    if table:
        result["table"] = table
    if schema:
        result["schema"] = schema
    return result


def _select_table(order: list[tuple[str, str]], requested: str | None) -> tuple[str, str]:
    named = [item for item in order if item[1]]
    if requested:
        matches = [item for item in named if item[1].lower() == requested.lower()]
        if not matches and named:
            raise ConversionError(
                f"--table {requested} is not in the DESCRIBE file. "
                f"Found {', '.join(sorted({item[1] for item in named}))}."
            )
        if matches:
            return matches[0]
        return ("", requested)
    distinct = {item[1].lower() for item in named}
    if len(distinct) > 1:
        found = ", ".join(sorted({item[1] for item in named}))
        raise ConversionError(f"DESCRIBE file lists more than one table ({found}). Pass --table.")
    if named:
        return named[0]
    return ("", "")


def _kind(row: dict[str, str]) -> str:
    if "is_nullable" in row or "system_type_name" in row or "table_name" in row:
        return "tsql"
    if "col_name" in row:
        return "spark"
    if "column_name" in row and "data_type" in row:
        return "tsql"
    raise ConversionError(
        "Unrecognized DESCRIBE header. Expected Spark columns col_name, data_type, comment "
        "or T-SQL columns COLUMN_NAME, DATA_TYPE, IS_NULLABLE."
    )


def _tsql_type(row: dict[str, str], raw: str) -> str:
    text = raw.strip()
    if not text:
        return "unknown"
    if "(" in text:
        return text
    head = text.lower()
    mapped = _TSQL_TO_DELTA.get(head, text)
    if mapped == "decimal":
        precision = row.get("numeric_precision", "").strip()
        scale = row.get("numeric_scale", "").strip()
        if precision.isdigit() and scale.lstrip("-").isdigit():
            return f"decimal({int(precision)},{int(scale)})"
    return mapped


def _spark_table(value: str) -> tuple[str, str | None]:
    text = value.strip()
    if not text:
        return "", None
    if "." in text:
        schema, table = text.split(".", 1)
        return table.strip(), schema.strip() or None
    return text, None


def _comment(value: str | None) -> str | None:
    if value is None:
        return None
    text = value.strip()
    if not text or text.lower() == "null":
        return None
    return text


def _nullable(value: str | None) -> bool | None:
    if value is None:
        return None
    text = value.strip().lower()
    if text in {"yes", "true", "1", "y"}:
        return True
    if text in {"no", "false", "0", "n"}:
        return False
    return None


def _one_name(found: object, requested: str | None, label: str, path: Path) -> str | None:
    found_text = found.strip() if isinstance(found, str) else ""
    requested_text = requested.strip() if requested else ""
    if found_text and requested_text and found_text.lower() != requested_text.lower():
        raise ConversionError(
            f"--{label} {requested_text} does not match {found_text} in '{path}'."
        )
    return requested_text or found_text or None


def _object_row(item: object, index: int) -> dict[str, str]:
    if not isinstance(item, dict):
        raise ConversionError(f"DESCRIBE row {index} is not an object.")
    return {_header(str(key)): "" if value is None else str(value).strip() for key, value in item.items()}


def _header(name: str) -> str:
    return name.strip().lower().replace(" ", "_")


def _looks_tab_separated(text: str) -> bool:
    header = text.splitlines()[0] if text.splitlines() else ""
    return "\t" in header and "," not in header


def _nonempty_lines(text: str) -> list[str]:
    return [line for line in text.splitlines() if line.strip()]
