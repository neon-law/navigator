# Code graph

Agents read a shared code graph of this repository instead of searching and reading whole files. The graph answers
"where is this defined?", "who calls this?", and "what breaks if I change it?" in one call. It is
[SpannerCG](https://github.com/cloudspannerecosystem/spannercg), an open-source indexer and MCP server, storing the
graph in Cloud Spanner.

## Where it runs

| Piece | Value |
| --- | --- |
| Google Cloud project | the code-graph project; CI reads it from the `CODE_GRAPH_PROJECT` secret |
| Spanner instance | `spanner-code-knowledge` (Enterprise edition, `regional-us-central1`) |
| Registry database | `codegraph-registry` |
| Repository binding | `spannercg.json` (the repo ID and exclude patterns; no cloud coordinates) |
| Freshness | `.github/workflows/code-graph.yml` syncs each Rust change on `main` while `CODE_GRAPH_ENABLED` is `true` |

The graph holds symbols, call paths, and source for this public repository only. Client Project repositories and client
data never go into it.

The instance starts as a Spanner free trial instance, which lasts 90 days. A paid instance of 100 processing units costs
about $90 a month. Deleting the instance stops all charges, and setting `CODE_GRAPH_ENABLED` to anything but `true`
stops the sync job; the graph is rebuilt from source by re-running the index, so nothing is lost.

## Connect an agent

Ask an Owner for `roles/spanner.databaseReader` on the instance, then:

```bash
npm i -g @google-cloud/spannercg
gcloud auth login
gcloud auth application-default login
spannercg connect --project <code-graph-project> --instance spanner-code-knowledge --registry-db codegraph-registry
```

`connect` offers to add the MCP server to the coding agents it finds. Claude Code and Codex can install the plugin
instead:

```bash
claude plugin marketplace add cloudspannerecosystem/spannercg
claude plugin install spannercg@spannercg
```

## Which agents can use it

The MCP server is the local command `spannercg serve --mcp` over stdio. Any agent that starts a local MCP server and has
Google Cloud read credentials can use it: Claude Code, Codex, Cursor, Gemini CLI, and Devin (with a read-only identity
in its machine). Agents that accept only remote HTTPS MCP connectors, such as ChatGPT, Grok, and Obvious, need a hosted
endpoint in front of the server first.

## Keep it current

CI authenticates with direct workload identity federation (`CODE_GRAPH_WIF_PROVIDER`): the provider admits only
`neon-law/navigator` on `refs/heads/main`, and that identity holds `roles/spanner.databaseUser` on the instance. There
is no service account key. To rebuild by hand from a checkout:

```bash
rust-analyzer scip . --output /tmp/rust.scip
spannercg index --scip /tmp/rust.scip
```
