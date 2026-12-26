---
title: "MCP Authorization Code"
description: "A one-use credential for connecting ChatGPT to a Navigator account."
---

Navigator issues an MCP Authorization Code after the signed-in [Person](person.md) approves the connection. The code
expires in five minutes. ChatGPT exchanges it for access to the selected deployment by presenting its PKCE verifier.

Navigator also stores [MCP Project Grants](mcp-project-grant.md) in this table. Their resource namespace keeps Project
approvals outside the OAuth token exchange.

Code: `store::mcp_authorization_codes::issue`, `store::mcp_authorization_codes::redeem`.

The table is `mcp_authorization_code`.
