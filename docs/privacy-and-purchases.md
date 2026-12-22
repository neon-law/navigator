# Privacy and purchases

Navigator treats applicable privacy, consumer-protection, professional, and contractual duties as
[Covenants](glossary/covenant.md). These controls support those duties; they do not certify legal compliance.

## Account creation

The [Signup Age Screen](glossary/signup-age-screen.md) precedes password signup. Its signed decision also gates new
provider-created Persons. Existing Persons can sign in. An identity provider may share claims before an unknown user
reaches the screen; no Person is created by that refused callback. The screen does not verify identity or obtain
parental consent. It retains no submitted age or birth date.

## Fonts and analytics

Webfonts come from the site's own assets, including its configured asset origin. Google Fonts is not a runtime font
source. Public pages may load Plausible page analytics; authenticated matter pages do not. Navigator has no session
replay integration. The asset tests and content-security-policy tests guard the browser's external resource boundary.

## Email

Bundled email templates concern account access, a requested contact, or a workflow result. The welcome email links to
sign-in and contains no services promotion. Navigator has no automated marketing campaign sender.

A marketing sender needs a truthful sender and subject, advertisement identification, a valid postal address, a working
opt-out method, and suppression of opted-out recipients. Adding promotional copy to a transactional template changes
that assessment. Provider delivery alone does not supply these controls. See the [FTC's business
guide](https://www.ftc.gov/business-guidance/resources/can-spam-act-compliance-guide-business). Correspondence remains
draft-only for lawyer review under `AGENTS.md`.

## Assistant Chat

Chats expire 30 days after they start. Restricted disaster recovery backups can temporarily retain copies. The
[Assistant Chat retention policy](glossary/assistant-chat.md) describes deletion and recovery.

## Purchases

Billing belongs to a [Project](glossary/project.md). A client pays online through a [Matter
Invoice](glossary/matter-invoice.md) or a [Credit Top-Up](glossary/credit-top-up.md). Navigator sells no subscription.

A plan sold earlier stays bound to its Firm, Stripe account, and accepted terms. The payment schedule and the Legal
Sandbox read its status from Stripe, and access ends at the last verified paid period; a provider outage does not extend
it. The Firm stops a plan's renewal in Stripe, which preserves the paid period, and Navigator records the change at the
next refresh. Ending a plan does not end an attorney-client relationship.

## Copyright notices

DMCA agent designation is an external registration, not something a code change can establish. An authorized operator
checks the [Copyright Office directory](https://www.copyright.gov/dmca-directory/), identifies each service provider's
legal entity and alternate names, registers the approved agent's public contact details, and pays the filing fee. The
operator verifies the public entry and publishes matching notice information on the provider's website. Keep
registration receipts and operational contact decisions in the approved private store, outside this repository.

The [Copyright Office's FAQ](https://www.copyright.gov/dmca-directory/faq.html) explains registration and renewal.
Registration is one condition of the relevant safe harbor; it does not establish all of its conditions. This repository
does not assert that an agent designation is registered or current.
