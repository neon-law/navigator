Feature: Read-only per-Project client email readiness plan

  Scenario: Synthetic Projects covering unchecked, checked, and post-draft runs
    Given a synthetic Firm with Projects covering ready status and every hold reason
    When the lawyer requests the client email plan for template "client-update" without checking drafts
    Then the unchecked plan holds the otherwise-ready Project until drafts are checked
    When the lawyer requests the checked client email plan for template "client-update"
    Then the plan lists every readable Project exactly once without sending mail
    And the ready Project includes recipient, Brand CC, portal link, and verified facts
    And each held Project reports its explicit hold reason
    When the lawyer runs the checked plan a second time after drafting the ready Project
    Then the drafted Project is held for an existing unsent draft
    And a client session is refused, a blank template is rejected, and a missing Host holds for missing portal link
