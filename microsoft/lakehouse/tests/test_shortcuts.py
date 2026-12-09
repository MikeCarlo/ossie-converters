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

"""Live shortcut capture. HTTP is mocked; these tests do not call Fabric."""

import json
from urllib.parse import urlsplit

import pytest

from ossie_fabric._ossie import validate
from ossie_fabric.convert import import_connection
from ossie_fabric.fabric_api import FabricClient
from ossie_fabric.http import HttpResponse

TOKEN = "super-secret-token"
WS = "11111111-1111-1111-1111-111111111111"
LH = "22222222-2222-2222-2222-222222222222"
OTHER_WS = "33333333-3333-3333-3333-333333333333"
OTHER_LH = "44444444-4444-4444-4444-444444444444"
DBX_WS = "55555555-5555-5555-5555-555555555555"
DBX_ITEM = "66666666-6666-6666-6666-666666666666"
CONN = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"


class Tokens:
    def token(self, scope: str) -> str:
        assert scope.startswith("https://")
        return TOKEN


def test_shortcut_sources_are_stored_on_the_matching_datasets():
    transport = ShortcutTransport()
    document, notices = import_connection(
        {
            "api": "fabric-lakehouse",
            "workspace_id": WS,
            "workspace_name": "Sales",
            "lakehouse_id": LH,
        },
        client=FabricClient(transport, Tokens()),
    )
    datasets = {dataset["name"]: dataset for dataset in document["datasets"]}
    assert list(datasets) == [
        "local_orders",
        "local_kept",
        "ref_orders",
        "orders",
        "events",
        "raw_events",
        "self_ref",
    ]
    assert datasets["orders"]["source"] == "gold.sales.orders"
    assert datasets["events"]["source"] == "gold.crm.events"
    assert datasets["local_kept"]["source"] == "gold.sales.local_kept"

    managed = _fabric(datasets["local_orders"])
    nested_managed = _fabric(datasets["local_kept"])
    assert "shortcut" not in managed
    assert "shortcut" not in nested_managed
    assert managed["table_type"] == "Managed"
    assert nested_managed["table_type"] == "Managed"

    lakehouse_item = {
        "type": "Lakehouse",
        "id": OTHER_LH,
        "workspace_id": OTHER_WS,
        "display_name": "other_gold",
    }
    assert _fabric(datasets["ref_orders"])["shortcut"] == {
        "path": "Tables",
        "name": "ref_orders",
        "target": {
            "type": "OneLake",
            "oneLake": {
                "workspaceId": OTHER_WS,
                "itemId": OTHER_LH,
                "path": "Tables/ref_orders",
            },
        },
        "target_item": lakehouse_item,
    }
    assert _fabric(datasets["orders"])["shortcut"] == {
        "path": "Tables",
        "name": "sales",
        "relative_path": "orders",
        "target": {
            "type": "OneLake",
            "oneLake": {
                "workspaceId": OTHER_WS,
                "itemId": OTHER_LH,
                "path": "Tables/sales",
            },
        },
        "target_item": lakehouse_item,
    }
    assert _fabric(datasets["events"])["shortcut"] == {
        "path": "Tables/crm",
        "name": "events",
        "target": {
            "type": "OneLake",
            "oneLake": {
                "workspaceId": DBX_WS,
                "itemId": DBX_ITEM,
                "path": "Tables/finance/events",
                "connectionId": CONN,
            },
        },
        "target_item": {
            "type": "MirroredAzureDatabricksCatalog",
            "id": DBX_ITEM,
            "workspace_id": DBX_WS,
            "display_name": "finance_catalog",
        },
    }
    assert _fabric(datasets["raw_events"])["shortcut"] == {
        "path": "Tables",
        "name": "raw_events",
        "target": {
            "type": "AdlsGen2",
            "adlsGen2": {
                "connectionId": CONN,
                "location": "https://lake.dfs.core.windows.net",
                "subpath": "/curated/events",
            },
        },
        "is_shortcut_transform": True,
        "transform": {
            "type": "csvToDelta",
            "properties": {"delimiter": ",", "useFirstRowAsHeader": True},
        },
    }
    assert _fabric(datasets["self_ref"])["shortcut"]["target_item"] == {
        "type": "Lakehouse",
        "id": LH,
        "workspace_id": WS,
        "display_name": "gold",
    }

    blob = json.dumps(document)
    for secret in ("secretvalue", "super-secret-key", "accountKey", "sasToken", "sig=", "adb-123", TOKEN):
        assert secret not in blob
    assert "do not store this description" not in blob
    assert [str(item) for item in notices] == [
        "[datasets.raw_events] omitted shortcut fields that looked like secrets"
    ]
    item_gets = [urlsplit(url).path for url in transport.calls if _is_item_get(url)]
    assert item_gets == [
        f"/v1/workspaces/{OTHER_WS}/items/{OTHER_LH}",
        f"/v1/workspaces/{DBX_WS}/items/{DBX_ITEM}",
    ]
    assert sum(1 for url in transport.calls if urlsplit(url).path.endswith("/shortcuts")) == 2
    assert validate(document) == []


@pytest.mark.parametrize("status", [403, 500])
def test_shortcuts_call_failure_still_writes_tables(status: int):
    class DenyShortcuts:
        def request(self, method: str, url: str, headers: dict[str, str]) -> HttpResponse:
            assert headers.get("Authorization") == f"Bearer {TOKEN}"
            path = urlsplit(url).path
            if path.endswith("/shortcuts"):
                body = json.dumps({"errorCode": "Denied", "message": f"Bearer {TOKEN}"}).encode()
                return HttpResponse(status=status, body=body, headers={})
            if path.endswith("/tables"):
                return _json({"data": [_table("local_orders", "Managed", "local_orders")]})
            if path.endswith(f"/lakehouses/{LH}"):
                return _json({"id": LH, "displayName": "gold", "type": "Lakehouse"})
            if path.rstrip("/").endswith("/_delta_log"):
                return _delta_log()
            if path.endswith(".json"):
                return _commit()
            raise AssertionError(url)

    document, notices = import_connection(
        {"api": "fabric-lakehouse", "workspace_id": WS, "workspace_name": "Sales", "lakehouse_id": LH},
        client=FabricClient(DenyShortcuts(), Tokens()),
    )
    dataset = document["datasets"][0]
    assert dataset["name"] == "local_orders"
    assert dataset["fields"][0]["datatype"] == "Integer"
    assert "shortcut" not in _fabric(dataset)
    text = " ".join(str(item) for item in notices)
    assert "shortcuts were not read" in text
    assert str(status) in text
    assert TOKEN not in text
    assert "Bearer [redacted]" in text
    assert validate(document) == []


def test_target_item_failure_keeps_the_shortcut_without_a_type():
    class DenyItem:
        def request(self, method: str, url: str, headers: dict[str, str]) -> HttpResponse:
            path = urlsplit(url).path
            if path.endswith(f"/items/{OTHER_LH}"):
                body = json.dumps({"errorCode": "ItemNotFound", "message": f"Bearer {TOKEN}"}).encode()
                return HttpResponse(status=404, body=body, headers={})
            if path.endswith("/shortcuts"):
                return _json(
                    {
                        "value": [
                            {
                                "path": "Tables",
                                "name": "ref_orders",
                                "target": {
                                    "type": "OneLake",
                                    "oneLake": {
                                        "workspaceId": OTHER_WS,
                                        "itemId": OTHER_LH,
                                        "path": "Tables/ref_orders",
                                    },
                                },
                            }
                        ]
                    }
                )
            if path.endswith("/tables"):
                return _json({"data": [_table("ref_orders", "External", "ref_orders")]})
            if path.endswith(f"/lakehouses/{LH}"):
                return _json({"id": LH, "displayName": "gold", "type": "Lakehouse"})
            if path.rstrip("/").endswith("/_delta_log"):
                return _delta_log()
            if path.endswith(".json"):
                return _commit()
            raise AssertionError(url)

    document, notices = import_connection(
        {"api": "fabric-lakehouse", "workspace_id": WS, "workspace_name": "Sales", "lakehouse_id": LH},
        client=FabricClient(DenyItem(), Tokens()),
    )
    shortcut = _fabric(document["datasets"][0])["shortcut"]
    assert shortcut["target"]["type"] == "OneLake"
    assert shortcut["target"]["oneLake"]["itemId"] == OTHER_LH
    assert "target_item" not in shortcut
    text = " ".join(str(item) for item in notices)
    assert "omit its type" in text
    assert "404" in text
    assert TOKEN not in text
    assert document["datasets"][0]["fields"][0]["name"] == "id"
    assert validate(document) == []


class ShortcutTransport:
    def __init__(self) -> None:
        self.calls: list[str] = []

    def request(self, method: str, url: str, headers: dict[str, str]) -> HttpResponse:
        self.calls.append(url)
        assert headers.get("Authorization") == f"Bearer {TOKEN}"
        path = urlsplit(url).path
        query = urlsplit(url).query
        if path.endswith("/shortcuts"):
            if "continuationToken=page-2" in query:
                return _json({"value": _shortcut_page_two()})
            return _json({"value": _shortcut_page_one(), "continuationToken": "page-2"})
        if path.endswith(f"/items/{OTHER_LH}"):
            return _json(
                {
                    "id": OTHER_LH,
                    "workspaceId": OTHER_WS,
                    "type": "Lakehouse",
                    "displayName": "other_gold",
                    "description": "do not store this description",
                }
            )
        if path.endswith(f"/items/{DBX_ITEM}"):
            return _json(
                {
                    "id": DBX_ITEM,
                    "workspaceId": DBX_WS,
                    "type": "MirroredAzureDatabricksCatalog",
                    "displayName": "finance_catalog",
                    "description": "databricks workspace adb-123.azuredatabricks.net",
                }
            )
        if path.endswith("/tables"):
            return _json({"data": _tables()})
        if path.endswith(f"/lakehouses/{LH}"):
            return _json({"id": LH, "displayName": "gold", "type": "Lakehouse"})
        if path.rstrip("/").endswith("/_delta_log"):
            return _delta_log()
        if path.endswith(".json"):
            return _commit()
        raise AssertionError(url)


def _tables() -> list[dict[str, object]]:
    return [
        _table("local_orders", "Managed", "local_orders"),
        _table("local_kept", "Managed", "sales/local_kept"),
        _table("ref_orders", "External", "ref_orders"),
        _table("orders", "External", "sales/orders"),
        _table("events", "External", "crm/events"),
        _table("raw_events", "External", "raw_events"),
        _table("self_ref", "External", "self_ref"),
    ]


def _table(name: str, table_type: str, tail: str) -> dict[str, object]:
    return {
        "name": name,
        "type": table_type,
        "format": "Delta",
        "location": f"abfss://{WS}@onelake.dfs.fabric.microsoft.com/{LH}/Tables/{tail}",
    }


def _shortcut_page_one() -> list[dict[str, object]]:
    return [
        _onelake("Tables", "ref_orders", OTHER_WS, OTHER_LH, "Tables/ref_orders"),
        _onelake("Tables/crm", "events", DBX_WS, DBX_ITEM, "Tables/finance/events", connection_id=CONN),
    ]


def _shortcut_page_two() -> list[dict[str, object]]:
    return [
        _onelake("Tables", "sales", OTHER_WS, OTHER_LH, "Tables/sales"),
        {
            "path": "Tables",
            "name": "raw_events",
            "isShortcutTransform": True,
            "target": {
                "type": "AdlsGen2",
                "adlsGen2": {
                    "connectionId": CONN,
                    "location": "https://lake.dfs.core.windows.net?sig=secretvalue",
                    "subpath": "/curated/events",
                    "accountKey": "super-secret-key",
                },
            },
            "transform": {
                "type": "csvToDelta",
                "properties": {
                    "delimiter": ",",
                    "useFirstRowAsHeader": True,
                    "sasToken": "sv=1&sig=nope",
                },
            },
        },
        {"path": "Files", "name": "ref_orders", "target": {"type": "AmazonS3"}},
        _onelake("Tables", "self_ref", WS, LH, "Tables/source_orders"),
    ]


def _onelake(
    path: str,
    name: str,
    workspace_id: str,
    item_id: str,
    target_path: str,
    *,
    connection_id: str | None = None,
) -> dict[str, object]:
    one_lake: dict[str, object] = {
        "workspaceId": workspace_id,
        "itemId": item_id,
        "path": target_path,
    }
    if connection_id:
        one_lake["connectionId"] = connection_id
    return {"path": path, "name": name, "target": {"type": "OneLake", "oneLake": one_lake}}


def _fabric(dataset: dict) -> dict:
    return dataset["nonportable_extensions"][0]["data"]


def _is_item_get(url: str) -> bool:
    path = urlsplit(url).path
    return "/items/" in path and not path.endswith("/shortcuts")


def _delta_log() -> HttpResponse:
    return _json({"paths": [{"name": f"{LH}/Tables/ignored/_delta_log/{0:020d}.json"}]})


def _commit() -> HttpResponse:
    schema = json.dumps(
        {"type": "struct", "fields": [{"name": "id", "type": "long", "nullable": True, "metadata": {}}]}
    )
    body = json.dumps({"metaData": {"schemaString": schema, "partitionColumns": []}}) + "\n"
    return HttpResponse(status=206, body=body.encode(), headers={})


def _json(payload: object) -> HttpResponse:
    return HttpResponse(status=200, body=json.dumps(payload).encode(), headers={})
