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

# Shared Microsoft converter fixtures

`sales_model.bim`, `sales_model.tmdl`, `mini-pbip/`,
`snowflake_semantic_view_0_1_1.yaml`, and `dax_features.bim` are the Power BI
and Ossie inputs both language ports convert. `dax_features.bim` covers
dataset-scoped measures, `ROUNDUP`, `AVERAGEA`, `MINA`, `MAXA`, boolean
comparisons and conditions, and `EVEN` over `BLANK`. `ossie-schema-0.3.0.dev0.json` is the Ossie 0.3 schema
snapshot used by the Microsoft tests. `cases.yaml` lists the CLI commands the
parity suites run. Paths in that file are relative to this fixtures directory.
`input_from` names an earlier case whose output is the input of this case.
