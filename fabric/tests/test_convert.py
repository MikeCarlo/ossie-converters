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

import pytest
import yaml

from ossie_fabric.convert import export_model, import_connection
from ossie_fabric.errors import ConversionError
from ossie_fabric.load import parse_text

FIXTURE = Path(__file__).parent / "fixtures" / "sales.fabric.yaml"
EXPECTED = Path(__file__).parent / "fixtures" / "sales.ossie.yaml"


def _load(path: Path) -> object:
    return parse_text(path.read_text(encoding="utf-8"), path)


def test_sales_fixture_matches_expected_document():
    document, notices = import_connection(_load(FIXTURE))
    assert [str(item) for item in notices] == [
        "[datasets.orders.fields.payload] mapped Delta type struct<kind:string> to Opaque"
    ]
    assert document["version"] == "0.3.0.dev0"
    assert "custom_extensions" not in document
    assert "semantic_model" not in document
    assert document == yaml.safe_load(EXPECTED.read_text(encoding="utf-8"))


def test_import_does_not_call_a_client_when_the_catalog_is_inline():
    class Boom:
        def load_catalog(self, **_kwargs):
            raise AssertionError("offline import called Fabric")

    document, _notices = import_connection(_load(FIXTURE), client=Boom())
    orders = document["datasets"][0]
    accounts = document["datasets"][1]
    assert orders["source"] == "gold.dbo.orders"
    assert orders["fields"][0]["datatype"] == "Integer"
    assert orders["fields"][0]["description"] == "Unique order identifier"
    assert orders["fields"][2]["datatype"] == "Decimal"
    assert orders["fields"][3]["datatype"] == "DateTimeTz"
    assert orders["fields"][4]["datatype"] == "DateTime"
    assert orders["nonportable_extensions"][0]["data"]["partition_columns"] == ["order_date"]
    assert accounts["source"] == "gold.crm.accounts"
    assert document["nonportable_extensions"][0]["vendor_name"] == "FABRIC"
    assert document["nonportable_extensions"][0]["data"]["sql_endpoint"].endswith(
        "datawarehouse.fabric.microsoft.com"
    )


def test_duplicate_table_names_are_qualified_with_the_schema():
    raw = _load(FIXTURE)
    second = json.loads(json.dumps(raw["catalog"]["tables"][1]))
    second["name"] = "orders"
    second["schema"] = "crm"
    second["location"] = second["location"].replace("/Tables/crm/accounts", "/Tables/crm/orders")
    raw["catalog"]["tables"].append(second)
    document, notices = import_connection(raw)
    assert [dataset["name"] for dataset in document["datasets"]] == ["orders", "accounts", "crm_orders"]
    assert any("renamed from 'orders'" in str(item) for item in notices)


def test_round_trip_keeps_fabric_metadata_other_vendors_and_relationships():
    document, _notices = import_connection(_load(FIXTURE))
    document["relationships"] = [
        {
            "name": "orders_account",
            "from": "orders",
            "to": "accounts",
            "from_columns": ["order_id"],
            "to_columns": ["account_id"],
        }
    ]
    document["nonportable_extensions"].append({"vendor_name": "OTHER", "data": {"keep": True}})
    document["datasets"][0]["fields"][0]["nonportable_extensions"].append(
        {"vendor_name": "OTHER", "data": {"grain": "order"}}
    )
    snapshot, notices = export_model(document)
    assert snapshot["api"] == "fabric-lakehouse"
    assert any("relationships" in str(item) for item in notices)
    restored, _restored_notices = import_connection(snapshot)
    assert restored["relationships"] == document["relationships"]
    assert {"vendor_name": "OTHER", "data": {"keep": True}} in restored["nonportable_extensions"]
    field_extensions = restored["datasets"][0]["fields"][0]["nonportable_extensions"]
    assert {"vendor_name": "OTHER", "data": {"grain": "order"}} in field_extensions
    assert restored["datasets"][0]["nonportable_extensions"][0]["data"]["location"].endswith("/Tables/orders")
    assert restored["datasets"][0]["fields"][2]["nonportable_extensions"][0]["data"]["delta_type"] == "decimal(10,2)"


def test_export_rejects_pre_0_3_shapes():
    with pytest.raises(ConversionError, match="0.3.0.dev0"):
        export_model({"version": "0.2.0.dev0", "name": "m", "datasets": [{"name": "t", "source": "s"}]})
    with pytest.raises(ConversionError, match="semantic_model"):
        export_model({"version": "0.3.0.dev0", "name": "m", "semantic_model": {}, "datasets": [{"name": "t", "source": "s"}]})
    with pytest.raises(ConversionError, match="custom_extensions"):
        export_model(
            {
                "version": "0.3.0.dev0",
                "name": "m",
                "datasets": [{"name": "t", "source": "s"}],
                "custom_extensions": [],
            }
        )


def test_import_rejects_an_ossie_document_and_an_empty_lakehouse():
    with pytest.raises(ConversionError, match="connection document"):
        import_connection({"version": "0.3.0.dev0", "name": "m", "datasets": [{"name": "t"}]})
    with pytest.raises(ConversionError, match="no tables"):
        import_connection(
            {
                "api": "fabric-lakehouse",
                "catalog": {
                    "workspace": {"id": "w"},
                    "lakehouse": {"id": "l", "display_name": "gold"},
                    "tables": [],
                },
            }
        )


def test_export_of_a_plain_model_reverse_maps_types_and_notices_the_loss():
    document = {
        "version": "0.3.0.dev0",
        "name": "plain",
        "datasets": [
            {
                "name": "orders",
                "source": "sales.dbo.orders",
                "fields": [
                    {"name": "amount", "expression": {"sql": "amount"}, "datatype": "Decimal"},
                ],
            }
        ],
    }
    snapshot, notices = export_model(document)
    column = snapshot["catalog"]["tables"][0]["columns"][0]
    assert column["type"] == "decimal(38,18)"
    assert any("precision" in str(item) for item in notices)
    assert snapshot["workspace_id"] == "unassigned"
