---
title: "MCP Authorization Code"
description: "A one-use credential for connecting ChatGPT to a Navigator account."
---

Navigator issues an MCP Authorization Code after the signed-in Person approves the connection. The code expires in five
minutes. ChatGPT exchanges it for access to the selected deployment by presenting its PKCE verifier.

Code: `store::mcp_authorization_codes::issue`, `store::mcp_authorization_codes::redeem`.

The table is `mcp_authorization_code`.
