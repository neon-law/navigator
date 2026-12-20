---
title: "SSH Public Key"
description: >-
  The public half of a Firm user's SSH key pair, registered once in Navigator and reconciled onto their Forgejo account.
---

A Firm user's SSH public key, owned by one [Person](person.md). A Person registers it once, on `/app/profile` or with
`hudson site person ssh-key add`, and a reconciliation makes it a key on their account on the installation's
[Forge](forge.md).

Code: `store::ssh_public_keys::SshPublicKey`, `store::ssh_public_keys::parse`, `store::ssh_public_keys::sync_person`,
`cloud::forgejo_user_keys::plan`.

- **Public half only.** Parsing refuses anything that looks like a private key, admits only `ssh-ed25519` and the three
  NIST ECDSA curves, checks the base64 body against its declared type, and stores the canonical `<algorithm> <base64>`
  line without its comment, with its OpenSSH `SHA256:` `fingerprint` and a `label`. A fingerprint is live on at most one
  row in the installation.
- **Authoritative only during Firm membership.** While the Person holds a [Person–Firm Role](personfirm-role.md), the
  reconciliation adds missing keys and removes keys Navigator added (titled `navigator:`) that it no longer holds; with
  no membership the desired list is empty. A key Navigator neither holds nor manages is drift, reported by fingerprint
  and never removed.
- **Removal is revocation first.** `revoked_at` drops the key from the desired list at once; the row is deleted only
  after a reconciliation removes it from Forgejo. A Person manages only their own keys; an Owner, or an Admin who may
  manage one of the owner's Firm memberships, may also revoke one.
- The reconciliation runs under a dedicated key-sync identity, never the `navigator-admin` seat or an operator's
  account; see [Forgejo beside Navigator](../forgejo-deployment.md#ssh-public-keys).

The table is `ssh_public_key`.
