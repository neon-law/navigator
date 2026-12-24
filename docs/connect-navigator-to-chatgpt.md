# Use Neon Law Navigator in ChatGPT

[Contact Guieb & Shook](https://www.guiebshook.com/contact) to request access to the signed-in tools. An Owner can grant
or revoke MCP access on the Person’s admin page.

## Connect Navigator

1. In [ChatGPT Plugins](https://chatgpt.com/plugins), click **Add**, choose **Add custom MCP server**, and name it
   **Navigator**.
2. Under **Connection**, choose **Server URL** and enter `https://www.guiebshook.com/portal/mcp`. Set
   **Authentication** to **OAuth**.
3. Open **Advanced OAuth settings**. Keep **User-Defined OAuth Client** selected, enter `navigator-chatgpt` as the
   **OAuth client ID**, and leave **OAuth client secret** blank. Keep the **Token endpoint auth method** set to `none`
   and leave `navigator.formation` checked under **Default scopes**.
4. Review the notice, check **I understand and want to continue**, and click **Create as a plugin**. Click
   **Continue to Navigator**, sign in, and click **Allow access** to connect or **Cancel** to leave.
5. Open the Navigator plugin and click **Try in chat**. Ask “Use Navigator to list public templates.” Look for
   the template names and links in the response.

For staging, use a separate connection to `https://www.neonlaw.com/portal/mcp` with an invited test account.

## Practice with a Mutual NDA using Bloom’s taxonomy

The six steps climb [Bloom’s taxonomy](https://en.wikipedia.org/wiki/Bloom%27s_taxonomy), in the Anderson and Krathwohl
revision. Use ChatGPT to find the template and review fictional answers. [Use Navigator in
Claude](connect-navigator-to-claude.md) runs the same exercise in Claude.

Enter the answers in the [Mutual NDA preview](https://www.neonlaw.com/notations/mutual-nda). Practice answers stay in
the browser. For a guided example, open the [Mutual NDA workshop](https://www.neonlaw.com/workshops/mutual-nda).

1. **Remember.** Ask ChatGPT to find the Mutual Non-Disclosure Agreement in Navigator’s public template catalog
   and give you the official link.
2. **Understand.** Ask ChatGPT what makes the agreement mutual. Check the **Purpose and information** section
   to see how the template allows each party to disclose and receive information.
3. **Apply.** Open the preview and answer the six editable questions with these fictional values.

   - **Company** — Example Lantern LLC
   - **Other party** — Example Orchard Inc.
   - **Effective date** — December 6, 2026
   - **Business purpose** — evaluating a potential partnership to develop a sample inventory app
   - **Business term** — six months
   - **Business survival** — two years after termination

   Click **Continue** through the informational steps.
4. **Analyze.** Read the populated **Body**. Find the names, date, purpose, and both periods. Explain the
   difference between the window for disclosing information and how long confidentiality duties continue.
5. **Evaluate.** Identify the information to confirm for an actual agreement, including governing law, the
   arbitration seat, notice contacts, and signatories. Compare the preview against your fictional inputs.
6. **Create.** Ask ChatGPT to turn your findings into a draft review checklist using only the fictional details.
   Keep the checklist with the exercise and leave the preview’s signature fields blank.

## Prepare a Nevada LLC draft

Ask “Help me prepare Nevada Articles of Organization.” Choose **My personal Project** to start or resume your own
formation. Navigator asks one question at a time and saves each answer. Select the business by name if you have several
drafts. You can [continue on the website](https://www.neonlaw.com/notations/nevada-llc-formation/start). Navigator saves
answers in your Project and generates your draft PDF.

If you are a participating lawyer, you can choose an eligible client Project when starting a workflow. Follow the
approval link to Navigator, click **Allow Project**, and return to ChatGPT to continue. The approval applies to that
Project for the life of the connection's access token.

Download your draft from the private link and check the official form, including any fields still to complete. You
decide when to sign and file. Self-service provides document preparation. Legal advice requires an active retainer with
Neon Law for this matter. You can [request lawyer review](https://www.guiebshook.com/contact) separately. You pay for
review only after you approve the fee.

## Verify the connection

In an invited test account, start a formation with synthetic data. Resume it in another chat, finish the questions, and
check that the downloaded PDF contains the saved company name. Confirm a second account cannot retrieve the draft. Test
revoked access on an existing connection and confirm an anonymous tool call receives an OAuth challenge.

## Publish in the ChatGPT directory

Zip the contents of the [plugin package](../plugins/neon-law-navigator/) at the archive root, including the MCP
manifest. Upload the ZIP to the [publisher dashboard](https://platform.openai.com/plugins) under the verified
organization. For a staging scan, make a separate archive for the Staging draft. Use the staging host in all Navigator
URLs, including the website, support, privacy, terms, MCP, and OAuth URLs.

Store the exact dashboard token as `NAVIGATOR_OPENAI_APP_CHALLENGE` in the target deployment's own Secret Manager.
[Apply the web Secret and restart the web Deployment](deployment-secrets.md#the-published-record). Confirm that the
deployment's canonical host returns the exact token as plain text at `/.well-known/openai-apps-challenge`.

Verify the domain in the dashboard, connect the registered OAuth client, and scan the hosted tools. Run the review cases
with an invited synthetic account. Add the recording and reviewer credentials in the dashboard and submit the tested
version.

[OpenAI submission guide](https://developers.openai.com/plugins/deploy/submission)
