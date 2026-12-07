<!--
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements.  See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership.  The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License.  You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied.  See the License for the
  specific language governing permissions and limitations
  under the License.
-->

# Microsoft Fabric lakehouse converter

`ossie-fabric` imports every table in a Microsoft Fabric lakehouse into one
Apache Ossie semantic model (`version: 0.3.0.dev0`). Export writes that model
back to a connection snapshot. It does not create or alter tables in Fabric.

The vendor token is `FABRIC`. It is not yet listed in the Ossie
`extensions/vendors.md` registry.

This spoke follows the ossie-cli converter contract
(`ossie-fabric import|export -i <input> -o <output>`, exit codes 0, 1, and 2).
One contract rule is extended, because a lakehouse is an API rather than a file.
See [Connection file](#connection-file-contract-extension).

## Install

From this directory, with the repository's `ossie` submodule checked out if you
want to run the official validator locally:

```bash
uv sync
```

The console script is `ossie-fabric`. `python -m ossie_fabric` runs the same CLI.

## Authentication

Live import uses `azure-identity`'s `DefaultAzureCredential` with interactive
browser login disabled. The process never prints tokens, `Authorization`
headers, or the text of identity exceptions (those messages can echo secrets).

Service-principal variables, including certificate authentication:

| Variable | Role |
| --- | --- |
| `AZURE_TENANT_ID` | Entra tenant |
| `AZURE_CLIENT_ID` | Application (client) id |
| `AZURE_CLIENT_SECRET` | Client secret. Omit when using a certificate |
| `AZURE_CLIENT_CERTIFICATE_PATH` | PEM or PFX certificate file |
| `AZURE_CLIENT_CERTIFICATE_PASSWORD` | Optional password for the certificate file |
| `AZURE_CLIENT_SEND_CERTIFICATE_CHAIN` | Set to `true` when the tenant requires the chain |

`DefaultAzureCredential` also accepts an existing Azure CLI session, a managed
identity, and workload identity. It does not run `az login`. The Fabric app
needs permission to read the workspace, and the OneLake call uses the storage
scope `https://storage.azure.com/.default`.

Two audiences are requested:

- Fabric REST: `https://api.fabric.microsoft.com/.default`
- OneLake DFS: `https://storage.azure.com/.default`

## Connection file (contract extension)

`-i` is a YAML or JSON **connection document**, not a vendor model file. ossie-cli
still passes a single path. The document is offline when it contains `catalog`
(no network and no credentials). Otherwise it is live and needs the ids or names
below.

```yaml
api: fabric-lakehouse
model_name: sales_gold          # optional; default is the lakehouse display name
workspace_id: 11111111-1111-1111-1111-111111111111
# workspace_name: Sales         # used when workspace_id is omitted
lakehouse_id: 22222222-2222-2222-2222-222222222222
# lakehouse_name: gold          # used when lakehouse_id is omitted
```

Names are matched to `displayName`, case-insensitively. More than one match is
an error. A UUID-shaped value belongs in `workspace_id` or `lakehouse_id`.

An offline snapshot adds `catalog.workspace`, `catalog.lakehouse`, and
`catalog.tables`. Each table may include `columns` (`name`, `type`, `nullable`,
`description`). That is the form used by tests and by `export`. Column `type`
is a Delta type string such as `long` or `decimal(10,2)`, or the nested JSON
form Delta stores in `schemaString`.

```bash
# offline snapshot (no Azure credentials)
uv run ossie-fabric import \
  -i tests/fixtures/sales.fabric.yaml \
  -o /tmp/sales.ossie.yaml

# live lakehouse
uv run ossie-fabric import -i connection.yaml -o sales.ossie.yaml

# Ossie document -> connection snapshot (does not call Fabric)
uv run ossie-fabric export -i sales.ossie.yaml -o connection.yaml
```

`--strict` exits 1 when any notice was produced, after the output file is written.
`-q` / `--quiet` hides notices and does not change the exit code. Notices go to
stderr as `  [scope] message`. The document is written only to `-o`.

Exit codes: **0** file written, **1** conversion or I/O failure (or `--strict`
with notices), **2** usage error.

## How columns are read

`GET https://api.fabric.microsoft.com/v1/workspaces/{workspaceId}/lakehouses/{lakehouseId}/tables`
lists tables (name, type, format, location) and is paginated. It does not return
columns.

Column names and types are read from the Delta log on OneLake:

`GET https://onelake.dfs.fabric.microsoft.com/{workspaceId}/{lakehouseId}/Tables/.../_delta_log?resource=directory`

The converter opens JSON commits from newest to oldest (a 1 MiB range read) until
it finds `metaData.schemaString`. Requests are limited to
`api.fabric.microsoft.com` and `onelake.dfs.fabric.microsoft.com`, so a table
location cannot redirect the bearer token.

Why Delta log rather than the SQL analytics endpoint:

| | Delta `_delta_log` over OneLake DFS | SQL analytics endpoint |
| --- | --- | --- |
| Transport | ADLS Gen2 REST. Easy to mock | TDS/ODBC, plus a driver |
| When it works | As soon as the Delta table exists | After the SQL endpoint is provisioned |
| Types | The Delta types that were written | The SQL types the endpoint publishes, which can differ |
| Non-Delta tables | No columns; a notice is emitted | Can describe some non-Delta tables |
| Checkpoints | Parquet checkpoints are not read | Not affected by log compaction |

The SQL endpoint would see the published schema, including some tables that have
no JSON commit, but it is not a REST call and it is absent until provisioning
finishes. The Delta log is the REST-friendly source of the types Fabric stored.
Tradeoff: if log compaction has dropped the JSON commits and the only schema is
inside a `.checkpoint.parquet` file, this prototype does not parse Parquet. It
scans at most 100 newest JSON commits and, past that, the oldest commit. A
schema taken from that oldest commit produces a notice that a later change may
be missing. `--strict` turns that notice into exit 1.

Schema-less tables live at `Tables/{table}` and are given SQL schema `dbo`.
Schema-enabled tables live at `Tables/{schema}/{table}`. The dataset `source`
is `{lakehouse}.{schema}.{table}` with spaces in the lakehouse name replaced
by `_`.

## Mapping

| Fabric | Ossie |
| --- | --- |
| Lakehouse display name, or `model_name` | `name` |
| Table name (schema-qualified if the name collides) | `datasets[].name` |
| `{lakehouse}.{schema}.{table}` | `datasets[].source` |
| Delta column | `datasets[].fields[]` with `expression.sql` set to the column |
| `string`, `varchar`, `char` | `String` |
| `byte`, `short`, `int` / `integer`, `long` / `bigint` | `Integer` |
| `decimal` / `numeric` | `Decimal` (precision and scale stay in the extension) |
| `float`, `double` | `Float` |
| `boolean` | `Boolean` |
| `date` | `Date` |
| `timestamp_ntz` | `DateTime` |
| `timestamp`, `timestamp_ltz` | `DateTimeTz` |
| `time` | `Time` |
| `struct`, `array`, `map`, `binary`, and unknown types | `Opaque`, with a notice |
| Temporal datatypes | `dimension.is_time: true` unless the snapshot sets `is_time` |
| Delta field comment | field `description` |
| Workspace, lakehouse, SQL endpoint | model `nonportable_extensions` (`vendor_name: FABRIC`) |
| Format, location, table type, schema, partitions | dataset `FABRIC` extension |
| Original Delta type and nullability | field `FABRIC` extension |

`timestamp` is mapped to `DateTimeTz` because Spark stores it as an instant.
`timestamp_ntz` has no offset, so it is `DateTime`. Portable expressions are
`expression.sql` only. The current spec renamed `expression.dialects` to
`nonportable_dialects`; this converter does not emit dialect entries.

Relationships and metrics are not inferred. On export they are copied onto the
snapshot under `passthrough` and a notice says the lakehouse does not store them.
Other vendors' `nonportable_extensions` are copied under `preserved_extensions`
and restored on the next import.

`data` values are JSON objects. Dates, timestamps, and non-finite floats are rejected.

## Limitations

- Export does not publish a lakehouse, create tables, or call Fabric.
- Parquet Delta checkpoints are not read.
- At most 100 newest JSON commits are scanned for `schemaString`.
- Non-Delta formats (CSV and others) become datasets without fields.
- No primary keys, relationships, or metrics are inferred from column names.
- The `FABRIC` token is not in the upstream vendor registry yet.
- A connection file without `catalog` needs network access and Entra credentials.
  File-only use, including CI, stays on the embedded catalog.

## Development

```bash
uv sync
uv run pytest
```

The sales fixture is `tests/fixtures/sales.fabric.yaml`. Its expected Ossie
document is `tests/fixtures/sales.ossie.yaml`. Tests mock HTTP; they do not
call Fabric. `tests/test_validate.py` runs `ossie/validation/validate.py` from
the submodule (and `/tmp/apache-ossie` when that checkout is present).

## Next steps

- Register `FABRIC` in `apache/ossie` `extensions/vendors.md`.
- Read Parquet checkpoints, or fall back to the SQL analytics endpoint when the
  JSON log no longer contains `schemaString`.
- Optionally publish an export that creates Delta tables instead of only a snapshot.
- Add an ossie-cli adapter (`import` / `export` with `-i` and `-o`) until the
  generic adapter in the converter contract exists. `load --local` requires that
  adapter today.
