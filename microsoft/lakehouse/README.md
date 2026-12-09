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
Apache Ossie semantic model (`version: 0.3.0.dev0`). It validates that
document with the pinned Ossie validator before writing it. It does not create
or alter tables in Fabric. Export is not implemented.

The vendor token is `FABRIC`. It is not yet listed in the Ossie
`extensions/vendors.md` registry.

This spoke follows the ossie-cli converter contract
(`ossie-fabric import -i <input> -o <output>`, exit codes 0, 1, and 2).
One contract rule is extended, because a lakehouse is an API rather than a file.
See [Connection file](#connection-file-contract-extension).

## Goals

Read Microsoft Fabric lakehouse tables and schemas and turn them into one
Apache Ossie document, so a Fabric semantic view does not have to be written
by hand. A run can connect live with workspace and lakehouse ids or a portal
URL, or read a saved `DESCRIBE` or `INFORMATION_SCHEMA` export. The document
is Ossie `0.3.0.dev0` and is validated with the pinned `ossie` submodule
before it is written. The converter does not write back to Fabric. Export was
left out on purpose. A live import also records each shortcut table's source
on the dataset `FABRIC` extension. It does not create shortcuts.

## Inputs and outputs

`import` reads one source and writes one Ossie document to `-o`. `-o` is
required. A path ending in `.json` is JSON; any other path is YAML. Export is
not implemented.

`--auth` is `auto` (default), `service-principal`, `workload-identity`,
`managed-identity`, `mi-federation`, or `user`. The flag overrides `auth:` in
a connection file. `--strict` writes the file, then exits 1 if any notice was
produced. `-q` hides notices and does not change that exit code.

### Inputs

**Connection file.** `-i` is YAML or JSON (`api: fabric-lakehouse`). A file
that contains `catalog` is offline. Without `catalog`, the file is a live
lakehouse and needs a workspace id or name and a lakehouse id or name.

```bash
uv run ossie-fabric import --auth service-principal --strict -i connection.yaml -o sales.ossie.yaml
```

**Workspace and lakehouse ids.** Pass both `--workspace-id` and
`--lakehouse-id`. Passing only one is an error. `-i` is optional; when both
the file and the flags set an id, the values must match.

```bash
uv run ossie-fabric import \
  --workspace-id ec6868c5-0254-486e-be08-f21f260b7d74 \
  --lakehouse-id 30f6a568-d239-4461-a604-996f090f4b7d \
  --auth user \
  -o sales.ossie.yaml
```

**Portal URL.** `--lakehouse-url` reads
`/groups/{workspace-id}/lakehouses/{lakehouse-id}` from an `https` host under
`powerbi.com`, `powerbi.cn`, `powerbigov.us`, `fabric.microsoft.com`, or
`fabric.microsoft.us` (for example `app.powerbi.com`). The query string is
ignored. A URL that does not match exits 2.

```bash
uv run ossie-fabric import \
  --lakehouse-url 'https://app.powerbi.com/groups/ec6868c5-0254-486e-be08-f21f260b7d74/lakehouses/30f6a568-d239-4461-a604-996f090f4b7d' \
  --auth user \
  -o sales.ossie.yaml
```

**DESCRIBE or INFORMATION_SCHEMA export.** `-i` may be `.csv`, `.tsv`, a
`.json` array of row objects, or `.jsonl` (one object per line). This path
does not call Fabric and does not use `--auth`. `--table` is required when
the file does not name the table, and it selects one table when the file
lists several. `--schema` defaults to `dbo`, or to the schema already in the
file. `--table` and `--schema` are rejected on a connection file.

```bash
uv run ossie-fabric import -i orders.describe.csv --table orders --schema dbo -o orders.ossie.yaml
```

Ids or `--lakehouse-url` may be combined with a connection file or a DESCRIBE
file when the ids agree. They are stored on the model. A DESCRIBE file still
does not sign in.

### Outputs

The document is written only to `-o`. Stdout is empty.

- `version` is `0.3.0.dev0`. The model `name` is `model_name`, the lakehouse
  display name, or, for a DESCRIBE file, the table name.
- A live lakehouse produces one `datasets` entry per table. A DESCRIBE file
  produces one dataset for that one table. Relationships and metrics are
  empty unless the connection file supplies `passthrough`.
- `nonportable_extensions` with `vendor_name: FABRIC` record the workspace,
  lakehouse, and SQL endpoint on the model; schema, table name, format,
  location, partitions, and any shortcut source on each dataset; and the
  Delta type and nullability on each field.
- Notices go to stderr as `Conversion notices (N):` and `  [scope] message`.
  Errors go to stderr as well.
- Before the write, the document is checked with the pinned Ossie validator
  (`ossie/validation/validate.py` and `ossie/core-spec/ossie-schema.json` from
  the submodule, the installed wheel's bundled copy, or `$OSSIE_REPO`). A
  validation failure exits 1 and does not write `-o`. An existing file is
  left in place.

Exit codes: **0** the file was written, **1** conversion, validation, or I/O
failure, or `--strict` after notices (the file is already written), **2**
usage error.

## Install

Check out the repository's `ossie` submodule
(`git submodule update --init ossie`), then install from this directory.
A run from this checkout loads that submodule's validator.

```bash
uv sync
```

`import` validates the Ossie document with `ossie/validation/validate.py` and
`ossie/core-spec/ossie-schema.json` before it writes `-o`. When validation
fails, the command prints the errors and exits 1 without writing the output
file. Wheels bundle the pinned validator, so an installed package validates
outside this checkout. Set `OSSIE_REPO` to the root of another apache/ossie
checkout to validate with that tree.

The console script is `ossie-fabric`. `python -m ossie_fabric` runs the same CLI.

## Authentication

Live import requests two audiences. Tokens and client secrets are never printed.
Identity-library exception text is not printed either, because those messages
can echo secrets.

- Fabric REST: `https://api.fabric.microsoft.com/.default`
- OneLake DFS: `https://storage.azure.com/.default`

Choose the mode with `ossie-fabric import --auth <mode>` or with `auth:` in the
connection file. The flag wins when both are set. The default is `auto`.

| Mode | When to use it | What it does |
| --- | --- | --- |
| `auto` | Default | Uses the first non-interactive identity whose environment is set, in the order below. Signs a user in only in an interactive terminal that is not CI. Otherwise it fails. It does not probe the instance metadata service. |
| `service-principal` | CI/CD with a secret or certificate | `EnvironmentCredential` only. Never prompts. |
| `workload-identity` | CI/CD with OIDC, no secret | `WorkloadIdentityCredential` and `AZURE_FEDERATED_TOKEN_FILE`. Never prompts. |
| `managed-identity` | Azure VM, App Service, Container Apps, AKS pod identity | `ManagedIdentityCredential`. Never prompts. |
| `mi-federation` | App registration that trusts a user-assigned managed identity | Exchanges a managed-identity token for an app token. Never prompts. |
| `user` | A person at a laptop | Existing `az login`, then device code. Refused when CI is detected. |

`auto` checks, in order:

1. Service principal: `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, and `AZURE_CLIENT_SECRET` or `AZURE_CLIENT_CERTIFICATE_PATH`.
2. Workload identity: the same tenant and client id, plus `AZURE_FEDERATED_TOKEN_FILE`.
3. Managed-identity federation: the same tenant and client id, plus `OSSIE_FABRIC_MI_CLIENT_ID`.
4. Hosted managed identity: `IDENTITY_ENDPOINT`, `MSI_ENDPOINT`, or `AZURE_POD_IDENTITY_AUTHORITY_HOST`.
5. User sign-in, only when stdin is a TTY and no CI variable is set.

A secret wins over a federated token file when both are set. `CI=false` (also `0`, `no`, `off`) is not treated as CI. `CI`, `GITHUB_ACTIONS`, `TF_BUILD`, `BUILD_BUILDID`, `GITLAB_CI`, and the other common runner variables are.

This converter does not call `DefaultAzureCredential`. That chain can probe IMDS and can open a browser. Each mode constructs one credential type. `azure-identity` 1.27.1's `DefaultAzureCredential` does include `WorkloadIdentityCredential`, which reads `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, and `AZURE_FEDERATED_TOKEN_FILE`. That was read from the installed library, not from a live token exchange.

### CI/CD service principal

```bash
export AZURE_TENANT_ID=...
export AZURE_CLIENT_ID=...
export AZURE_CLIENT_SECRET=...
# certificate instead of a secret:
# export AZURE_CLIENT_CERTIFICATE_PATH=/path/to/cert.pem
# export AZURE_CLIENT_CERTIFICATE_PASSWORD=...
# export AZURE_CLIENT_SEND_CERTIFICATE_CHAIN=true

uv run ossie-fabric import --auth service-principal -i connection.yaml -o sales.ossie.yaml
```

`auto` selects this mode when those variables are set, including in CI, so an existing pipeline does not need the flag. The app's service principal must be a member of the Fabric workspace (Viewer is enough to read tables; that role was not confirmed with a live call).

In the Fabric admin portal, **Service principals can call Fabric public APIs** controls whether service principals may call Fabric CRUD APIs. Microsoft Learn documents that name, that the setting is enabled by default for new customers, and that the service principal must be in the allowed security group when the setting is restricted. Managed identities and workload-identity apps are service principals in Entra, so they are expected to need the same setting. That expectation was not confirmed with a live Fabric call.

### Local user sign-in

```bash
uv run ossie-fabric import --auth user -i connection.yaml -o sales.ossie.yaml
```

The converter first calls `AzureCliCredential` (`az login` already done; this process does not run `az login`). If that cannot return a token, it prints a device-code URL and code on stderr and waits. Device code works in a terminal on Windows, macOS, and Linux, including SSH, because it does not open a localhost browser. An encrypted MSAL cache named `ossie-fabric` is used when the identity library can open one, so a later run can skip the prompt. There is no unencrypted token file.

`auto` does this only when no non-interactive identity is configured, stdin is a terminal, and the process is not in CI. `--auth user` is allowed without a TTY (the code is printed to stderr) and is refused when CI is detected, so a pipeline cannot wait on a person.

Set a public client id with `auth_client_id` in the connection file or `OSSIE_FABRIC_CLIENT_ID`. If neither is set, device code uses the public client id built into `azure-identity` (the Azure CLI first-party app). Whether that app has the Fabric delegated permissions below was not verified. Use your own public client if consent fails.

Microsoft's Fabric API quickstart registers a public client with redirect URI `http://localhost` and requests `https://api.fabric.microsoft.com/Workspace.ReadWrite.All` and `https://api.fabric.microsoft.com/Item.ReadWrite.All`. The list-tables REST page instead lists delegated scopes `Lakehouse.Read.All` or `Lakehouse.ReadWrite.All`. OneLake uses `https://storage.azure.com/.default` (delegated `user_impersonation` on Azure Storage). Which of those a tenant must consent for this converter was not verified with a live sign-in. The signed-in user needs access to the workspace.

`auth_tenant_id`, or `AZURE_TENANT_ID` when that is set, is passed as the user tenant. It does not by itself select service-principal mode.

### Workload identity federation (OIDC, no secret)

```bash
export AZURE_TENANT_ID=...
export AZURE_CLIENT_ID=...          # app registration client id
export AZURE_FEDERATED_TOKEN_FILE=...  # path to the OIDC token, not the token itself
uv run ossie-fabric import --auth workload-identity -i connection.yaml -o sales.ossie.yaml
```

`WorkloadIdentityCredential` reads those three values. The file contents are never logged. Typical setup, not executed here:

- GitHub Actions: federated credential on the app, issuer `https://token.actions.githubusercontent.com`, subject `repo:ORG/REPO:ref:refs/heads/BRANCH`, then `azure/login` with `client-id`, `tenant-id`, and `allow-no-subscriptions: true` (or the GitHub OIDC token written to `AZURE_FEDERATED_TOKEN_FILE` yourself).
- Azure DevOps: a federated credential whose subject matches the service connection, and the pipeline sets the same three variables.

`auto` selects this mode when the token file variable is set and no client secret or certificate is set.

### Managed identity

```bash
# system-assigned on the VM, App Service, or pod running this process
uv run ossie-fabric import --auth managed-identity -i connection.yaml -o sales.ossie.yaml

# user-assigned: AZURE_CLIENT_ID is the managed identity's client id, not an app secret
export AZURE_CLIENT_ID=...
uv run ossie-fabric import --auth managed-identity -i connection.yaml -o sales.ossie.yaml
```

Add that identity to the Fabric workspace with read access. `auto` selects managed identity only when `IDENTITY_ENDPOINT`, `MSI_ENDPOINT`, or `AZURE_POD_IDENTITY_AUTHORITY_HOST` is set. It does not call the instance metadata service on its own, so a VM system-assigned identity needs the explicit flag. A leftover `AZURE_CLIENT_SECRET` is ignored in this mode. Not verified with a live metadata endpoint.

### App registration that trusts a user-assigned managed identity

This is not what `DefaultAzureCredential` or `WorkloadIdentityCredential` do. The converter implements it with `ManagedIdentityCredential` plus `ClientAssertionCredential`.

On the app registration, add a federated identity credential (Microsoft Learn, "Configure an application to trust a managed identity"):

| Field | Value |
| --- | --- |
| Issuer | `https://login.microsoftonline.com/{tenant-id}/v2.0` |
| Subject | The managed identity's object (principal) id, not its client id |
| Audience | `api://AzureADTokenExchange` |

```bash
export AZURE_TENANT_ID=...
export AZURE_CLIENT_ID=...                 # app registration client id
export OSSIE_FABRIC_MI_CLIENT_ID=...       # user-assigned managed identity client id
uv run ossie-fabric import --auth mi-federation -i connection.yaml -o sales.ossie.yaml
```

The converter asks the managed identity for `api://AzureADTokenExchange/.default` and exchanges that assertion for a Fabric token for `AZURE_CLIENT_ID`. The assertion is not logged. `auto` selects this mode when `OSSIE_FABRIC_MI_CLIENT_ID` is set and no secret, certificate, or federated token file is set. The exchange was checked against the Microsoft sample and `azure-identity`'s constructors, not against a live tenant.

`auth_mi_client_id` in the connection file overrides `OSSIE_FABRIC_MI_CLIENT_ID`.

### Fabric workspace identity

Do not set `auth: workspace-identity`. The converter rejects it.

A Fabric workspace identity is a service principal that Fabric creates and manages for a workspace. Microsoft Learn describes it as an authentication method for Fabric items in that workspace (OneLake shortcuts, pipelines, semantic models, and Dataflows). The authenticate-with-workspace-identity article says Fabric issues a workspace identity token at run time to an identity that has an admin, member, or contributor role on the workspace. There is no client secret for an outside process to present, and this converter has no Fabric-item runtime in which to ask for that token. That limit was read from those docs, not from a failed live call.

### What was not verified against a tenant

No mode was signed in against a real Entra tenant or a real Fabric workspace. The checks are constructor and mode-selection tests with the identity classes replaced. In particular, these are unverified live: device code against Fabric, the Azure CLI public client id's Fabric consent, the minimum delegated scope set, the workspace role required to list tables, IMDS and App Service managed identity, a GitHub or Azure DevOps OIDC exchange, and the managed-identity federated exchange.

## Connection file (contract extension)

`-i` is an optional YAML or JSON **connection document**, not a vendor model file.
ossie-cli still passes a single path. The document is offline when it contains
`catalog` (no network and no credentials). Otherwise it is live and needs the ids
or names below.

You can skip the file and pass the ids, or a portal URL, on the command line.
`--auth` still applies. When `-i` and the flags both set an id, the values must
match. Passing only one of `--workspace-id` and `--lakehouse-id` is an error.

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
`description`). That is the form used by tests. Column `type`
is a Delta type string such as `long` or `decimal(10,2)`, or the nested JSON
form Delta stores in `schemaString`.

```bash
# offline snapshot (no Azure credentials)
uv run ossie-fabric import \
  -i tests/fixtures/sales.fabric.yaml \
  -o /tmp/sales.ossie.yaml

# live lakehouse from a connection file; auth mode defaults to auto
uv run ossie-fabric import -i connection.yaml -o sales.ossie.yaml

# same live import with ids and no connection file
uv run ossie-fabric import \
  --workspace-id ec6868c5-0254-486e-be08-f21f260b7d74 \
  --lakehouse-id 30f6a568-d239-4461-a604-996f090f4b7d \
  --auth user \
  -o sales.ossie.yaml

# ids parsed from a Power BI or Fabric portal URL (query string ignored)
uv run ossie-fabric import \
  --lakehouse-url 'https://app.powerbi.com/groups/ec6868c5-0254-486e-be08-f21f260b7d74/lakehouses/30f6a568-d239-4461-a604-996f090f4b7d?experience=power-bi' \
  --auth user \
  -o sales.ossie.yaml
```

`--lakehouse-url` accepts `app.powerbi.com`, `app.fabric.microsoft.com`, and other
`powerbi.com` / `fabric.microsoft.com` portal hosts. The path must contain
`/groups/{workspace-id}/lakehouses/{lakehouse-id}`. A URL that does not match
exits 2 with the reason on stderr.

## DESCRIBE export (no sign-in)

A saved `DESCRIBE` result is a file. Import does not call Fabric and does not
use `--auth`.

Spark SQL in a lakehouse notebook (`DESCRIBE TABLE` and `DESCRIBE TABLE EXTENDED`)
returns `col_name`, `data_type`, and `comment`. Extended output adds a blank
line, then `# Detailed Table Information` (`Table`, `Name`, `Comment`,
`Location`, `Provider`) and optionally `# Partition Information`. Basic
`DESCRIBE` does not include the table name, so pass `--table`.

```python
spark.sql("DESCRIBE TABLE EXTENDED orders").toPandas().to_csv("orders.describe.csv", index=False)
```

The SQL analytics endpoint speaks T-SQL and has no `DESCRIBE TABLE`. Export the
column list instead, then download CSV (or JSON) from the query editor:

```sql
SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, DATA_TYPE, IS_NULLABLE,
       NUMERIC_PRECISION, NUMERIC_SCALE
FROM INFORMATION_SCHEMA.COLUMNS
WHERE TABLE_NAME = 'orders'
ORDER BY ORDINAL_POSITION;
```

`sp_describe_first_result_set` CSV is also accepted when the headers are
`name`, `system_type_name`, and `is_nullable`.

Accepted files: `.csv`, `.tsv`, a `.json` array of row objects, and `.jsonl`.
Spark types and comments map like a live Delta import. Spark `DESCRIBE` has no
nullability. T-SQL `IS_NULLABLE` is kept. `decimal` plus precision and scale
becomes `decimal(p,s)`.

```bash
uv run ossie-fabric import -i orders.describe.csv -o orders.ossie.yaml
uv run ossie-fabric import -i orders.describe.json --table orders --schema dbo -o orders.ossie.yaml
```

`--table` must match the name in the file when the file has one. If the file
lists several tables, `--table` chooses one. Ids or `--lakehouse-url` can be
added and are stored on the model; they are not required and do not sign in.

`--strict` exits 1 when any notice was produced, after the output file is written.
`-q` / `--quiet` hides notices and does not change the exit code. Notices go to
stderr as `  [scope] message`. The document is written only to `-o`.

Exit codes: **0** file written, **1** conversion or I/O failure (or `--strict`
with notices), **2** usage error.

## How columns are read

`GET https://api.fabric.microsoft.com/v1/workspaces/{workspaceId}/lakehouses/{lakehouseId}/tables`
lists tables (name, type, format, location) and is paginated. It does not return
columns. A shortcut-backed table is `External`. Its `location` is the path
inside this lakehouse, not the place the data is copied from. That source is
read separately; see [Shortcut sources](#shortcut-sources).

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

## Shortcut sources

A live import then calls

`GET https://api.fabric.microsoft.com/v1/workspaces/{workspaceId}/items/{lakehouseId}/shortcuts`

The lakehouse id is the item id. Pages use `continuationToken`. The call uses
the same Fabric token as the table list. Shortcuts under `Files` are ignored.
A table matches a shortcut when `path` and `name` join to its `Tables` location:

- `Tables/{table}` matches path `Tables` and that table name.
- `Tables/{schema}/{table}` matches path `Tables/{schema}` and that table name.
- A schema shortcut at `Tables/{schema}` matches each `External` table nested
  under it. The dataset keeps that shortcut and sets `relative_path` to the
  remainder, so a later step can recreate one schema shortcut rather than one
  shortcut per table. A `Managed` table in the same schema is left alone.

The dataset `FABRIC` extension gains `shortcut` when a match is found:

```yaml
shortcut:
  path: Tables/crm
  name: events
  target:
    type: OneLake
    oneLake:
      workspaceId: 55555555-5555-5555-5555-555555555555
      itemId: 66666666-6666-6666-6666-666666666666
      path: Tables/finance/events
      connectionId: aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee
  target_item:
    type: MirroredAzureDatabricksCatalog
    id: 66666666-6666-6666-6666-666666666666
    workspace_id: 55555555-5555-5555-5555-555555555555
    display_name: finance_catalog
```

`target` keeps the fields the shortcuts API returned: `type` and the
type-specific object (`oneLake`, `adlsGen2`, and the other documented
targets). Keys and values that look like secrets (passwords, account keys,
SAS signatures) are dropped. `connectionId` is kept; it identifies a Fabric
connection and is not a credential. `is_shortcut_transform` and `transform`
are kept when the API sends them.

`target_item` is not part of the shortcut payload. List Shortcuts does not say
whether a OneLake target is a lakehouse or a mirrored Azure Databricks catalog.
For each distinct OneLake target other than the lakehouse being imported, the
import reads `GET /workspaces/{workspaceId}/items/{itemId}` and stores that
item's `type`, `id`, `workspaceId`, and `displayName`. `display_name` is the
Fabric item name. The API does not return a Databricks workspace name, and
this converter does not invent one. The mirrored-catalog item API is not
called. A target that is the lakehouse being imported is recorded from the
lakehouse read already done, with type `Lakehouse` unless that read included
a type. If the item read fails, the shortcut is still stored without
`target_item`, and a notice says the type was omitted.

If the shortcuts call fails or is not permitted, import continues, writes the
tables, and emits a notice. Those datasets have no `shortcut` object.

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
| Shortcut path, name, target, and OneLake item type | dataset `FABRIC` extension `shortcut` |
| Original Delta type and nullability | field `FABRIC` extension |

`timestamp` is mapped to `DateTimeTz` because Spark stores it as an instant.
`timestamp_ntz` has no offset, so it is `DateTime`. Portable expressions are
`expression.sql` only. The current spec renamed `expression.dialects` to
`nonportable_dialects`; this converter does not emit dialect entries.

Relationships and metrics are not inferred. A connection file may still carry
`passthrough` and `preserved_extensions` so those values are copied onto the
Ossie document.

`data` values are JSON objects. Dates, timestamps, and non-finite floats are rejected.

## Limitations

- Import only. There is no `export` subcommand. Shortcut sources are recorded so a later step could recreate them. This converter does not create shortcuts.
- A shortcuts listing that fails or is not permitted does not fail the import. Tables are still written, without `shortcut`, and a notice is emitted.
- Shortcut credentials are not stored. A Databricks workspace name is not invented when the item read does not return one.
- Parquet Delta checkpoints are not read.
- At most 100 newest JSON commits are scanned for `schemaString`.
- Non-Delta formats (CSV and others) become datasets without fields.
- No primary keys, relationships, or metrics are inferred from column names.
- The `FABRIC` token is not in the upstream vendor registry yet.
- A connection file without `catalog` needs network access and one of the Entra modes above.
  File-only use, including CI of this converter, stays on the embedded catalog.
- `auto` does not probe the instance metadata service. A VM system-assigned identity needs `--auth managed-identity`.
- Fabric workspace identity is rejected. Fabric does not give this process a way to mint that token.

## Development

```bash
uv sync
uv run pytest
```

The sales fixture is `tests/fixtures/sales.fabric.yaml`. Its expected Ossie
document is `tests/fixtures/sales.ossie.yaml`. Tests mock HTTP; they do not
call Fabric. `tests/test_validate.py` checks that import runs the submodule
validator before writing, rejects an invalid document, and that an installed
wheel still validates outside the checkout. It also runs
`ossie/validation/validate.py` on the written sales document (and
`/tmp/apache-ossie` when that checkout is present).

## Next steps

- Register `FABRIC` in `apache/ossie` `extensions/vendors.md`.
- Read Parquet checkpoints, or fall back to the SQL analytics endpoint when the
  JSON log no longer contains `schemaString`.
- Add export when there is a Fabric write path worth supporting.
- Add an ossie-cli adapter (`import` with `-i` and `-o`) until the
  generic adapter in the converter contract exists. `load --local` requires that
  adapter today.
