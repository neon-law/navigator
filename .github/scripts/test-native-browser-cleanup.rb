# Owned shell-child regression with synthetic services and logs.
require 'fileutils'
require 'json'
require 'open3'
require 'tmpdir'
require 'timeout'

PRELUDE = <<~'BASH'
  set -Eeuo pipefail
  root="$PWD"; private="$PWD/private"; public="$PWD/public"
  supervisor=''; host_pid=''; fixture_started=false; image_started=false
  image_container_id=''; volume_created=false; volume_initializer=''; browser_supervisor=''
  volume_operation=synthetic; repo_volume=synthetic; startup_started=true
  cleanup_failed=false; groups_drained=true; cleanup_complete=false
  role_pending="$private/role-pending.json"; fixture=synthetic
  kubectl() { return 0; }
  cp() { return "$COPY_EXIT"; }
BASH

IMAGE_STUB = <<~'BASH'
  docker() {
    printf '%s\n' "$1" >> "$private/docker.calls"
    case "$1" in
      inspect)
        if [[ "$*" == *browser-fixture* ]]; then printf '%s\n' git-runtime
        else printf '%s\n' "$IMAGE_OWNER"; fi ;;
      logs) printf '%s\n' 'synthetic image failure' 'synthetic-secret-value' ;;
      *) return 98 ;;
    esac
  }
BASH

STARTUP_FAILURE = <<~'BASH'
  trap cleanup EXIT
  bash -c 'printf "%s\n" "synthetic startup failure" "synthetic-secret-value" "postgresql://untracked-user:untracked-password@localhost/synthetic"; exit 23' > "$private/quickstart.log" 2>&1 &
  supervisor=$!
  wait "$supervisor" || true
  startup_alive
BASH

MODES = %w[
  secondary_failure completed_teardown unsupported_assignment image_secondary_failure
  unowned_image_secondary_failure success_secondary_failure failed_browser_teardown early_startup_failure
].freeze

def assert_case(condition, row)
  raise "unexpected cleanup result: #{row.inspect}" unless condition
end

def run_case(mode, functions)
  Dir.mktmpdir('native-cleanup-regression-') do |task|
    devx = File.join(task, '.devx')
    private_dir = File.join(task, 'private')
    public_dir = File.join(task, 'public')
    FileUtils.mkdir_p([devx, private_dir, public_dir, File.join(task, 'target/debug')])
    env_path = File.join(devx, 'env')
    assignment = mode == 'unsupported_assignment' ? 'export NAVIGATOR_SYNTHETIC_TOKEN = ' : 'NAVIGATOR_SYNTHETIC_TOKEN='
    File.write(env_path, "  #{assignment}'synthetic-secret-value'\n")
    File.write(File.join(devx, 'kubeconfig'), "synthetic owned kubeconfig\n")
    File.write(File.join(devx, 'port-forwards.log'), 'synthetic forward status')
    File.write(File.join(private_dir, 'role-private.log'), "role-private-marker\n")
    hudson = File.join(task, 'target/debug/hudson')
    File.write(hudson, <<~'BASH')
      #!/bin/sh
      rm -f -- .devx/env
      printf "synthetic teardown complete\n"
    BASH
    File.chmod(0o700, hudson)

    prelude = PRELUDE.dup
    scenario = STARTUP_FAILURE
    image_failure = %w[image_secondary_failure unowned_image_secondary_failure].include?(mode)
    interrupted_startup = %w[failed_browser_teardown early_startup_failure].include?(mode)
    if image_failure || mode == 'success_secondary_failure'
      owner = mode == 'unowned_image_secondary_failure' ? 'foreign' : 'synthetic'
      prelude << "image_started=true; image_container_id=synthetic-owned-image\nIMAGE_OWNER=#{owner}\n" << IMAGE_STUB
      scenario = "stop_browser() { return 73; }\n" + scenario
    end
    if mode == 'success_secondary_failure'
      scenario = "trap cleanup EXIT\nprintf 'synthetic healthy startup\\n' > \"$private/quickstart.log\"\nexit 0\n"
    elsif interrupted_startup
      scenario = "trap cleanup EXIT\nprintf 'synthetic failed browser\\n' > \"$private/quickstart.log\"\nexit 1\n"
    end
    File.delete(env_path) if mode == 'early_startup_failure'
    copy_exit = %w[secondary_failure success_secondary_failure].include?(mode) ? 73 : 0
    script = File.join(task, 'probe.sh')
    File.write(script, "COPY_EXIT=#{copy_exit}\n" + prelude + functions + scenario)
    status = Timeout.timeout(10) { Open3.capture3('bash', script, chdir: task).last }

    quick = File.join(public_dir, 'quickstart.log')
    cleanup = File.join(public_dir, 'cleanup.log')
    row = {
      mode: mode, exit: status.exitstatus, startup_exported: File.exist?(quick),
      cleanup_exported: File.exist?(cleanup), private_retained: File.directory?(private_dir),
      role_exported: File.exist?(File.join(public_dir, 'role-private.log'))
    }
    assert_case(row[:exit] == 1 && !row[:role_exported], row)
    cleanup_text = File.file?(cleanup) ? File.read(cleanup) : ''
    if cleanup_text.include?('Cleanup interrupted')
      assert_case(cleanup_text.match?(/^failure_line=[1-9][0-9]*$/), row)
    end

    if interrupted_startup
      assert_case(File.exist?(File.join(public_dir, 'workloads.log')), row)
      assert_case(!row[:private_retained] && !File.exist?(env_path), row)
    elsif mode == 'success_secondary_failure'
      assert_case(row[:cleanup_exported] && row[:private_retained], row)
      assert_case(%w[primary_exit=0 secondary_exit=73 last_cleanup_phase=copy_forward_logs].all? { |marker| cleanup_text.include?(marker) }, row)
    elsif image_failure
      assert_case(row[:cleanup_exported] && row[:private_retained], row)
      assert_case(%w[primary_exit=1 secondary_exit=73 last_cleanup_phase=drain_browser].all? { |marker| cleanup_text.include?(marker) }, row)
      image = File.join(public_dir, 'image.log')
      calls_path = File.join(private_dir, 'docker.calls')
      calls = File.exist?(calls_path) ? File.readlines(calls_path, chomp: true) : []
      row[:image_exported] = File.file?(image)
      if mode == 'image_secondary_failure'
        assert_case(row[:image_exported] && calls == %w[inspect inspect logs], row)
        payload = File.read(image)
        assert_case(payload.include?('synthetic image failure') && payload.include?('[REDACTED]'), row)
        assert_case(!payload.include?('synthetic-secret-value'), row)
      else
        assert_case(!row[:image_exported] && calls == ['inspect'], row)
      end
    elsif mode == 'unsupported_assignment'
      assert_case(!row[:startup_exported] && !File.exist?(env_path) && row[:private_retained], row)
    else
      assert_case(row[:startup_exported], row)
      payload = File.read(quick)
      assert_case(['synthetic startup failure', 'child_exit=23', '[REDACTED]', '[USERINFO REDACTED]'].all? { |marker| payload.include?(marker) }, row)
      assert_case(%w[synthetic-secret-value untracked-user untracked-password].none? { |secret| payload.include?(secret) }, row)
      if mode == 'secondary_failure'
        assert_case(row[:cleanup_exported] && row[:private_retained], row)
        assert_case(%w[primary_exit=1 secondary_exit=73 last_cleanup_phase=copy_forward_logs].all? { |marker| cleanup_text.include?(marker) }, row)
        cache = File.join(private_dir, '.redaction-secrets.json')
        assert_case(File.stat(cache).mode & 0o777 == 0o600, row)
        assert_case(JSON.parse(File.read(cache)).include?('synthetic-secret-value'), row)
      else
        assert_case(!File.exist?(env_path) && !row[:private_retained], row)
      end
    end
    assert_case(!File.exist?(File.join(public_dir, '.redaction-secrets.json')), row)
    row
  end
end

source = File.read(ARGV.fetch(0))
functions = source[source.index('resources() {')...source.index('trap cleanup EXIT')]
puts JSON.generate(MODES.map { |mode| run_case(mode, functions) })
