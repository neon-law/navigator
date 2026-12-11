---
title: "Navigator MCP"
description: "Navigator MCP is the workspace's agent surface."
---

Navigator MCP exposes one tool catalog through A2A and MCP so clients can drive Neon Law Navigator's workflows.

- **A2A** (Agent2Agent) serves a session-gated agent card at `/app/api/mcp.json` and JSON-RPC at `/app/api/mcp/rpc`.
  Callers name the tool in `metadata.skill`. A pluggable [`AgentRouter`](../../portal/src/agent_router.rs) can map
  free-form messages to tools when configured.
- **MCP** uses JSON-RPC at `/app/mcp`. Every request requires an authenticated connection. ChatGPT uses Navigator
  sign-in and OAuth consent. The server checks MCP access, tool scope and Project participation. See [Connect Navigator
  to ChatGPT](../connect-navigator-to-chatgpt.md).

A2A routing can use an [LLM](llm.md) or a rules engine through the same interface.

The same catalog's read-only tools are what an [Assistant Chat](assistant-chat.md) may call while it answers.

Skill names are mirrored across both protocols by [`mcp::tools::list_tools()`](../../mcp/src/tools/mod.rs): the MCP tool
name and the A2A skill id are one bare string (`create_person`). The server names itself in `serverInfo`, so a client
that flattens several MCP servers into one list groups these by the server rather than by a prefix on every tool.

- Card builder: [`portal::a2a`](../../portal/src/a2a.rs) Router trait:
  [`portal::agent_router`](../../portal/src/agent_router.rs) Tool registry: [`mcp::tools`](../../mcp/src/tools/mod.rs)
