---
name: pull-changes
description: >-
  Rebase the current branch onto refreshed origin/main when syncing or before pushing a stale PR branch.
---

# Pull changes

## Find the term first

Before naming a table, field, state, or UI concept, follow the **Find the term first** section in `AGENTS.md`.

## The rule

"Pull changes" means one thing: rebase the current branch onto the latest `origin/main`. Project repositories keep a
linear history and squash-merge, so a merge commit on a branch is noise, and a bare fetch has not brought anything up to
date.

1. Start from a clean tree. For a PR branch, verify the repository and branch and record its exact remote head.
2. `git fetch origin && git rebase -S origin/main`. On `main` itself, `git pull --rebase origin main`.
3. On a conflict, resolve it, `git add` the files, and `git rebase --continue`. If it cannot be resolved cleanly,
   `git rebase --abort` and report what conflicted.
4. Run `navigator project gate` in a Project checkout or `navigator validate` in Navigator's source repository.
5. Push a rebased PR branch with `--force-with-lease=refs/heads/<branch>:<observed-head>`. Never force-push `main`.

## Squash-merged commits

A branch may still hold commits that were squash-merged into `main`. The rebase drops the duplicates. Where they surface
as conflicts, keep `origin/main`'s version.

## Host-side sync tools

A desktop app's "sync with base branch" tool merges rather than rebases. Use it only when the sandbox blocks a rebase
(for example, a protected file changed on `main`), and say so.
