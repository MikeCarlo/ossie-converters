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

import pytest

from ossie_fabric.delta import (
    columns_from_metadata,
    commit_versions,
    delta_log_directory_url,
    metadata_from_commit,
    ossie_datatype,
    render_delta_type,
    versions_to_scan,
)


@pytest.mark.parametrize(
    ("rendered", "datatype"),
    [
        ("long", "Integer"),
        ("int", "Integer"),
        ("byte", "Integer"),
        ("short", "Integer"),
        ("string", "String"),
        ("decimal(10,2)", "Decimal"),
        ("double", "Float"),
        ("float", "Float"),
        ("boolean", "Boolean"),
        ("date", "Date"),
        ("timestamp_ntz", "DateTime"),
        ("timestamp", "DateTimeTz"),
        ("timestamp_ltz", "DateTimeTz"),
        ("binary", "Opaque"),
        ("array<string>", "Opaque"),
        ("struct<kind:string>", "Opaque"),
        ("map<string,int>", "Opaque"),
        ("unknown", "Opaque"),
    ],
)
def test_ossie_datatype(rendered, datatype):
    assert ossie_datatype(rendered) == datatype


def test_render_nested_and_decimal_structs():
    decimal = {"type": "decimal", "precision": 10, "scale": 2}
    nested = {
        "type": "struct",
        "fields": [
            {"name": "kind", "type": "string"},
            {"name": "tags", "type": {"type": "array", "elementType": "string"}},
        ],
    }
    assert render_delta_type(decimal) == "decimal(10,2)"
    assert render_delta_type(nested) == "struct<kind:string,tags:array<string>>"
    assert render_delta_type({"type": "map", "keyType": "string", "valueType": "int"}) == "map<string,int>"


def test_newest_metadata_in_a_commit_wins_and_truncated_lines_are_skipped():
    schema = json.dumps({"type": "struct", "fields": [{"name": "id", "type": "long", "nullable": False}]})
    body = "\n".join(
        [
            json.dumps({"metaData": {"schemaString": json.dumps({"type": "struct", "fields": []})}}),
            json.dumps({"metaData": {"schemaString": schema, "partitionColumns": ["id"]}}),
            '{"add":',
        ]
    ).encode()
    meta = metadata_from_commit(body)
    assert meta is not None
    columns, partition = columns_from_metadata(meta)
    assert [column.name for column in columns] == ["id"]
    assert columns[0].nullable is False
    assert partition == ["id"]


def test_versions_to_scan_appends_the_oldest_commit_only_past_the_limit():
    assert versions_to_scan([5, 4, 3], limit=3) == ([5, 4, 3], False)
    assert versions_to_scan([5, 4, 3, 2, 1], limit=2) == ([5, 4, 1], True)


def test_commit_versions_ignore_checkpoints():
    names = [
        "lh/Tables/t/_delta_log/00000000000000000002.json",
        "lh/Tables/t/_delta_log/00000000000000000002.checkpoint.parquet",
        "lh/Tables/t/_delta_log/_last_checkpoint",
        "lh/Tables/t/_delta_log/00000000000000000001.json",
    ]
    assert commit_versions(names) == [2, 1]


def test_delta_log_url_rejects_non_onelake_hosts():
    good = (
        "abfss://11111111-1111-1111-1111-111111111111@onelake.dfs.fabric.microsoft.com/"
        "22222222-2222-2222-2222-222222222222/Tables/orders"
    )
    assert delta_log_directory_url(good).endswith("/Tables/orders/_delta_log?resource=directory")
    assert delta_log_directory_url("abfss://ws@evil.example/lh/Tables/orders") is None
    assert delta_log_directory_url("https://example.com/orders") is None
