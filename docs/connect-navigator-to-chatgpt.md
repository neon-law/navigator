# Use Neon Law Navigator in ChatGPT

[Contact Neon Law](https://www.neonlaw.com/contact) to request access. An Owner can grant or revoke MCP access on the
Person’s admin page. Connect the Navigator plugin in ChatGPT and approve the connection.

For production, use Streamable HTTP at `https://www.neonlaw.com/app/mcp`. For staging, create a separate connection to
`https://staging.neonlaw.com/app/mcp`. Choose OAuth with the registered public client ID `navigator-chatgpt` and scope
`navigator.formation`. The client uses PKCE without a client secret. Each host opens its own Navigator sign-in page and
asks you to allow the connection. Reconnect a previously anonymous installation with OAuth. Use a synthetic invited
account for staging.

## Prepare a Nevada LLC draft

Ask “Help me prepare Nevada Articles of Organization.” Choose **My personal Project** to start or resume your own
formation. Navigator asks one question at a time and saves each answer. Select the business by name if you have several
drafts. You can also [continue on the website](https://www.neonlaw.com/notations/nevada-llc-formation/start). A lawyer
can authorize a participating client Project during sign-in, then select that Project in chat. Navigator saves answers
in the selected Project and generates its draft PDF from those answers.

Download your draft from the private link and check the official form, including any fields still to complete. You
decide when to sign and file. Self-service provides document preparation. Legal advice requires an active retainer with
Neon Law for this matter. You can [request lawyer review](https://www.neonlaw.com/contact) separately. You pay for
review only after you approve the fee.

## Verify the connection

In an invited test account, start a formation with synthetic data. Resume it in another chat, finish the questions, and
check that the downloaded PDF contains the saved company name. Confirm a second account cannot retrieve the draft. Test
revoked access on an existing connection and confirm an anonymous tool call receives an OAuth challenge.

## Publish in the ChatGPT directory

Zip the contents of the [plugin package](../plugins/neon-law-navigator/) at the archive root, including the MCP
manifest. Upload the ZIP to the [publisher dashboard](https://platform.openai.com/plugins) under the verified
organization. Set `NAVIGATOR_OPENAI_APP_CHALLENGE` in the target deployment to the exact token from the dashboard. The
website serves it as plain text at `/.well-known/openai-apps-challenge` on the deployment's canonical host. Verify the
domain in the dashboard, connect the OAuth client, and scan the hosted tools. Run the review cases with an invited
synthetic account, supply the recording and reviewer credentials through the dashboard, and submit the tested version.
[OpenAI submission guide](https://developers.openai.com/plugins/deploy/submission)
