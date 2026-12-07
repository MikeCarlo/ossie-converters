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

import json
from pathlib import Path
from urllib.parse import urlsplit

from ossie_fabric.convert import import_connection
from ossie_fabric.errors import ApiError, AuthError, ConversionError
from ossie_fabric.fabric_api import FabricClient
from ossie_fabric.http import HttpResponse
from ossie_fabric.load import parse_text

FIXTURE = Path(__file__).parent / "fixtures" / "sales.fabric.yaml"
TOKEN = "super-secret-token"
WS = "11111111-1111-1111-1111-111111111111"
LH = "22222222-2222-2222-2222-222222222222"


class Tokens:
    def token(self, scope: str) -> str:
        assert scope.startswith("https://")
        return TOKEN


class Router:
    """Scripted Fabric and OneLake responses for the sales fixture."""

    def __init__(self, catalog: dict) -> None:
        self.catalog = catalog
        self.calls: list[str] = []

    def request(self, method: str, url: str, headers: dict[str, str]) -> HttpResponse:
        self.calls.append(url)
        assert headers.get("Authorization") == f"Bearer {TOKEN}"
        assert "evil.example" not in url
        path = urlsplit(url).path
        query = urlsplit(url).query
        if path.endswith("/tables"):
            page = 1 if "continuationToken=next-page" in query else 0
            return _json(_table_page(self.catalog["tables"], page))
        if path.endswith(f"/lakehouses/{LH}"):
            return _json(_lakehouse(self.catalog["lakehouse"]))
        if path.rstrip("/").endswith("/_delta_log"):
            return _json({"paths": [{"name": name} for name in _log_names(path)]})
        if path.endswith(".json"):
            return _bytes(_commit_body(path, self.catalog["tables"]))
        raise AssertionError(url)


def test_live_import_matches_the_offline_snapshot():
    document = parse_text(FIXTURE.read_text(encoding="utf-8"), FIXTURE)
    offline, offline_notices = import_connection(document)
    router = Router(document["catalog"])
    client = FabricClient(router, Tokens())
    live, live_notices = import_connection(
        {
            "api": "fabric-lakehouse",
            "model_name": "sales_gold",
            "workspace_id": WS,
            "workspace_name": "Sales",
            "lakehouse_id": LH,
        },
        client=client,
    )
    assert live == offline
    assert [str(item) for item in live_notices] == [str(item) for item in offline_notices]
    assert any("/tables?" in url and "continuationToken=next-page" in url for url in router.calls)
    assert all(header not in url for url in router.calls for header in (TOKEN,))


def test_workspace_and_lakehouse_names_are_resolved():
    class Names:
        def __init__(self) -> None:
            self.calls: list[str] = []

        def request(self, method: str, url: str, headers: dict[str, str]) -> HttpResponse:
            self.calls.append(url)
            path = urlsplit(url).path
            if path.endswith("/workspaces") or path.endswith("/workspaces/"):
                return _json(
                    {
                        "value": [
                            {"id": "other", "displayName": "Other"},
                            {"id": WS, "displayName": "Sales"},
                        ]
                    }
                )
            if path.endswith("/lakehouses"):
                return _json({"value": [{"id": LH, "displayName": "gold", "type": "Lakehouse"}]})
            if path.endswith(f"/lakehouses/{LH}"):
                return _json(_lakehouse({"display_name": "gold", "sql_endpoint": None, "sql_endpoint_status": None}))
            if path.endswith("/tables"):
                return _json(
                    {
                        "data": [
                            {
                                "name": "items",
                                "type": "Managed",
                                "format": "Delta",
                                "location": f"abfss://{WS}@onelake.dfs.fabric.microsoft.com/{LH}/Tables/items",
                            }
                        ]
                    }
                )
            if path.endswith("/_delta_log"):
                version = f"{0:020d}.json"
                return _json(
                    {"paths": [{"name": f"{LH}/Tables/items/_delta_log/{version}"}]}
                )
            if path.endswith(".json"):
                schema = json.dumps(
                    {"type": "struct", "fields": [{"name": "id", "type": "long", "nullable": True, "metadata": {}}]}
                )
                body = json.dumps({"metaData": {"schemaString": schema, "partitionColumns": []}}) + "\n"
                return _bytes(body.encode())
            raise AssertionError(url)

    transport = Names()
    document, notices = import_connection(
        {"api": "fabric-lakehouse", "workspace_name": "sales", "lakehouse_name": "Gold"},
        client=FabricClient(transport, Tokens()),
    )
    assert document["name"] == "gold"
    assert document["datasets"][0]["fields"][0]["datatype"] == "Integer"
    assert notices == []
    assert any(url.rstrip("/").endswith("/workspaces") for url in transport.calls)


def test_errors_do_not_include_the_bearer_token():
    class Deny:
        def request(self, method: str, url: str, headers: dict[str, str]) -> HttpResponse:
            body = json.dumps({"errorCode": "Denied", "message": f"Bearer {TOKEN}"}).encode()
            return HttpResponse(status=401, body=body, headers={})

    with pytest_raises_no_token():
        import_connection(
            {"api": "fabric-lakehouse", "workspace_id": WS, "lakehouse_id": LH},
            client=FabricClient(Deny(), Tokens()),
        )


def test_non_onelake_location_is_not_fetched():
    class Tables:
        def __init__(self) -> None:
            self.calls: list[str] = []

        def request(self, method: str, url: str, headers: dict[str, str]) -> HttpResponse:
            self.calls.append(url)
            if urlsplit(url).path.endswith("/tables"):
                return _json(
                    {
                        "data": [
                            {
                                "name": "external",
                                "type": "External",
                                "format": "Delta",
                                "location": "abfss://ws@evil.example/lh/Tables/external",
                            }
                        ]
                    }
                )
            return _json(_lakehouse({"display_name": "gold"}))

    transport = Tables()
    document, notices = import_connection(
        {"api": "fabric-lakehouse", "workspace_id": WS, "workspace_name": "Sales", "lakehouse_id": LH},
        client=FabricClient(transport, Tokens()),
    )
    assert all("evil.example" not in url for url in transport.calls)
    assert "fields" not in document["datasets"][0]
    assert any("not an OneLake" in str(item) for item in notices)


def test_duplicate_display_names_are_rejected():
    class Dupes:
        def request(self, method: str, url: str, headers: dict[str, str]) -> HttpResponse:
            return _json(
                {"value": [{"id": "a", "displayName": "Sales"}, {"id": "b", "displayName": "sales"}]}
            )

    try:
        import_connection(
            {"api": "fabric-lakehouse", "workspace_name": "Sales", "lakehouse_name": "gold"},
            client=FabricClient(Dupes(), Tokens()),
        )
    except ConversionError as exc:
        assert "2 workspaces" in str(exc)
    else:
        raise AssertionError("expected duplicate workspace names to fail")


def test_default_credential_disables_browser_login_and_hides_exception_text(monkeypatch):
    captured: dict[str, object] = {}

    class FakeCredential:
        def __init__(self, **kwargs: object) -> None:
            captured.update(kwargs)

        def get_token(self, scope: str) -> str:
            raise RuntimeError(TOKEN)

    import azure.identity

    monkeypatch.setattr(azure.identity, "DefaultAzureCredential", FakeCredential)
    from ossie_fabric.auth import AzureTokenProvider, default_credential

    provider = AzureTokenProvider(default_credential())
    try:
        provider.token("https://api.fabric.microsoft.com/.default")
    except AuthError as exc:
        text = str(exc)
    else:
        raise AssertionError("expected authentication to fail")
    assert captured["exclude_interactive_browser_credential"] is True
    assert TOKEN not in text
    assert "AZURE_CLIENT_CERTIFICATE_PATH" in text
    assert "Interactive browser login is disabled" in text


class pytest_raises_no_token:
    def __enter__(self) -> "pytest_raises_no_token":
        return self

    def __exit__(self, exc_type, exc, _tb) -> bool:
        if exc_type is None:
            raise AssertionError("expected an API error")
        if not issubclass(exc_type, ApiError):
            return False
        assert TOKEN not in str(exc)
        assert "401" in str(exc)
        return True


def _json(payload: object) -> HttpResponse:
    return HttpResponse(status=200, body=json.dumps(payload).encode(), headers={})


def _bytes(body: bytes) -> HttpResponse:
    return HttpResponse(status=206, body=body, headers={})


def _lakehouse(lakehouse: dict) -> dict:
    properties: dict[str, object] = {}
    endpoint = lakehouse.get("sql_endpoint")
    status = lakehouse.get("sql_endpoint_status")
    if endpoint or status:
        properties["sqlEndpointProperties"] = {
            "connectionString": endpoint,
            "provisioningStatus": status,
        }
    return {"id": LH, "displayName": lakehouse.get("display_name") or "gold", "properties": properties}


def _table_page(tables: list[dict], page: int) -> dict:
    raw = [
        {
            "name": table["name"],
            "type": table.get("type", "Managed"),
            "format": table.get("format", "Delta"),
            "location": table["location"],
        }
        for table in tables
    ]
    if page == 0:
        return {"data": raw[:1], "continuationToken": "next-page"}
    return {"data": raw[1:]}


def _log_names(path: str) -> list[str]:
    marker = "/Tables/"
    index = path.find(marker)
    tail = path[index + len(marker) :].split("/_delta_log", 1)[0].strip("/")
    return [f"{LH}/Tables/{tail}/_delta_log/{version:020d}.json" for version in (2, 1, 0)]


def _commit_body(path: str, tables: list[dict]) -> bytes:
    table = _table_for_path(path, tables)
    if path.endswith(f"{2:020d}.json"):
        return (json.dumps({"add": {"path": "part.parquet"}}) + "\n").encode()
    if path.endswith(f"{0:020d}.json"):
        stale = json.dumps(
            {"type": "struct", "fields": [{"name": "stale", "type": "string", "nullable": True, "metadata": {}}]}
        )
        return (json.dumps({"metaData": {"schemaString": stale, "partitionColumns": []}}) + "\n").encode()
    fields = []
    for column in table.get("columns", []):
        metadata = {"comment": column["description"]} if column.get("description") else {}
        fields.append(
            {
                "name": column["name"],
                "type": column["type"],
                "nullable": column.get("nullable", True),
                "metadata": metadata,
            }
        )
    schema = json.dumps({"type": "struct", "fields": fields})
    meta = {"schemaString": schema, "partitionColumns": list(table.get("partition_columns") or [])}
    return (
        json.dumps({"commitInfo": {"operation": "WRITE"}}) + "\n" + json.dumps({"metaData": meta}) + "\n"
    ).encode()


def _table_for_path(path: str, tables: list[dict]) -> dict:
    for table in tables:
        location = table["location"]
        marker = "/Tables/"
        tail = location[location.find(marker) + len(marker) :]
        if f"/Tables/{tail}/_delta_log/" in path:
            return table
    raise AssertionError(path)
