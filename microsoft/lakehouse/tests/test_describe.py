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

from pathlib import Path

import yaml

from ossie_fabric.cli import main
from ossie_fabric.convert import import_connection
from ossie_fabric.describe import describe_file_to_document

FIXTURES = Path(__file__).parent / "fixtures"


def test_spark_describe_extended_csv_maps_like_a_live_import():
    document = describe_file_to_document(FIXTURES / "orders.describe.csv")
    ossie, notices = import_connection(document)
    orders = ossie["datasets"][0]
    assert ossie["name"] == "orders"
    assert orders["source"] == "sales.orders"
    assert orders["description"] == "One row per order"
    fields = {field["name"]: field for field in orders["fields"]}
    assert fields["order_id"]["datatype"] == "Integer"
    assert fields["order_id"]["description"] == "Unique order identifier"
    assert fields["amount"]["datatype"] == "Decimal"
    assert fields["amount"]["nonportable_extensions"][0]["data"]["delta_type"] == "decimal(10,2)"
    assert fields["updated_at"]["datatype"] == "DateTimeTz"
    assert fields["noted_at"]["datatype"] == "DateTime"
    assert fields["payload"]["datatype"] == "Opaque"
    assert "nullable" not in fields["note"]["nonportable_extensions"][0]["data"]
    assert orders["nonportable_extensions"][0]["data"]["partition_columns"] == ["order_date"]
    assert any("Opaque" in str(item) for item in notices)
    assert "workspace_id" not in ossie.get("nonportable_extensions", [{}])[0].get("data", {})


def test_tsql_information_schema_csv_maps_nullability_and_decimal_scale():
    document = describe_file_to_document(FIXTURES / "orders.information_schema.csv")
    ossie, _notices = import_connection(document)
    fields = {field["name"]: field for field in ossie["datasets"][0]["fields"]}
    assert ossie["datasets"][0]["source"] == "dbo.orders"
    assert fields["order_id"]["datatype"] == "Integer"
    assert fields["order_id"]["nonportable_extensions"][0]["data"]["nullable"] is False
    assert fields["amount"]["datatype"] == "Decimal"
    assert fields["amount"]["nonportable_extensions"][0]["data"]["delta_type"] == "decimal(10,2)"
    assert fields["amount"]["nonportable_extensions"][0]["data"]["nullable"] is True
    assert fields["note"]["datatype"] == "String"
    assert fields["updated_at"]["datatype"] == "DateTime"
    assert fields["flag"]["datatype"] == "Boolean"


def test_spark_json_needs_table_when_the_export_omits_it(tmp_path: Path):
    dest = tmp_path / "missing.yaml"
    assert main(["import", "-i", str(FIXTURES / "orders.describe.json"), "-o", str(dest)]) == 2
    assert not dest.exists()
    document = describe_file_to_document(FIXTURES / "orders.describe.json", table="orders", schema="dbo")
    ossie, _notices = import_connection(document)
    assert ossie["datasets"][0]["source"] == "dbo.orders"
    assert ossie["datasets"][0]["fields"][0]["description"] == "Unique order identifier"


def test_cli_describe_csv_does_not_require_sign_in(tmp_path: Path):
    dest = tmp_path / "orders.ossie.yaml"
    assert main(["import", "-i", str(FIXTURES / "orders.describe.csv"), "-o", str(dest)]) == 0
    loaded = yaml.safe_load(dest.read_text(encoding="utf-8"))
    assert loaded["version"] == "0.3.0.dev0"
    assert loaded["datasets"][0]["fields"][0]["name"] == "order_id"
    assert "custom_extensions" not in loaded
