Feature: Deadline reminders follow every confirmed open Deadline

  A Deadline reminder posts to the Project private channel for every confirmed,
  open Deadline, including an internal follow-up. Completing or cancelling the
  Deadline stops later reminders. A moved date reschedules them.

  Scenario: Every confirmed open Deadline is reminded, including an internal follow-up
    Given an open Project with a private channel
    And a confirmed court Deadline due today
    And an internal follow-up Deadline due today
    When the Deadline reminder sweep runs
    Then the Project private channel receives a reminder for each open Deadline

  Scenario: Completing a Deadline stops its reminders
    Given an open Project with a private channel
    And an internal follow-up Deadline due today
    When the Deadline reminder sweep runs
    And the lawyer completes the Deadline
    And the Deadline reminder sweep runs
    Then the Project private channel receives no further reminder

  Scenario: Cancelling a Deadline stops its reminders
    Given an open Project with a private channel
    And an internal follow-up Deadline due today
    When the Deadline reminder sweep runs
    And the lawyer cancels the Deadline
    And the Deadline reminder sweep runs
    Then the Project private channel receives no further reminder

  Scenario: A moved Deadline date reschedules its reminders
    Given an open Project with a private channel
    And an internal follow-up Deadline due today
    When the Deadline reminder sweep runs
    And the lawyer moves the Deadline three days later
    And the Deadline reminder sweep runs
    Then the Project private channel receives no further reminder
    And the moved Deadline is not due for a reminder today
