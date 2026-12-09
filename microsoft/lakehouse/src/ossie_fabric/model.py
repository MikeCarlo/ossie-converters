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

"""Normalized lakehouse catalog shared by the live API and the offline snapshot."""

from __future__ import annotations

from dataclasses import dataclass


@dataclass(frozen=True)
class Column:
    name: str
    delta_type: str
    nullable: bool | None = None
    description: str | None = None
    is_time: bool | None = None


@dataclass(frozen=True)
class Table:
    name: str
    schema: str
    columns: tuple[Column, ...]
    format: str | None = None
    table_type: str | None = None
    location: str | None = None
    partition_columns: tuple[str, ...] = ()
    description: str | None = None
    messages: tuple[str, ...] = ()
    shortcut: dict[str, object] | None = None


@dataclass(frozen=True)
class Catalog:
    workspace_id: str
    workspace_name: str
    lakehouse_id: str
    lakehouse_name: str
    tables: tuple[Table, ...]
    sql_endpoint: str | None = None
    sql_endpoint_status: str | None = None
    messages: tuple[str, ...] = ()
