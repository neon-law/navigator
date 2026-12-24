---
title: "MCP Project Grant"
description: "A lawyer's approval to use a client Project with one ChatGPT connection."
---

# MCP Project Grant

A participating lawyer approves an eligible client [Project](project.md) in Navigator when starting a workflow from
ChatGPT. The approval applies to that Project and connection until the connection's access token expires. Navigator
checks current participation and Project eligibility when the lawyer approves the request and each time the connection
uses it.

Code: `store::mcp_authorization_codes::request_project`, `store::mcp_authorization_codes::approve_project`.
