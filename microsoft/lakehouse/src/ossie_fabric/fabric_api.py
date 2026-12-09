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

"""Fabric REST and OneLake DFS calls used to list lakehouse tables and read Delta schemas.

Only ``https://api.fabric.microsoft.com`` and ``https://onelake.dfs.fabric.microsoft.com``
are contacted. A table location on any other host is not fetched, so a catalog cannot
redirect the OneLake bearer token. Shortcut targets are read from the OneLake
shortcuts API. A failed shortcuts call does not fail the import.
"""

from __future__ import annotations

import os
import sys
import urllib.parse
from collections.abc import Mapping

from ossie_fabric.auth import (
    FABRIC_SCOPE,
    ONELAKE_SCOPE,
    AzureTokenProvider,
    TokenProvider,
    build_credential,
    resolve_auth,
)
from ossie_fabric.delta import (
    MAX_SCHEMA_COMMITS,
    columns_from_metadata,
    commit_versions,
    delta_file_url,
    delta_log_directory_url,
    has_parquet_checkpoint,
    metadata_from_commit,
    versions_to_scan,
)
from ossie_fabric.errors import ApiError, ConversionError
from ossie_fabric.http import HttpResponse, Transport, UrllibTransport, api_error, decode_json, public_url
from ossie_fabric.model import Catalog, Column, Table
from ossie_fabric.shortcuts import match_shortcuts, target_item_from_payload

FABRIC_API = "https://api.fabric.microsoft.com/v1"
FABRIC_HOST = "api.fabric.microsoft.com"
ONELAKE_HOST = "onelake.dfs.fabric.microsoft.com"
DEFAULT_SCHEMA = "dbo"
_PAGE_LIMIT = 100
_COMMIT_RANGE = "bytes=0-1048575"
_TABLE_FIELDS = {"name", "location", "format", "type"}


class FabricClient:
    """Lists workspaces, lakehouses, tables, and shortcuts, and reads Delta JSON commits."""

    def __init__(self, transport: Transport, tokens: TokenProvider) -> None:
        self._transport = transport
        self._tokens = tokens

    @classmethod
    def from_environment(
        cls,
        *,
        auth: str | None = None,
        interactive: bool | None = None,
        environ: Mapping[str, str] | None = None,
        client_id: str | None = None,
        tenant_id: str | None = None,
        mi_client_id: str | None = None,
    ) -> FabricClient:
        """Build a client for the selected Entra auth mode. Does not log tokens."""
        env = os.environ if environ is None else environ
        if interactive is None:
            interactive = sys.stdin.isatty()
        kind = resolve_auth(auth, env, interactive=interactive)
        credential = build_credential(
            kind,
            env,
            client_id=client_id,
            tenant_id=tenant_id,
            mi_client_id=mi_client_id,
        )
        return cls(UrllibTransport(), AzureTokenProvider(credential))

    def load_catalog(
        self,
        *,
        workspace_id: str | None,
        workspace_name: str | None,
        lakehouse_id: str | None,
        lakehouse_name: str | None,
    ) -> Catalog:
        """Resolve ids, list every table, and attach columns read from ``_delta_log``.

        Shortcut sources are attached when the shortcuts API succeeds. A failure
        there becomes a catalog message and the tables are still returned.
        """
        workspace_id, workspace_name = self._resolve_workspace(workspace_id, workspace_name)
        lakehouse_id, lakehouse_name = self._resolve_lakehouse(
            workspace_id, lakehouse_id, lakehouse_name
        )
        lakehouse = self.get_lakehouse(workspace_id, lakehouse_id)
        display = lakehouse.get("displayName")
        if isinstance(display, str) and display.strip():
            lakehouse_name = display.strip()
        sql_endpoint, sql_status = _sql_endpoint(lakehouse)
        raw_tables = self.list_tables(workspace_id, lakehouse_id)
        tables: list[Table] = []
        for raw in raw_tables:
            tables.append(self._table_from_api(raw))
        if not tables:
            raise ConversionError("lakehouse has no tables")
        messages: list[str] = []
        try:
            raw_shortcuts = self.list_shortcuts(workspace_id, lakehouse_id)
        except ApiError as exc:
            messages.append(
                "OneLake shortcuts were not read "
                f"({exc}); tables were imported without shortcut sources"
            )
        else:
            tables, links = match_shortcuts(
                tables,
                raw_shortcuts,
                known_item=_known_lakehouse_item(lakehouse, workspace_id, lakehouse_id, lakehouse_name),
            )
            messages.extend(self._apply_target_items(links))
        return Catalog(
            workspace_id=workspace_id,
            workspace_name=workspace_name or workspace_id,
            lakehouse_id=lakehouse_id,
            lakehouse_name=lakehouse_name or lakehouse_id,
            tables=tuple(tables),
            sql_endpoint=sql_endpoint,
            sql_endpoint_status=sql_status,
            messages=tuple(messages),
        )

    def find_workspace(self, name: str) -> tuple[str, str]:
        items = self._pages(f"{FABRIC_API}/workspaces")
        return _match_name(items, name, "workspace")

    def find_lakehouse(self, workspace_id: str, name: str) -> tuple[str, str]:
        items = self._pages(f"{FABRIC_API}/workspaces/{_path_id(workspace_id)}/lakehouses")
        return _match_name(items, name, "lakehouse")

    def get_lakehouse(self, workspace_id: str, lakehouse_id: str) -> dict[str, object]:
        url = (
            f"{FABRIC_API}/workspaces/{_path_id(workspace_id)}/lakehouses/{_path_id(lakehouse_id)}"
        )
        payload = self._get_json(url, FABRIC_SCOPE)
        if not isinstance(payload, dict):
            raise ApiError(f"Lakehouse response was not an object for {public_url(url)}")
        return payload

    def list_tables(self, workspace_id: str, lakehouse_id: str) -> list[dict[str, object]]:
        url = (
            f"{FABRIC_API}/workspaces/{_path_id(workspace_id)}"
            f"/lakehouses/{_path_id(lakehouse_id)}/tables?maxResults=100"
        )
        return self._pages(url)

    def list_shortcuts(self, workspace_id: str, item_id: str) -> list[dict[str, object]]:
        """List shortcuts on a lakehouse item. The lakehouse id is the item id."""
        url = (
            f"{FABRIC_API}/workspaces/{_path_id(workspace_id)}"
            f"/items/{_path_id(item_id)}/shortcuts"
        )
        return self._pages(url)

    def _apply_target_items(self, links: list[tuple[dict[str, object], str, str]]) -> list[str]:
        """Read each distinct OneLake target item once. Failures are notices, not import errors.

        The shortcuts payload names ``workspaceId`` and ``itemId`` but not the item
        type. ``GET .../items/{itemId}`` is the read that distinguishes a lakehouse
        from a mirrored Azure Databricks catalog. The type-specific mirror API is
        not called.
        """
        notes: list[str] = []
        cache: dict[tuple[str, str], tuple[dict[str, object] | None, str | None]] = {}
        for record, workspace_id, item_id in links:
            key = (workspace_id.casefold(), item_id.casefold())
            if key not in cache:
                cache[key] = self._read_target_item(workspace_id, item_id)
            info, err = cache[key]
            if info is not None:
                record["target_item"] = dict(info)
            elif err and err not in notes:
                notes.append(err)
        return notes

    def _read_target_item(
        self,
        workspace_id: str,
        item_id: str,
    ) -> tuple[dict[str, object] | None, str | None]:
        where = f"shortcut target item {item_id} in workspace {workspace_id}"
        try:
            url = f"{FABRIC_API}/workspaces/{_path_id(workspace_id)}/items/{_path_id(item_id)}"
            payload = self._get_json(url, FABRIC_SCOPE)
        except (ApiError, ConversionError) as exc:
            return None, f"{where} was not read ({exc}); shortcut sources omit its type"
        if not isinstance(payload, dict):
            return None, f"{where} response was not an object; shortcut sources omit its type"
        info = target_item_from_payload(payload)
        if info is None:
            return None, f"{where} did not include a type; shortcut sources omit its type"
        return info, None

    def _resolve_workspace(self, workspace_id: str | None, workspace_name: str | None) -> tuple[str, str]:
        if workspace_id:
            if workspace_name:
                return workspace_id, workspace_name
            payload = self._get_json(f"{FABRIC_API}/workspaces/{_path_id(workspace_id)}", FABRIC_SCOPE)
            display = payload.get("displayName") if isinstance(payload, dict) else None
            if isinstance(display, str) and display.strip():
                return workspace_id, display.strip()
            return workspace_id, workspace_id
        if not workspace_name:
            raise ConversionError("connection needs workspace_id or workspace_name")
        return self.find_workspace(workspace_name)

    def _resolve_lakehouse(
        self,
        workspace_id: str,
        lakehouse_id: str | None,
        lakehouse_name: str | None,
    ) -> tuple[str, str | None]:
        if lakehouse_id:
            return lakehouse_id, lakehouse_name
        if not lakehouse_name:
            raise ConversionError("connection needs lakehouse_id or lakehouse_name")
        found_id, found_name = self.find_lakehouse(workspace_id, lakehouse_name)
        return found_id, found_name

    def _table_from_api(self, raw: Mapping[str, object]) -> Table:
        name = raw.get("name")
        location = raw.get("location") if isinstance(raw.get("location"), str) else None
        table_format = raw.get("format") if isinstance(raw.get("format"), str) else None
        table_type = raw.get("type") if isinstance(raw.get("type"), str) else None
        schema, table_name = split_table_path(location, name if isinstance(name, str) else "")
        if not table_name:
            raise ConversionError("Fabric returned a table with no name")
        schema = schema or DEFAULT_SCHEMA
        messages: list[str] = []
        extra = sorted(set(raw) - _TABLE_FIELDS)
        if extra:
            messages.append("ignored table fields " + ", ".join(extra))
        columns: tuple[Column, ...] = ()
        partition: tuple[str, ...] = ()
        if table_format and table_format.casefold() != "delta":
            messages.append(f"table format {table_format!r} is not Delta; no columns were read")
        else:
            read_columns, read_partition, read_messages = self.read_delta(location)
            columns = tuple(read_columns)
            partition = tuple(read_partition)
            messages.extend(read_messages)
        return Table(
            name=table_name,
            schema=schema,
            columns=columns,
            format=table_format,
            table_type=table_type,
            location=location,
            partition_columns=partition,
            messages=tuple(messages),
        )

    def read_delta(self, location: str | None) -> tuple[list[Column], list[str], list[str]]:
        """Read the newest JSON ``schemaString`` for one table. Never calls a non-OneLake host."""
        if not location:
            return [], [], ["table has no location; no columns were read"]
        directory = delta_log_directory_url(location)
        if directory is None:
            return [], [], ["table location is not an OneLake abfss path; no columns were read"]
        try:
            names = self._list_paths(directory)
        except ApiError as exc:
            if exc.status == 404:
                return [], [], ["Delta log was not found; no columns were read"]
            raise
        versions = commit_versions(names)
        if not versions:
            message = "Delta log has no JSON commits"
            if has_parquet_checkpoint(names):
                message += (
                    "; a parquet checkpoint may hold the schema, and this converter does not read parquet"
                )
            return [], [], [message + "; no columns were read"]
        scanned, stale_possible = versions_to_scan(versions, MAX_SCHEMA_COMMITS)
        found_version: int | None = None
        found_meta: dict[str, object] | None = None
        messages: list[str] = []
        for version in scanned:
            listed = _listed_commit(names, version)
            if listed is None:
                continue
            file_url = delta_file_url(location, listed)
            if file_url is None:
                messages.append(f"skipped Delta commit {version} because its path is not OneLake")
                continue
            try:
                body = self._read_bytes(file_url)
                meta = metadata_from_commit(body)
            except (ApiError, ValueError) as exc:
                if isinstance(exc, ApiError) and exc.status != 404:
                    raise
                messages.append(f"skipped unreadable Delta commit {version}")
                continue
            if meta is None:
                continue
            try:
                columns_from_metadata(meta)
            except ValueError:
                messages.append(f"ignored an invalid schemaString in Delta commit {version}")
                continue
            found_version = version
            found_meta = meta
            break
        if found_meta is None or found_version is None:
            messages.append("no schemaString in the Delta JSON commits that were scanned; no columns were read")
            return [], [], messages
        if stale_possible and found_version == versions[-1]:
            messages.append(
                f"schema was read from Delta commit {found_version}; only the newest "
                f"{MAX_SCHEMA_COMMITS} JSON commits and the oldest commit were scanned, "
                "so a later schema change may be missing"
            )
        try:
            columns, partition = columns_from_metadata(found_meta)
        except ValueError as exc:
            messages.append(f"could not parse Delta schema: {exc}")
            return [], [], messages
        return columns, partition, messages

    def _pages(self, url: str) -> list[dict[str, object]]:
        items: list[dict[str, object]] = []
        seen: set[str] = set()
        for _ in range(_PAGE_LIMIT):
            if url in seen:
                raise ApiError("Fabric API repeated a continuation page")
            seen.add(url)
            payload = self._get_json(url, FABRIC_SCOPE)
            if not isinstance(payload, dict):
                raise ApiError(f"Fabric API returned a non-object from {public_url(url)}")
            batch = payload.get("value", payload.get("data", []))
            if not isinstance(batch, list):
                raise ApiError(f"Fabric API page was not a list from {public_url(url)}")
            items.extend(item for item in batch if isinstance(item, dict))
            nxt = _next_page(url, payload)
            if nxt is None:
                return items
            self._check_url(nxt, FABRIC_SCOPE)
            url = nxt
        raise ApiError("Fabric API returned more than 100 pages")

    def _list_paths(self, directory_url: str) -> list[str]:
        names: list[str] = []
        seen: set[str] = set()
        continuation: str | None = None
        for _ in range(_PAGE_LIMIT):
            extra = {"x-ms-continuation": continuation} if continuation else None
            response = self._get(directory_url, ONELAKE_SCOPE, extra)
            payload = decode_json(response.body, directory_url)
            if not isinstance(payload, dict) or not isinstance(payload.get("paths"), list):
                raise ApiError(f"OneLake directory listing was not a paths array for {public_url(directory_url)}")
            for item in payload["paths"]:
                if isinstance(item, dict) and isinstance(item.get("name"), str):
                    names.append(item["name"])
            continuation = response.headers.get("x-ms-continuation")
            if not continuation or continuation in seen:
                return names
            seen.add(continuation)
        raise ApiError("OneLake directory listing returned more than 100 pages")

    def _read_bytes(self, url: str) -> bytes:
        response = self._get(url, ONELAKE_SCOPE, {"Range": _COMMIT_RANGE})
        if response.status not in (200, 206):
            raise api_error(response, url)
        return response.body

    def _get_json(self, url: str, scope: str) -> object:
        response = self._get(url, scope, None)
        return decode_json(response.body, url)

    def _get(self, url: str, scope: str, extra: dict[str, str] | None) -> HttpResponse:
        self._check_url(url, scope)
        token = self._tokens.token(scope)
        headers = {
            "Authorization": f"Bearer {token}",
            "Accept": "application/json",
        }
        if scope == ONELAKE_SCOPE:
            headers["x-ms-version"] = "2023-11-03"
        if extra:
            headers.update(extra)
        response = self._transport.request("GET", url, headers)
        if response.status >= 400:
            raise api_error(response, url, token)
        return response

    def _check_url(self, url: str, scope: str) -> None:
        parts = urllib.parse.urlsplit(url)
        host = (parts.hostname or "").lower()
        if parts.scheme != "https":
            raise ApiError(f"Refusing non-HTTPS URL {public_url(url)}")
        if scope == FABRIC_SCOPE and host != FABRIC_HOST:
            raise ApiError(f"Refusing Fabric API URL outside {FABRIC_HOST}")
        if scope == ONELAKE_SCOPE and host != ONELAKE_HOST:
            raise ApiError(f"Refusing OneLake URL outside {ONELAKE_HOST}")


def split_table_path(location: str | None, api_name: str) -> tuple[str | None, str]:
    """Return ``(schema or None, table)``. A location under ``Tables/`` wins over the API name."""
    table = api_name.strip()
    schema: str | None = None
    if "/" in table:
        schema, table = table.split("/", 1)
        table = table.strip()
        schema = schema.strip() or None
    if location:
        marker = "/Tables/"
        index = location.find(marker)
        if index >= 0:
            tail = [part for part in location[index + len(marker) :].split("/") if part]
            if len(tail) == 1:
                table = tail[0]
                schema = None
            elif len(tail) >= 2:
                schema = tail[-2]
                table = tail[-1]
    return schema, table


def _match_name(items: list[dict[str, object]], name: str, label: str) -> tuple[str, str]:
    target = name.casefold()
    matches = [item for item in items if str(item.get("displayName", "")).casefold() == target]
    if not matches:
        raise ConversionError(f"no {label} named {name!r}")
    if len(matches) > 1:
        raise ConversionError(f"{len(matches)} {label}s are named {name!r}")
    item_id = matches[0].get("id")
    if not isinstance(item_id, str) or not item_id.strip():
        raise ConversionError(f"{label} {name!r} has no id")
    display = matches[0].get("displayName")
    found = display.strip() if isinstance(display, str) and display.strip() else name
    return item_id, found


def _known_lakehouse_item(
    lakehouse: Mapping[str, object],
    workspace_id: str,
    lakehouse_id: str,
    lakehouse_name: str | None,
) -> dict[str, object]:
    """Item identity for shortcuts that point back at the lakehouse being imported."""
    raw_type = lakehouse.get("type")
    item_type = raw_type.strip() if isinstance(raw_type, str) and raw_type.strip() else "Lakehouse"
    known: dict[str, object] = {
        "type": item_type,
        "id": lakehouse_id,
        "workspace_id": workspace_id,
    }
    display = lakehouse.get("displayName")
    if isinstance(display, str) and display.strip():
        known["display_name"] = display.strip()
    elif lakehouse_name and lakehouse_name != lakehouse_id:
        known["display_name"] = lakehouse_name
    return known


def _sql_endpoint(lakehouse: Mapping[str, object]) -> tuple[str | None, str | None]:
    properties = lakehouse.get("properties")
    if not isinstance(properties, dict):
        return None, None
    sql = properties.get("sqlEndpointProperties")
    if not isinstance(sql, dict):
        return None, None
    endpoint = sql.get("connectionString")
    status = sql.get("provisioningStatus")
    endpoint_text = endpoint.strip() if isinstance(endpoint, str) else ""
    if not endpoint_text or _looks_secret(endpoint_text):
        endpoint_text = ""
    status_text = status.strip() if isinstance(status, str) and status.strip() else None
    return (endpoint_text or None), status_text


def _looks_secret(value: str) -> bool:
    folded = value.casefold()
    return any(token in folded for token in ("password", "accountkey", "bearer", "secret"))


def _next_page(current: str, payload: Mapping[str, object]) -> str | None:
    uri = payload.get("continuationUri")
    if isinstance(uri, str) and uri.strip():
        return uri.strip()
    token = payload.get("continuationToken")
    if not isinstance(token, str) or not token:
        return None
    parts = urllib.parse.urlsplit(current)
    query = dict(urllib.parse.parse_qsl(parts.query, keep_blank_values=True))
    query["continuationToken"] = token
    return urllib.parse.urlunsplit((parts.scheme, parts.netloc, parts.path, urllib.parse.urlencode(query), ""))


def _listed_commit(names: list[str], version: int) -> str | None:
    suffix = f"/{version}.json"
    padded = f"/{version:020d}.json"
    for name in names:
        if name.endswith(suffix) or name.endswith(padded) or name in {f"{version}.json", f"{version:020d}.json"}:
            return name
    return None


def _path_id(value: str) -> str:
    if not value or "/" in value or value in (".", "..") or "\\" in value:
        raise ConversionError(f"invalid Fabric id {value!r}")
    return urllib.parse.quote(value, safe="")
