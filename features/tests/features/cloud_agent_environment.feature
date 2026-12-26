Feature: Cloud Agents boot ready for the website end-to-end loop

  Cursor and Devin share one bootstrap, so a pin bumped at its source reaches both Software Factories.

  Scenario: The shared bootstrap caches the pinned Chrome for Testing pair
    Given the file ".cursor/install.sh"
    Then it contains each of:
      | chrome-for-testing-public           |
      | CHROME_FOR_TESTING_VERSION          |
      | deploy/src/devx/chrome.rs           |
      | .cache/navigator/chrome-for-testing |
      | chromedriver                        |
      | unzip                               |

  Scenario: The shared bootstrap keeps host linker flags off the wasm build
    Given the file ".cursor/install.sh"
    Then it contains "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS"
    And it does not contain "export RUSTFLAGS"

  Scenario: The shared bootstrap puts navigator and hudson on PATH
    Given the file ".cursor/install.sh"
    Then it contains each of:
      | /usr/local/bin/navigator |
      | /usr/local/bin/hudson    |
      | target/debug/navigator   |
      | target/debug/hudson      |

  Scenario: The shared bootstrap installs the Dioxus CLI Hudson accepts on any glibc
    Given the file ".cursor/install.sh"
    Then it contains the DIOXUS_CLI_VERSION pinned in "deploy/src/devx/webapp.rs"
    And it contains "cargo install dioxus-cli"

  Scenario: Devin's blueprint runs the shared bootstrap instead of repeating its pins
    Given the file ".devin/blueprint.yaml"
    Then it contains "bash .cursor/install.sh"
    And it repeats no CHROME_FOR_TESTING_VERSION pinned in "deploy/src/devx/chrome.rs"
    And it repeats no DIOXUS_CLI_VERSION pinned in "deploy/src/devx/webapp.rs"

  Scenario: AGENTS.md teaches Cursor the browser end-to-end loop
    Given the "Cursor Cloud specific instructions" section of "AGENTS.md"
    Then it contains each of:
      | hudson dev worktree-env up   |
      | hudson dev browser-e2e       |
      | NAVIGATOR_KIND_NO_HOSTPORT   |
      | Chrome for Testing           |
      | NAV_REQUIRE_HARNESS          |
      | A harness skip is not a pass |
      | open-admin-server            |
      | navigator site login         |
      | http://localhost:<port>      |
      | feedback-check               |

  Scenario: AGENTS.md teaches Devin the website loop
    Given the "Devin specific instructions" section of "AGENTS.md"
    Then it contains each of:
      | .devin/blueprint.yaml                                  |
      | bash .cursor/start.sh                                  |
      | hudson dev worktree-env up                             |
      | hudson dev build-webapp                                |
      | cargo run -p neon                                      |
      | NAVIGATOR_TEST_POSTGRES_PORT=25432                     |
      | hudson dev browser-e2e                                 |
      | A harness skip is not a pass                           |
      | open-admin-server                                      |
      | navigator site login                                   |
      | hudson dev worktree-env down                           |
      | cargo test -p features --test cloud_agent_environment |

  Scenario: The browser harness names its prerequisites
    Given the module docs of "server/tests/browser_e2e.rs"
    Then it contains each of:
      | hudson dev worktree-env up |
      | hudson dev browser-e2e     |
      | NAV_REQUIRE_HARNESS        |
      | .devx/env                  |
