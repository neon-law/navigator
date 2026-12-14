# Exercise the real cleanup function against a recording Docker double.
require 'json'
require 'open3'
require 'tmpdir'
require 'timeout'

ROOT = File.expand_path('../../..', __dir__)
SOURCE = File.read(File.join(__dir__, 'runtime-graph-roles.sh'))
CLEANUP = SOURCE[SOURCE.index('cleanup() {')...SOURCE.index('trap cleanup EXIT')]
CONTAINER = 'a' * 64
IMAGE = 'sha256:' + 'b' * 64
MOUNTS = [
  { 'Type' => 'bind', 'Source' => '/synthetic/repository', 'Destination' => '/probe',
    'Mode' => 'ro', 'RW' => false, 'Propagation' => 'rprivate' },
  { 'Type' => 'bind', 'Source' => '/synthetic/secrets', 'Destination' => '/etc/navigator/postgres',
    'Mode' => 'ro', 'RW' => false, 'Propagation' => 'rprivate' }
].freeze
DUPLICATE_KEY = '{"Type":"bind","Destination":"/probe","RW":false,"RW":true}'
INSPECT_FIELDS = {
  '{{.Id}}' => 'ACTUAL_ID',
  '{{index .Config.Labels "codex.operation"}}' => 'ACTUAL_OPERATION',
  '{{index .Config.Labels "codex.task"}}' => 'ACTUAL_TASK',
  '{{.Image}}' => 'ACTUAL_IMAGE',
  '{{json .Mounts}}' => 'ACTUAL_MOUNTS'
}.freeze

def stub
  <<~RUBY
    #!/usr/bin/env ruby
    require 'json'
    File.open(ENV.fetch('STUB_CALLS'), 'a') { |calls| calls.puts(JSON.generate(ARGV)) }
    case ARGV.first
    when 'inspect'
      field = ARGV.fetch(2)
      exit 23 if ['all', field].include?(ENV['FAIL_INSPECT'])
      puts ENV.fetch(#{INSPECT_FIELDS.inspect}.fetch(field))
    when 'logs'
      puts 'synthetic PostgreSQL evidence'
    when 'rm'
      exit 0
    else
      exit 99
    end
  RUBY
end

def changed(key, value)
  JSON.generate([MOUNTS.first.merge(key => value), MOUNTS.last])
end

def run_case(name, current: nil, expected: nil, updates: {}, remove: false, diagnostic: nil)
  Dir.mktmpdir('role-cleanup-regression-') do |scratch|
    docker = File.join(scratch, 'docker')
    File.write(docker, stub)
    File.chmod(0o700, docker)
    script = File.join(scratch, 'probe.sh')
    File.write(script, "#!/usr/bin/env bash\nset -euo pipefail\n" + CLEANUP + "\ntrap cleanup EXIT\nexit 0\n")
    env = {
      'PATH' => [scratch, ENV.fetch('PATH')].join(File::PATH_SEPARATOR),
      'root' => ROOT, 'work' => scratch, 'nonce' => 'synthetic-operation', 'container' => CONTAINER,
      'image_id' => IMAGE, 'owned_mounts' => expected || JSON.generate(MOUNTS),
      'ACTUAL_ID' => CONTAINER, 'ACTUAL_OPERATION' => 'synthetic-operation',
      'ACTUAL_TASK' => 'runtime-graph-roles', 'ACTUAL_IMAGE' => IMAGE,
      'ACTUAL_MOUNTS' => current || JSON.generate(MOUNTS), 'STUB_CALLS' => File.join(scratch, 'calls.jsonl')
    }.merge(updates)
    _, stderr, status = Timeout.timeout(10) { Open3.capture3(env, 'bash', script) }
    calls = File.readlines(env.fetch('STUB_CALLS')).map { |line| JSON.parse(line) }
    removed = calls.select { |call| call.first == 'rm' }
    expected_removals = remove ? [['rm', '-f', '-v', CONTAINER]] : []
    raise "#{name}: wrong removals #{removed.inspect}" unless removed == expected_removals
    raise "#{name}: wrong exit #{status.exitstatus}" unless status.exitstatus == (remove ? 0 : 1)
    raise "#{name}: wrong container" unless calls.all? { |call| call.last == env.fetch('container') }
    if !remove && (calls.any? { |call| call.first == 'logs' } || !stderr.include?('Ownership/volume uncertainty'))
      raise "#{name}: evidence fetched or uncertainty missing"
    end
    raise "#{name}: expected #{diagnostic}" if diagnostic && !stderr.include?(diagnostic)
    raise "#{name}: revealed mount source" if stderr.include?('/synthetic/secrets')
  end
end

duplicate = JSON.generate(MOUNTS + [MOUNTS.first])
invalid_access = changed('RW', 0)
invalid_source = changed('Source', nil)
cases = {
  unchanged: { remove: true },
  reordered_mounts_and_keys: { current: JSON.generate(MOUNTS.reverse.map { |mount| mount.to_a.reverse.to_h }), remove: true },
  changed_source: { current: changed('Source', '/foreign/source'), diagnostic: 'mounts=false' },
  changed_access: { current: changed('RW', true) },
  changed_propagation: { current: changed('Propagation', 'shared') },
  changed_unknown_field: { current: changed('FutureField', 'strict' => true) },
  extra_mount: { current: JSON.generate(MOUNTS + [{ 'Type' => 'tmpfs', 'Destination' => '/extra', 'RW' => true }]) },
  missing_mount: { current: JSON.generate(MOUNTS.first(1)) },
  duplicate_mount: { current: duplicate },
  duplicate_expected_identity: { current: duplicate, expected: duplicate },
  malformed_mounts: { current: 'not-json' },
  malformed_expected: { expected: 'not-json' },
  wrong_shape: { current: '{}', expected: '{}' },
  invalid_access_type: { current: invalid_access, expected: invalid_access },
  duplicate_object_key: { current: "[#{DUPLICATE_KEY}]", expected: "[#{DUPLICATE_KEY}]" },
  duplicate_nested_key: {
    current: '[{"Type":"bind","Destination":"/probe","RW":false,"FutureField":{"mode":1,"mode":2}}]',
    expected: '[{"Type":"bind","Destination":"/probe","RW":false,"FutureField":{"mode":2}}]'
  },
  empty_mount_set: { current: '[]', expected: '[]' },
  invalid_source_type: { current: invalid_source, expected: invalid_source },
  invalid_captured_id: { updates: { 'container' => 'short-id', 'ACTUAL_ID' => 'short-id' }, diagnostic: 'id=false' },
  foreign_id: { updates: { 'ACTUAL_ID' => 'c' * 64 }, diagnostic: 'id=false' },
  foreign_operation: { updates: { 'ACTUAL_OPERATION' => 'foreign' }, diagnostic: 'operation=false' },
  foreign_task: { updates: { 'ACTUAL_TASK' => 'foreign' }, diagnostic: 'task=false' },
  foreign_image: { updates: { 'ACTUAL_IMAGE' => 'sha256:' + 'c' * 64 }, diagnostic: 'image=false' }
}
(['all'] + INSPECT_FIELDS.keys).each { |field| cases["inspect_failure_#{field}"] = { updates: { 'FAIL_INSPECT' => field } } }
cases.each { |name, args| run_case(name, **args) }
puts "Runtime role cleanup: #{cases.length} recording-Docker scenarios passed"
