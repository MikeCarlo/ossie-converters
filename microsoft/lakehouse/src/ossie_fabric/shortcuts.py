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

"""Match Fabric shortcut listings to lakehouse tables.

A table shortcut's ``path`` plus ``name`` is the OneLake path of that table
(``Tables/{table}`` or ``Tables/{schema}/{table}``). A schema shortcut is an
ancestor of those tables; the remainder is stored as ``relative_path``.
Target fields that look like credentials are dropped. ``connectionId`` is an
id, not a secret, and is kept.
"""

from __future__ import annotations

import math
from collections.abc import Mapping, Sequence
from dataclasses import replace

from ossie_fabric.model import Table

# Same default as fabric_api.DEFAULT_SCHEMA. A flat table lives at Tables/{table}, not Tables/dbo/{table}.
_DEFAULT_SCHEMA = "dbo"
_SECRET_KEYS = (
    "password",
    "secret",
    "token",
    "accountkey",
    "credential",
    "accesskey",
    "clientsecret",
    "privatekey",
    "authorization",
    "signature",
    "sas",
)
_SECRET_VALUES = (
    "password=",
    "accountkey=",
    "sharedaccesssignature",
    "sig=",
    "secret=",
    "bearer ",
)
_NO_TARGET = "shortcut has no target"
_DROPPED_SECRET = "omitted shortcut fields that looked like secrets"
_AMBIGUOUS = "more than one shortcut matched this table; shortcut source was not stored"
_UNMATCHED = "table type is External and no shortcut matched its path"
_NO_ITEM_ID = "OneLake shortcut target has no workspace id or item id; item type was not read"

_DROP = object()


def match_shortcuts(
    tables: Sequence[Table],
    raw_shortcuts: Sequence[object],
    *,
    known_item: Mapping[str, object] | None = None,
) -> tuple[list[Table], list[tuple[dict[str, object], str, str]]]:
    """Attach a shortcut object to each matching table.

    The returned links are ``(shortcut record, workspace id, item id)`` for
    OneLake targets that still need an item read. A target that is the
    lakehouse being imported is filled from ``known_item`` and is not linked.
    """
    indexed: dict[tuple[str, ...], list[tuple[Mapping[str, object], tuple[str, ...]]]] = {}
    for raw in raw_shortcuts:
        if not isinstance(raw, Mapping):
            continue
        parts = _shortcut_parts(raw)
        if parts is None:
            continue
        indexed.setdefault(_fold(parts), []).append((raw, parts))

    updated: list[Table] = []
    links: list[tuple[dict[str, object], str, str]] = []
    for table in tables:
        table_parts = _table_parts(table)
        chosen, relative, ambiguous = _choose(indexed, table_parts, external=_is_external(table))
        if ambiguous:
            updated.append(_with(table, (_AMBIGUOUS,), None))
            continue
        if chosen is None:
            if _is_external(table):
                updated.append(_with(table, (_UNMATCHED,), None))
            else:
                updated.append(table)
            continue
        record, notes = _shortcut_record(chosen, relative)
        if record is None:
            updated.append(_with(table, notes, None))
            continue
        ref = _onelake_ref(record.get("target"))
        if ref is not None:
            workspace_id, item_id = ref
            known = _known_match(workspace_id, item_id, known_item)
            if known is not None:
                record["target_item"] = known
            else:
                links.append((record, workspace_id, item_id))
        elif _is_onelake_target(record.get("target")):
            notes = notes + (_NO_ITEM_ID,)
        updated.append(_with(table, notes, record))
    return updated, links


def target_item_from_payload(payload: Mapping[str, object]) -> dict[str, object] | None:
    """Fabric item fields worth keeping. Description and other properties are left out.

    ``display_name`` is the Fabric item's display name. It is not a Databricks
    workspace name, and this function does not add one.
    """
    item_type = _public_text(payload.get("type"))
    if item_type is None:
        return None
    record: dict[str, object] = {"type": item_type}
    item_id = _public_text(payload.get("id"))
    if item_id is not None:
        record["id"] = item_id
    workspace_id = _public_text(payload.get("workspaceId"))
    if workspace_id is not None:
        record["workspace_id"] = workspace_id
    display_name = _public_text(payload.get("displayName"))
    if display_name is not None:
        record["display_name"] = display_name
    return record


def _choose(
    indexed: Mapping[tuple[str, ...], Sequence[tuple[Mapping[str, object], tuple[str, ...]]]],
    table_parts: tuple[str, ...],
    *,
    external: bool,
) -> tuple[Mapping[str, object] | None, tuple[str, ...], bool]:
    """Return the shortcut, the unmatched tail, and whether the match was ambiguous."""
    exact = list(indexed.get(_fold(table_parts), ()))
    if len(exact) > 1:
        return None, (), True
    if len(exact) == 1:
        return exact[0][0], (), False
    if not external:
        return None, (), False
    table_key = _fold(table_parts)
    best_len = -1
    best: list[tuple[Mapping[str, object], tuple[str, ...]]] = []
    for key, items in indexed.items():
        if 0 < len(key) < len(table_key) and table_key[: len(key)] == key:
            if len(key) > best_len:
                best_len = len(key)
                best = list(items)
            elif len(key) == best_len:
                best.extend(items)
    if len(best) > 1:
        return None, (), True
    if len(best) == 1:
        return best[0][0], table_parts[len(best[0][1]) :], False
    return None, (), False


def _shortcut_record(
    raw: Mapping[str, object],
    relative: tuple[str, ...],
) -> tuple[dict[str, object] | None, tuple[str, ...]]:
    path = raw.get("path")
    name = raw.get("name")
    if not isinstance(path, str) or not isinstance(name, str):
        return None, ()
    path = path.strip()
    name = name.strip()
    if not path or not name:
        return None, ()
    notes: list[str] = []
    record: dict[str, object] = {"path": path, "name": name}
    if relative:
        record["relative_path"] = "/".join(relative)
    target = raw.get("target")
    if isinstance(target, dict):
        cleaned, dropped = _sanitize(target)
        if dropped:
            notes.append(_DROPPED_SECRET)
        if isinstance(cleaned, dict) and cleaned:
            record["target"] = cleaned
        else:
            notes.append(_NO_TARGET)
    else:
        notes.append(_NO_TARGET)
    flag = raw.get("isShortcutTransform")
    if isinstance(flag, bool):
        record["is_shortcut_transform"] = flag
    transform = raw.get("transform")
    if isinstance(transform, dict):
        cleaned, dropped = _sanitize(transform)
        if dropped and _DROPPED_SECRET not in notes:
            notes.append(_DROPPED_SECRET)
        if isinstance(cleaned, dict) and cleaned:
            record["transform"] = cleaned
    return record, tuple(notes)


def _shortcut_parts(raw: Mapping[str, object]) -> tuple[str, ...] | None:
    path = raw.get("path")
    name = raw.get("name")
    if not isinstance(path, str) or not isinstance(name, str):
        return None
    path_parts = _split(path)
    name_parts = _split(name)
    # Both sides must name a real segment. A blank name must not match every table under Tables.
    if not path_parts or not name_parts:
        return None
    parts = path_parts + name_parts
    if parts[0].casefold() != "tables":
        return None
    return parts


def _table_parts(table: Table) -> tuple[str, ...]:
    location = table.location or ""
    marker = "/tables/"
    index = location.casefold().find(marker)
    if index >= 0:
        tail = location[index + 1 :].split("?", 1)[0].split("#", 1)[0]
        parts = _split(tail)
        if parts and parts[0].casefold() == "tables":
            return parts
    schema = table.schema.strip()
    if schema and schema.casefold() != _DEFAULT_SCHEMA.casefold():
        return ("Tables", schema, table.name)
    return ("Tables", table.name)


def _onelake_ref(target: object) -> tuple[str, str] | None:
    if not _is_onelake_target(target) or not isinstance(target, dict):
        return None
    block = target.get("oneLake")
    if not isinstance(block, dict):
        return None
    workspace_id = block.get("workspaceId")
    item_id = block.get("itemId")
    if not isinstance(workspace_id, str) or not workspace_id.strip():
        return None
    if not isinstance(item_id, str) or not item_id.strip():
        return None
    return workspace_id.strip(), item_id.strip()


def _is_onelake_target(target: object) -> bool:
    if not isinstance(target, dict):
        return False
    kind = target.get("type")
    if isinstance(kind, str) and kind.strip():
        return kind.strip().casefold() == "onelake"
    return isinstance(target.get("oneLake"), dict)


def _known_match(
    workspace_id: str,
    item_id: str,
    known_item: Mapping[str, object] | None,
) -> dict[str, object] | None:
    if known_item is None:
        return None
    known_workspace = known_item.get("workspace_id")
    known_id = known_item.get("id")
    if not isinstance(known_workspace, str) or not isinstance(known_id, str):
        return None
    if workspace_id.casefold() != known_workspace.casefold() or item_id.casefold() != known_id.casefold():
        return None
    copied: dict[str, object] = {}
    for key in ("type", "id", "workspace_id", "display_name"):
        if key in known_item:
            copied[key] = known_item[key]
    return copied or None


def _sanitize(value: object) -> tuple[object, bool]:
    dropped = False

    def walk(current: object) -> object:
        nonlocal dropped
        if isinstance(current, str):
            cleaned = _clean_string(current)
            if cleaned is None:
                dropped = True
                return _DROP
            if cleaned != current:
                dropped = True
            return cleaned
        if current is None or isinstance(current, bool):
            return current
        if isinstance(current, int):
            return current
        if isinstance(current, float):
            if not math.isfinite(current):
                dropped = True
                return _DROP
            return current
        if isinstance(current, list):
            kept: list[object] = []
            for item in current:
                walked = walk(item)
                if walked is not _DROP:
                    kept.append(walked)
            return kept
        if isinstance(current, dict):
            result: dict[str, object] = {}
            for key, item in current.items():
                if not isinstance(key, str) or _secret_key(key):
                    dropped = True
                    continue
                walked = walk(item)
                if walked is _DROP:
                    continue
                result[key] = walked
            return result
        dropped = True
        return _DROP

    walked = walk(value)
    if walked is _DROP:
        return {}, True
    return walked, dropped


def _secret_key(key: str) -> bool:
    folded = "".join(char for char in key.casefold() if char.isalnum())
    if folded == "connectionid":
        return False
    return any(part in folded for part in _SECRET_KEYS)


def _clean_string(value: str) -> str | None:
    if not _value_secret(value):
        return value
    if "?" in value:
        base = value.split("?", 1)[0]
        if base and not _value_secret(base):
            return base
    return None


def _value_secret(value: str) -> bool:
    folded = value.casefold()
    return any(part in folded for part in _SECRET_VALUES)


def _public_text(value: object) -> str | None:
    if not isinstance(value, str):
        return None
    stripped = value.strip()
    if not stripped or _value_secret(stripped):
        return None
    return stripped


def _is_external(table: Table) -> bool:
    return (table.table_type or "").casefold() == "external"


def _split(value: str) -> tuple[str, ...]:
    return tuple(part for part in value.replace("\\", "/").split("/") if part not in ("", "."))


def _fold(parts: tuple[str, ...]) -> tuple[str, ...]:
    return tuple(part.casefold() for part in parts)


def _with(table: Table, notes: tuple[str, ...], shortcut: dict[str, object] | None) -> Table:
    messages = table.messages + notes if notes else table.messages
    if shortcut is None and messages == table.messages:
        return table
    return replace(table, messages=messages, shortcut=shortcut)
