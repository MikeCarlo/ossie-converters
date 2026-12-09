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

"""Map a Fabric lakehouse catalog to an Ossie 0.3 document."""

from __future__ import annotations

import re
from typing import Mapping

from ossie_fabric.delta import default_is_time, ossie_datatype, render_delta_type
from ossie_fabric.errors import ConversionError
from ossie_fabric.fabric_api import DEFAULT_SCHEMA, FabricClient, split_table_path
from ossie_fabric.load import ensure_json
from ossie_fabric.model import Catalog, Column, Table
from ossie_fabric.notices import Notice, notice

OSSIE_VERSION = "0.3.0.dev0"
VENDOR_NAME = "FABRIC"
API_NAME = "fabric-lakehouse"

_CONNECTION_KEYS = {
    "api",
    "model_name",
    "model_description",
    "workspace_id",
    "workspace_name",
    "lakehouse_id",
    "lakehouse_name",
    "auth",
    "auth_client_id",
    "auth_tenant_id",
    "auth_mi_client_id",
    "catalog",
    "preserved_extensions",
    "passthrough",
}
_CATALOG_KEYS = {"workspace", "lakehouse", "tables"}
_WORKSPACE_KEYS = {"id", "display_name"}
_LAKEHOUSE_KEYS = {"id", "display_name", "sql_endpoint", "sql_endpoint_status"}
_TABLE_KEYS = {
    "name",
    "schema",
    "type",
    "format",
    "location",
    "columns",
    "partition_columns",
    "description",
}
_COLUMN_KEYS = {"name", "type", "nullable", "description", "is_time"}
_IDENT = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")


def import_connection(
    document: object,
    *,
    client: FabricClient | None = None,
    auth: str | None = None,
    interactive: bool | None = None,
    environ: Mapping[str, str] | None = None,
) -> tuple[dict[str, object], list[Notice]]:
    """Import a connection document. A ``catalog`` key is offline; otherwise ``client`` calls Fabric."""
    if not isinstance(document, dict):
        raise ConversionError("Fabric connection document must be a mapping")
    notices: list[Notice] = []
    _warn_unknown(document, _CONNECTION_KEYS, "connection", notices)
    api = document.get("api", API_NAME)
    if api != API_NAME:
        raise ConversionError(
            f"expected a Fabric connection document with api: {API_NAME}"
            + (f", got {api!r}" if api != API_NAME else "")
        )
    if _looks_like_ossie(document) and "catalog" not in document:
        raise ConversionError(
            "expected a Fabric connection document (api: fabric-lakehouse), not an Ossie model"
        )
    if "catalog" in document:
        catalog = _catalog_from_document(document, notices)
    else:
        if client is None:
            client = FabricClient.from_environment(
                auth=auth or _optional_str(document.get("auth")),
                interactive=interactive,
                environ=environ,
                client_id=_optional_str(document.get("auth_client_id")),
                tenant_id=_optional_str(document.get("auth_tenant_id")),
                mi_client_id=_optional_str(document.get("auth_mi_client_id")),
            )
        catalog = client.load_catalog(
            workspace_id=_optional_str(document.get("workspace_id")),
            workspace_name=_optional_str(document.get("workspace_name")),
            lakehouse_id=_optional_str(document.get("lakehouse_id")),
            lakehouse_name=_optional_str(document.get("lakehouse_name")),
        )
    preserved = _parse_preserved(document.get("preserved_extensions"), notices)
    passthrough = document.get("passthrough")
    ossie, built = catalog_to_ossie(
        catalog,
        model_name=_optional_str(document.get("model_name")),
        model_description=_optional_str(document.get("model_description")),
        preserved=preserved,
        passthrough=passthrough if isinstance(passthrough, dict) else None,
    )
    if passthrough is not None and not isinstance(passthrough, dict):
        notices.append(notice("connection", "ignored passthrough because it is not a mapping"))
    notices.extend(built)
    return ossie, notices


def catalog_to_ossie(
    catalog: Catalog,
    *,
    model_name: str | None,
    model_description: str | None,
    preserved: dict[str, object],
    passthrough: dict[str, object] | None,
) -> tuple[dict[str, object], list[Notice]]:
    """Build one Ossie document from a normalized catalog."""
    if not catalog.tables:
        raise ConversionError("lakehouse has no tables")
    notices: list[Notice] = [notice("model", message) for message in catalog.messages]
    chosen_name = model_name or catalog.lakehouse_name or (catalog.tables[0].name if catalog.tables else "")
    if not chosen_name.strip():
        raise ConversionError("model name is empty")
    if model_description:
        description = model_description
    elif catalog.lakehouse_name and catalog.workspace_name:
        description = (
            f"Tables imported from Microsoft Fabric lakehouse '{catalog.lakehouse_name}' "
            f"in workspace '{catalog.workspace_name}'."
        )
    else:
        described = catalog.tables[0]
        description = (
            f"Columns imported from a Fabric DESCRIBE export of "
            f"'{described.schema}.{described.name}'."
        )
    source_lakehouse = _source_part(catalog.lakehouse_name) if catalog.lakehouse_name else ""
    if catalog.lakehouse_name and source_lakehouse != catalog.lakehouse_name:
        notices.append(
            notice(
                "model",
                f"lakehouse name {catalog.lakehouse_name!r} was written as {source_lakehouse!r} in dataset sources",
            )
        )
    used: set[str] = set()
    datasets: list[dict[str, object]] = []
    for table in catalog.tables:
        dataset_name, rename = _unique_name(table.name, f"{table.schema}_{table.name}", used)
        used.add(dataset_name)
        if rename:
            notices.append(notice(f"datasets.{dataset_name}", rename))
        for message in table.messages:
            notices.append(notice(f"datasets.{dataset_name}", message))
        fields: list[dict[str, object]] = []
        field_names: set[str] = set()
        for column in table.columns:
            field_name, field_rename = _unique_name(column.name, f"{column.name}_2", field_names)
            field_names.add(field_name)
            if field_rename:
                notices.append(notice(f"datasets.{dataset_name}.fields.{field_name}", field_rename))
            datatype = ossie_datatype(column.delta_type)
            if datatype == "Opaque":
                notices.append(
                    notice(
                        f"datasets.{dataset_name}.fields.{field_name}",
                        f"mapped Delta type {column.delta_type} to Opaque",
                    )
                )
            is_time = column.is_time if isinstance(column.is_time, bool) else default_is_time(datatype)
            field: dict[str, object] = {
                "name": field_name,
                "expression": {"sql": _sql_identifier(column.name)},
                "datatype": datatype,
            }
            if column.description:
                field["description"] = column.description
            field["dimension"] = {"is_time": is_time}
            field_data: dict[str, object] = {"delta_type": column.delta_type}
            if isinstance(column.nullable, bool):
                field_data["nullable"] = column.nullable
            if field_name != column.name:
                field_data["column_name"] = column.name
            field["nonportable_extensions"] = [{"vendor_name": VENDOR_NAME, "data": field_data}]
            _attach_preserved(field, preserved, ("fields", dataset_name, field_name))
            fields.append(field)
        schema_name = _source_part(table.schema) or DEFAULT_SCHEMA
        physical = _source_part(table.name)
        source = f"{source_lakehouse}.{schema_name}.{physical}" if source_lakehouse else f"{schema_name}.{physical}"
        dataset: dict[str, object] = {
            "name": dataset_name,
            "source": source,
        }
        if table.description:
            dataset["description"] = table.description
        if fields:
            dataset["fields"] = fields
        dataset_data: dict[str, object] = {
            "schema": table.schema or DEFAULT_SCHEMA,
            "table_name": table.name,
        }
        if table.table_type:
            dataset_data["table_type"] = table.table_type
        if table.format:
            dataset_data["format"] = table.format
        if table.location:
            dataset_data["location"] = table.location
        if table.partition_columns:
            dataset_data["partition_columns"] = list(table.partition_columns)
        if table.shortcut:
            dataset_data["shortcut"] = table.shortcut
        dataset["nonportable_extensions"] = [{"vendor_name": VENDOR_NAME, "data": dataset_data}]
        _attach_preserved(dataset, preserved, ("datasets", dataset_name))
        datasets.append(dataset)
    model_data: dict[str, object] = {}
    if catalog.workspace_id:
        model_data["workspace_id"] = catalog.workspace_id
    if catalog.workspace_name:
        model_data["workspace_name"] = catalog.workspace_name
    if catalog.lakehouse_id:
        model_data["lakehouse_id"] = catalog.lakehouse_id
    if catalog.lakehouse_name:
        model_data["lakehouse_name"] = catalog.lakehouse_name
    if catalog.sql_endpoint:
        model_data["sql_endpoint"] = catalog.sql_endpoint
    if catalog.sql_endpoint_status:
        model_data["sql_endpoint_status"] = catalog.sql_endpoint_status
    ossie: dict[str, object] = {
        "version": OSSIE_VERSION,
        "name": chosen_name,
        "description": description,
        "datasets": datasets,
        "relationships": [],
        "metrics": [],
    }
    if model_data:
        ossie["nonportable_extensions"] = [{"vendor_name": VENDOR_NAME, "data": model_data}]
    _attach_preserved(ossie, preserved, ("model",))
    if passthrough:
        _apply_passthrough(ossie, passthrough, notices)
    ensure_json(ossie, "Ossie document")
    return ossie, notices


def _catalog_from_document(document: Mapping[str, object], notices: list[Notice]) -> Catalog:
    raw = document.get("catalog")
    if not isinstance(raw, dict):
        raise ConversionError("catalog must be a mapping")
    _warn_unknown(raw, _CATALOG_KEYS, "catalog", notices)
    workspace = raw.get("workspace") if isinstance(raw.get("workspace"), dict) else {}
    lakehouse = raw.get("lakehouse") if isinstance(raw.get("lakehouse"), dict) else {}
    if isinstance(workspace, dict):
        _warn_unknown(workspace, _WORKSPACE_KEYS, "catalog.workspace", notices)
    if isinstance(lakehouse, dict):
        _warn_unknown(lakehouse, _LAKEHOUSE_KEYS, "catalog.lakehouse", notices)
    workspace_id = _text(workspace.get("id")) or _text(document.get("workspace_id"))
    lakehouse_id = _text(lakehouse.get("id")) or _text(document.get("lakehouse_id"))
    workspace_id = workspace_id or ""
    lakehouse_id = lakehouse_id or ""
    workspace_name = (
        _text(workspace.get("display_name")) or _text(document.get("workspace_name")) or workspace_id
    )
    lakehouse_name = (
        _text(lakehouse.get("display_name")) or _text(document.get("lakehouse_name")) or lakehouse_id
    )
    tables_raw = raw.get("tables")
    if not isinstance(tables_raw, list):
        raise ConversionError("catalog.tables must be a list")
    tables: list[Table] = []
    for index, item in enumerate(tables_raw):
        if not isinstance(item, dict):
            raise ConversionError(f"catalog.tables[{index}] must be a mapping")
        tables.append(_table_from_snapshot(item, notices))
    if not tables:
        raise ConversionError("lakehouse has no tables")
    return Catalog(
        workspace_id=workspace_id,
        workspace_name=workspace_name,
        lakehouse_id=lakehouse_id,
        lakehouse_name=lakehouse_name,
        tables=tuple(tables),
        sql_endpoint=_text(lakehouse.get("sql_endpoint")),
        sql_endpoint_status=_text(lakehouse.get("sql_endpoint_status")),
    )


def _table_from_snapshot(item: Mapping[str, object], notices: list[Notice]) -> Table:
    _warn_unknown(item, _TABLE_KEYS, "catalog.tables", notices)
    api_name = _text(item.get("name"))
    if not api_name:
        raise ConversionError("a catalog table is missing name")
    location = _text(item.get("location"))
    explicit_schema = _text(item.get("schema"))
    derived_schema, derived_name = split_table_path(location, api_name)
    schema = explicit_schema or derived_schema or DEFAULT_SCHEMA
    table_name = derived_name or api_name
    columns: list[Column] = []
    raw_columns = item.get("columns", [])
    if raw_columns is None:
        raw_columns = []
    if not isinstance(raw_columns, list):
        raise ConversionError(f"columns for table {api_name!r} must be a list")
    for column in raw_columns:
        if not isinstance(column, dict):
            notices.append(notice(f"tables.{schema}.{table_name}", "skipped a column that is not a mapping"))
            continue
        _warn_unknown(column, _COLUMN_KEYS, f"tables.{schema}.{table_name}", notices)
        name = _text(column.get("name"))
        if not name:
            notices.append(notice(f"tables.{schema}.{table_name}", "skipped a column with no name"))
            continue
        nullable = column.get("nullable") if isinstance(column.get("nullable"), bool) else None
        is_time = column.get("is_time") if isinstance(column.get("is_time"), bool) else None
        columns.append(
            Column(
                name=name,
                delta_type=render_delta_type(column.get("type", "unknown")),
                nullable=nullable,
                description=_text(column.get("description")),
                is_time=is_time,
            )
        )
    messages: list[str] = []
    table_format = _text(item.get("format"))
    if table_format and table_format.casefold() != "delta" and not columns:
        messages.append(f"table format {table_format!r} is not Delta; no columns were read")
    partition_raw = item.get("partition_columns", [])
    partition = [part for part in partition_raw if isinstance(part, str)] if isinstance(partition_raw, list) else []
    return Table(
        name=table_name,
        schema=schema,
        columns=tuple(columns),
        format=table_format,
        table_type=_text(item.get("type")),
        location=location,
        partition_columns=tuple(partition),
        description=_text(item.get("description")),
        messages=tuple(messages),
    )


def _apply_passthrough(ossie: dict[str, object], passthrough: Mapping[str, object], notices: list[Notice]) -> None:
    known = {
        "relationships",
        "metrics",
        "dataset_metrics",
        "ai_context",
        "dataset_ai_context",
        "field_ai_context",
        "field_label",
        "field_display_name",
        "primary_keys",
        "unique_keys",
    }
    _warn_unknown(passthrough, known, "passthrough", notices)
    relationships = passthrough.get("relationships")
    if isinstance(relationships, list):
        ossie["relationships"] = ensure_json(relationships, "passthrough.relationships")
    metrics = passthrough.get("metrics")
    if isinstance(metrics, list):
        ossie["metrics"] = ensure_json(metrics, "passthrough.metrics")
    ai_context = passthrough.get("ai_context")
    if ai_context is not None:
        ossie["ai_context"] = ensure_json(ai_context, "passthrough.ai_context")
    datasets = ossie.get("datasets")
    if not isinstance(datasets, list):
        return
    by_name = {dataset.get("name"): dataset for dataset in datasets if isinstance(dataset, dict)}
    _apply_dataset_map(by_name, passthrough.get("dataset_metrics"), "metrics", notices)
    _apply_dataset_map(by_name, passthrough.get("dataset_ai_context"), "ai_context", notices)
    _apply_dataset_map(by_name, passthrough.get("primary_keys"), "primary_key", notices)
    _apply_dataset_map(by_name, passthrough.get("unique_keys"), "unique_keys", notices)
    _apply_field_map(by_name, passthrough.get("field_ai_context"), "ai_context", notices)
    _apply_field_map(by_name, passthrough.get("field_label"), "label", notices)
    _apply_field_map(by_name, passthrough.get("field_display_name"), "display_name", notices)


def _apply_dataset_map(
    datasets: Mapping[object, dict[str, object]],
    raw: object,
    key: str,
    notices: list[Notice],
) -> None:
    if not isinstance(raw, dict):
        return
    for name, value in raw.items():
        dataset = datasets.get(name)
        if not isinstance(name, str) or dataset is None:
            notices.append(notice("passthrough", f"ignored {key} for unknown dataset {name!r}"))
            continue
        dataset[key] = ensure_json(value, f"passthrough {key}")


def _apply_field_map(
    datasets: Mapping[object, dict[str, object]],
    raw: object,
    key: str,
    notices: list[Notice],
) -> None:
    if not isinstance(raw, dict):
        return
    for dataset_name, fields in raw.items():
        dataset = datasets.get(dataset_name)
        if not isinstance(dataset_name, str) or not isinstance(dataset, dict) or not isinstance(fields, dict):
            notices.append(notice("passthrough", f"ignored {key} for unknown dataset {dataset_name!r}"))
            continue
        declared = dataset.get("fields")
        if not isinstance(declared, list):
            continue
        by_field = {field.get("name"): field for field in declared if isinstance(field, dict)}
        for field_name, value in fields.items():
            field = by_field.get(field_name)
            if not isinstance(field_name, str) or not isinstance(field, dict):
                notices.append(
                    notice(
                        "passthrough",
                        f"ignored {key} for unknown field {dataset_name}.{field_name}",
                    )
                )
                continue
            field[key] = ensure_json(value, f"passthrough {key}")


def _parse_preserved(raw: object, notices: list[Notice]) -> dict[str, object]:
    if raw is None:
        return {}
    if not isinstance(raw, dict):
        raise ConversionError("preserved_extensions must be a mapping")
    cleaned = ensure_json(raw, "preserved_extensions")
    if not isinstance(cleaned, dict):
        return {}
    return cleaned


def _attach_preserved(node: dict[str, object], preserved: Mapping[str, object], path: tuple[str, ...]) -> None:
    current: object = preserved
    for part in path:
        if not isinstance(current, dict):
            return
        current = current.get(part)
    if not isinstance(current, list):
        return
    extensions = node.setdefault("nonportable_extensions", [])
    if not isinstance(extensions, list):
        return
    for item in current:
        if not isinstance(item, dict):
            continue
        if item.get("vendor_name") == VENDOR_NAME:
            continue
        if isinstance(item.get("vendor_name"), str) and isinstance(item.get("data"), dict):
            extensions.append({"vendor_name": item["vendor_name"], "data": item["data"]})


def _unique_name(preferred: str, alternate: str, used: set[str]) -> tuple[str, str | None]:
    if preferred not in used:
        return preferred, None
    candidate = alternate if alternate not in used else preferred
    if candidate in used:
        suffix = 2
        while f"{preferred}_{suffix}" in used:
            suffix += 1
        candidate = f"{preferred}_{suffix}"
    return candidate, f"renamed from {preferred!r} to {candidate!r} because that name was already used"


def _sql_identifier(name: str) -> str:
    if _IDENT.fullmatch(name):
        return name
    return '"' + name.replace('"', '""') + '"'


def _source_part(name: str) -> str:
    cleaned = re.sub(r"\s+", "_", name.strip())
    return cleaned or "unknown"


def _warn_unknown(raw: Mapping[str, object], known: set[str], scope: str, notices: list[Notice]) -> None:
    extra = sorted(key for key in raw if key not in known)
    if extra:
        notices.append(notice(scope, "ignored unknown keys " + ", ".join(extra)))


def _looks_like_ossie(document: Mapping[str, object]) -> bool:
    return "version" in document and "datasets" in document and "catalog" not in document and "api" not in document


def _optional_str(value: object) -> str | None:
    return _text(value)


def _text(value: object) -> str | None:
    if isinstance(value, str):
        stripped = value.strip()
        return stripped or None
    return None

