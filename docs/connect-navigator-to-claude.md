# Use Neon Law Navigator in Claude

[Contact Guieb & Shook](https://www.guiebshook.com/contact) to request access to the signed-in tools. An Owner can grant
or revoke MCP access on the Person’s admin page. The operator setup for the OAuth client is in [Claude as an MCP
client](claude-mcp-client.md).

## Find the steps in Navigator

Sign in and open **Chat** in the sidebar. The **Use Navigator in Claude** card lists the server URL for the site you are
signed in to and, when the installation configures one, the OAuth client ID Claude signs in with.

![The client Chat page and its install steps](images/connect-claude/client-chat-install-steps.jpg)

Your **Home** page puts **Book a meeting** first. The button opens the matter’s booking page and names its responsible
lawyer.

![The client Home page and its booking button](images/connect-claude/client-home-booking.jpg)

## Connect Navigator

1. In Claude, open **Settings**, then **Connectors**, and click **Add custom connector**. Its
   [guide](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp) shows
   each screen.
2. Name it **Navigator** and enter `https://www.guiebshook.com/app/mcp` as the remote MCP server URL. Use the URL shown
   on your **Chat** page when you sign in to another firm’s site.
3. Open **Advanced settings**. Enter the OAuth client ID from your **Chat** page, or the one your lawyer sends you, as
   the **OAuth Client ID**. Leave the secret blank and click **Add**.
4. Click **Connect**, sign in to Navigator, and review the access before you allow it.
5. In a new chat, open the tools menu and turn on **Navigator**. Ask “Use Navigator to list public templates.” Look for
   the template names and links in the response.

For staging, use a separate connector to `https://www.neonlaw.com/app/mcp` with an invited test account.

## Practice with a Mutual NDA using Bloom’s taxonomy

The six steps climb [Bloom’s taxonomy](https://en.wikipedia.org/wiki/Bloom%27s_taxonomy), in the Anderson and Krathwohl
revision: remember, understand, apply, analyze, evaluate, create. Use Claude to find the template and review fictional
answers.

Enter the answers in the [Mutual NDA preview](https://www.neonlaw.com/notations/mutual-nda). Practice answers stay in
the browser. For a guided example, open the [Mutual NDA workshop](https://www.neonlaw.com/workshops/mutual-nda).

1. **Remember.** Ask Claude to find the Mutual Non-Disclosure Agreement in Navigator’s public template catalog and give
   you the official link.
2. **Understand.** Ask Claude what makes the agreement mutual. Check the **Purpose and information** section to see how
   the template allows each party to disclose and receive information.
3. **Apply.** Open the preview and answer the six editable questions with these fictional values.

   - **Company** — Example Lantern LLC
   - **Other party** — Example Orchard Inc.
   - **Effective date** — December 6, 2026
   - **Business purpose** — evaluating a potential partnership to develop a sample inventory app
   - **Business term** — six months
   - **Business survival** — two years after termination

   Click **Continue** through the informational steps.
4. **Analyze.** Read the populated **Body**. Find the names, date, purpose, and both periods. Explain the difference
   between the window for disclosing information and how long confidentiality duties continue.
5. **Evaluate.** Identify the information to confirm for an actual agreement, including governing law, the arbitration
   seat, notice contacts, and signatories. Compare the preview against your fictional inputs.
6. **Create.** Ask Claude to turn your findings into a draft review checklist using only the fictional details. Keep the
   checklist with the exercise and leave the preview’s signature fields blank.

Self-service provides document preparation. Legal advice requires an active retainer with Neon Law for this matter.

## Use it with ChatGPT

The same server works in ChatGPT with its own OAuth client. See [Use Navigator in
ChatGPT](connect-navigator-to-chatgpt.md).
