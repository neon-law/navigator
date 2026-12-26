Feature: One-way sync of Navigator Persons into the Firm's DocuSign address book
  Lawyers send envelopes by hand without retyping names or addresses. Every
  Person participating in an open Project becomes a DocuSign contact in the
  owning Firm's address book, with their primary email marked first as the
  preferred address. Navigator remains the sole source of truth and nothing
  edited in DocuSign writes back.

  Scenario: Open-Project Persons sync one way with dry-run, preferred email, updates, and closure
    Given a synthetic Firm with two open Projects and a participating Person with an alias
    When a dry-run DocuSign contact sync runs for the Firm
    Then the sync report plans 1 create with the primary email marked preferred and writes nothing remotely
    When a live DocuSign contact sync runs for the Firm
    Then the Firm's DocuSign address book holds 1 contact with the primary email first
    When the contact is edited directly in DocuSign
    And a live DocuSign contact sync runs for the Firm
    Then Navigator's Person record is unchanged and DocuSign is restored from Navigator
    When the Person is renamed in Navigator
    And a live DocuSign contact sync runs for the Firm
    Then the DocuSign contact carries the updated Navigator name
    When both open Projects are closed
    And a live DocuSign contact sync runs for the Firm
    Then the Firm's DocuSign address book holds 0 contacts

  Scenario: Unbound remote matches are reported for review and Firms remain isolated
    Given two synthetic Firms where Firm A has existing and ambiguous remote DocuSign contacts
    When a live DocuSign contact sync runs for Firm A
    Then the sync report flags 1 needs_review, 1 ambiguous, and excludes Firm B's Person
