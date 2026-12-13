#!/usr/bin/env python3
"""Verify two staging Archive Receipts and their actual Slack posts."""
import argparse
import json
import os
import re
import subprocess
import sys
import time
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

STAGING = "https://staging.neonlaw.com"


def receipt(action, args, phase):
    cmd = [
        "navigator", "release", "archive-receipt", action, "--host", STAGING,
        "--tag", args.tag, "--rollout-id", args.rollout_id, "--phase", phase,
    ]
    result = subprocess.run(cmd, capture_output=True, text=True, timeout=45, check=False)
    try:
        value = json.loads(result.stdout)
    except ValueError as error:
        raise RuntimeError(f"{phase} {action}: Navigator returned no receipt") from error
    if not value or value.get("environment") != "staging":
        raise RuntimeError(f"{phase} {action}: expected a staging receipt")
    if (value.get("release"), value.get("rollout_id"), value.get("phase")) != (
        args.tag, args.rollout_id, phase
    ):
        raise RuntimeError(f"{phase} {action}: receipt scope mismatch")
    if value["state"] == "failed":
        raise RuntimeError(f"{phase}: capture failed ({value.get('failure', 'unknown')})")
    return value


def await_verification(args, phase):
    deadline = time.monotonic() + args.timeout
    while time.monotonic() < deadline:
        value = receipt("status", args, phase)
        if value["state"] == "verified":
            facts = value["verified"]
            if facts["tables"] < 1 or facts["objects"] < 1:
                raise RuntimeError(f"{phase}: paired capture was empty")
            return facts
        time.sleep(15)
    raise RuntimeError(f"{phase}: timed out waiting for verified archive receipt")


def slack_counts(token, channel, oldest, receipts):
    cursor = None
    expected = [
        (
            f"Iceberg archive verified | staging | {phase}-rollout | "
            f"generation {facts['generation_id']}",
            f"({facts['verification_scope']}) | {facts['tables']} tables, "
            f"{facts['rows']} rows, {facts['objects']} objects",
        )
        for phase, facts in receipts
    ]
    counts = [0] * len(expected)
    visited = set()
    while True:
        query = {"channel": channel, "oldest": oldest, "inclusive": "true", "limit": 100}
        if cursor:
            query["cursor"] = cursor
        request = Request(
            "https://slack.com/api/conversations.history?" + urlencode(query),
            headers={"Authorization": "Bearer " + token},
        )
        try:
            with urlopen(request, timeout=20) as response:
                data = json.load(response)
        except HTTPError as error:
            if error.code == 429:
                return None
            raise RuntimeError(f"Slack history returned HTTP {error.code}") from error
        if not data.get("ok"):
            raise RuntimeError("Slack history refused the staging ops-channel read")
        for message in data.get("messages", []):
            text = message.get("text", "")
            for index, (header, summary) in enumerate(expected):
                if header in text and summary in text:
                    counts[index] += 1
        if data.get("is_limited"):
            raise RuntimeError("Slack history is incomplete")
        cursor = data.get("response_metadata", {}).get("next_cursor")
        if not cursor:
            if data.get("has_more"):
                raise RuntimeError("Slack history is incomplete")
            return counts
        if cursor in visited:
            raise RuntimeError("Slack history cursor repeated")
        visited.add(cursor)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--rollout-id", required=True)
    parser.add_argument("--channel", required=True, help="staging ops channel ID")
    parser.add_argument("--timeout", type=int, default=1800, help="seconds per capture or Slack wait")
    args = parser.parse_args()
    token = os.environ.get("SLACK_ARCHIVE_E2E_READ_TOKEN")
    if not token or args.timeout <= 0:
        parser.error("set SLACK_ARCHIVE_E2E_READ_TOKEN and use a positive timeout")
    if not re.fullmatch(r"[a-z0-9][a-z0-9._-]{2,95}", args.rollout_id):
        parser.error("use a synthetic lowercase rollout ID")
    oldest = str(int(time.time()) - 60)
    if slack_counts(token, args.channel, oldest, []) is None:
        raise RuntimeError("Slack history rate-limited the preflight; rerun after the limit clears")

    pre_request = receipt("request", args, "pre")
    if pre_request["state"] == "verified" or pre_request["attempt"] != 1:
        raise RuntimeError("use a fresh staging smoke rollout ID")
    retry = receipt("request", args, "pre")
    if (pre_request["attempt"], pre_request["requested_at"]) != (retry["attempt"], retry["requested_at"]):
        raise RuntimeError("repeating the pre request admitted another attempt")
    pre = await_verification(args, "pre")
    receipt("request", args, "post")
    post = await_verification(args, "post")
    if pre["generation_id"] == post["generation_id"]:
        raise RuntimeError("the two rollout phases reused a generation")

    deadline = time.monotonic() + args.timeout
    while time.monotonic() < deadline:
        counts = slack_counts(token, args.channel, oldest, [("pre", pre), ("post", post)])
        if counts is not None and any(count > 1 for count in counts):
            raise RuntimeError("Slack contains duplicate Iceberg success notices")
        if counts == [1, 1]:
            for phase, facts in (("pre", pre), ("post", post)):
                print(f"{phase}: {facts['generation_id']} ({facts['verification_scope']}), one Slack notice")
            return
        time.sleep(60)
    raise RuntimeError("timed out waiting for one verified Slack notice per phase")


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, URLError, subprocess.TimeoutExpired) as error:
        sys.exit(f"staging-iceberg-e2e: {error}")
