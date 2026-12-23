#!/usr/bin/env bash
set -euo pipefail

environment=$1
expected=$2
origin=$3
repo=$4
ssh_port=$5
if [[ ! "$origin" =~ ^https://([a-zA-Z0-9.-]+)(:[0-9]+)?$ ]]; then
    echo "::error::$environment needs an HTTPS Forge origin"
    exit 1
fi
host=${BASH_REMATCH[1]}
if [[ ! "$repo" =~ ^[a-zA-Z0-9_-][a-zA-Z0-9_.-]*/[a-zA-Z0-9_-][a-zA-Z0-9_.-]*$ ||
      ! "$ssh_port" =~ ^[0-9]+$ ]]; then
    echo "::error::$environment needs a synthetic owner/repository and SSH port"
    exit 1
fi

check_https() {
    local surface=$1
    local path=$2
    local status
    local transport=0
    status=$(curl --silent --noproxy '*' --proto '=https' --connect-timeout 8 \
        --max-time 15 --output /dev/null --write-out '%{http_code}' "$origin$path") || transport=$?
    case "$expected:$status:$transport" in
        allow:2??:0|allow:3??:0|allow:401:0|deny:403:0|deny:000:6|deny:000:7|deny:000:28)
            echo "$environment $surface: $expected"
            ;;
        *)
            echo "::error::$environment $surface expected $expected, got HTTP $status and transport $transport"
            return 1
            ;;
    esac
}

check_https web /user/login
check_https git-https "/$repo.git/info/refs?service=git-upload-pack"

ssh_reachable=deny
if ssh-keyscan -T 8 -p "$ssh_port" -- "$host" 2>/dev/null | awk 'NF >= 3 {found=1} END {exit !found}'; then
    ssh_reachable=allow
fi
if [[ "$ssh_reachable" != "$expected" ]]; then
    echo "::error::$environment git-ssh expected $expected, got $ssh_reachable"
    exit 1
fi
echo "$environment git-ssh: $expected"
