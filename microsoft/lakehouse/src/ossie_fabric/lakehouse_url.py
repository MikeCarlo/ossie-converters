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

"""Parse a Fabric or Power BI lakehouse URL into workspace and lakehouse ids."""

from __future__ import annotations

import re
from urllib.parse import urlsplit

from ossie_fabric.errors import ConversionError

_UUID = re.compile(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")
# Portal hosts that show /groups/{workspace}/lakehouses/{lakehouse}.
_HOST_SUFFIXES = (
    "powerbi.com",
    "powerbi.cn",
    "powerbigov.us",
    "fabric.microsoft.com",
    "fabric.microsoft.us",
)


def parse_lakehouse_url(url: str) -> tuple[str, str]:
    """Return ``(workspace_id, lakehouse_id)`` from a portal lakehouse URL.

    Query strings such as ``experience=power-bi`` are ignored. The host must be a
    Power BI or Fabric portal. The path must contain ``/groups/{id}/lakehouses/{id}``.
    """
    text = url.strip()
    if not text:
        raise ConversionError("Lakehouse URL is empty.")
    parts = urlsplit(text)
    if parts.scheme.lower() != "https" or not parts.hostname:
        raise ConversionError(
            "Lakehouse URL must be an https link such as "
            "https://app.powerbi.com/groups/{workspace-id}/lakehouses/{lakehouse-id}."
        )
    host = parts.hostname.lower()
    if not any(host == suffix or host.endswith("." + suffix) for suffix in _HOST_SUFFIXES):
        raise ConversionError(
            f"Unrecognized Fabric portal host {host!r}. "
            "Expected a host such as app.powerbi.com or app.fabric.microsoft.com."
        )
    segments = [segment for segment in parts.path.split("/") if segment]
    for index in range(len(segments) - 3):
        if segments[index] == "groups" and segments[index + 2] == "lakehouses":
            workspace_id = segments[index + 1]
            lakehouse_id = segments[index + 3]
            if _UUID.fullmatch(workspace_id) and _UUID.fullmatch(lakehouse_id):
                return workspace_id, lakehouse_id
    raise ConversionError(
        "Lakehouse URL does not contain /groups/{workspace-id}/lakehouses/{lakehouse-id}. "
        f"Got path {parts.path!r}."
    )
