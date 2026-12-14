require 'minitest/autorun'
require_relative 'repair'

class MaintenanceTest < Minitest::Test
  def setup
    @tmp = Dir.mktmpdir('navigator-maintenance-test-')
    @repo = File.join(@tmp, 'repo')
    Maintenance.run(['git', 'init', '-q', @repo])
    Maintenance.run(%w[git remote add origin https://github.com/example/synthetic], @repo)
  end

  def teardown
    FileUtils.remove_entry(@tmp)
  end

  def test_forgejo_credential_requires_exact_repository_and_short_expiry
    url = 'https://forge.example/example/synthetic'
    fields = { 'protocol' => 'https', 'host' => 'forge.example', 'path' => 'example/synthetic',
               'password' => 'sample', 'password_expiry_utc' => '1600' }
    changes = [
      {}, { 'host' => 'other.example' }, { 'path' => 'example/other' }, { 'protocol' => 'http' },
      { 'password_expiry_utc' => '1000' }, { 'password_expiry_utc' => '1601' }, { 'password_expiry_utc' => '' }
    ]
    status = Struct.new(:success?).new(true)
    changes.each do |change|
      output = fields.merge(change).map { |key, value| "#{key}=#{value}" }.join("\n")
      capture = lambda do |command, **options|
        assert_equal %w[git -c credential.useHttpPath=true credential fill], command
        assert_includes options.fetch(:input), "path=example/synthetic\n"
        assert options.fetch(:quiet)
        [output, status]
      end
      Time.stub(:now, Time.at(1000)) do
        Maintenance.stub(:capture, capture) do
          if change.empty?
            assert_equal 'sample', Maintenance.forgejo_credential(url)
          else
            assert_raises(Maintenance::Blocked) { Maintenance.forgejo_credential(url) }
          end
        end
      end
    end
  end

  def test_cli_updates_the_pin_and_preserves_project_fields
    manifest = File.join(@repo, 'navigator.yaml')
    File.write(manifest, "version: '26.1.8' # pinned\nproject:\n  name: synthetic\n")
    workflow = File.join(@repo, '.github/workflows/ci.yml')
    FileUtils.mkdir_p(File.dirname(workflow))
    File.write(workflow, "uses: neon-law/navigator/.github/workflows/project-gate.yml@26.1.8\n")
    Maintenance.update_pins(@repo, '26.1.8', '26.1.9')
    assert_equal "version: '26.1.9' # pinned\nproject:\n  name: synthetic\n", File.read(manifest)
    assert File.read(workflow).end_with?("@26.1.9\n")
  end

  def test_debug_queue_applies_agent_edits_only_within_policy
    source = File.join(@repo, 'src/example.ts')
    FileUtils.mkdir_p(File.dirname(source))
    File.write(source, "export const option = 'legacy';\n")
    Maintenance.run(%w[git add src/example.ts], @repo)
    policy = File.join(@tmp, 'policy.json')
    File.write(policy, JSON.generate('https://github.com/example/synthetic' => ['src/example.ts']))
    File.write(File.join(@tmp, 'release-notes'), 'Use the current option in examples.')
    env = 'NAVIGATOR_MAINTENANCE_REPAIR_SOURCES'
    previous = ENV[env]
    ENV[env] = policy
    edits = { 'edits' => [{ 'file' => 'src/example.ts', 'before' => "'legacy'", 'after' => "'current'" }] }
    Repair.stub(:vertex_request, edits) { Repair.repair_sources(@repo, @tmp, '26.1.9', ['Y001']) }
    assert_includes File.read(source), "'current'"
    outside = { 'edits' => [{ 'file' => '../outside', 'before' => 'x', 'after' => 'y' }] }
    Repair.stub(:vertex_request, outside) do
      assert_raises(Maintenance::Blocked) { Repair.repair_sources(@repo, @tmp, '26.1.9', []) }
    end
    refute File.exist?(File.join(@tmp, 'outside'))
  ensure
    ENV[env] = previous if env
  end

  def test_external_symlink_cannot_enter_maintenance
    File.symlink(File.join(@tmp, 'outside'), File.join(@repo, 'navigator.yaml'))
    Maintenance.run(%w[git add navigator.yaml], @repo)
    assert_raises(Maintenance::Blocked) { Maintenance.safe_tree(@repo) }
  end

  def test_unpublished_or_candidate_tag_is_refused
    %w[latest 26.1.9-rc.1 26.1.9/other].each do |tag|
      assert_raises(Maintenance::Blocked) { Maintenance.release_date(tag) }
    end
  end

  def test_only_deployment_for_the_reviewed_merge_can_complete_delivery
    head = 'a' * 40
    report = { 'merge_commit' => head, 'deployment' => { 'commit' => head, 'conclusion' => 'success' } }
    assert_equal head, Maintenance.delivery_commit("progress\n#{JSON.generate(report)}\ncompleted")
    assert_equal head, Maintenance.delivery_commit("progress\n#{JSON.pretty_generate(report)}")
    bad_deployments = [nil, { 'commit' => 'b' * 40, 'conclusion' => 'success' },
                       { 'commit' => head, 'conclusion' => 'failure' }]
    bad_deployments.each do |deployment|
      assert_raises(Maintenance::Blocked) do
        Maintenance.delivery_commit(JSON.generate(report.merge('deployment' => deployment)))
      end
    end
  end

  def test_delivery_reconciles_verified_lagging_mirror_and_replays_cleanly
    { 'user.name' => 'Fixture', 'user.email' => 'fixture@example.invalid', 'commit.gpgsign' => 'false' }.each do |key, value|
      Maintenance.run(['git', 'config', key, value], @repo)
    end
    Maintenance.run(%w[git switch -c fixture-main], @repo)
    manifest = File.join(@repo, 'navigator.yaml')
    File.write(manifest, "version: 26.1.8\n")
    Maintenance.run(%w[git add navigator.yaml], @repo)
    Maintenance.run(['git', 'commit', '-qm', 'fixture base'], @repo)
    base = Maintenance.run(%w[git rev-parse HEAD], @repo)
    primary, mirror = %w[primary.git mirror.git].map { |name| File.join(@tmp, name) }
    [primary, mirror].each do |remote|
      Maintenance.run(['git', 'init', '--bare', remote])
      Maintenance.run(['git', 'push', remote, 'HEAD:refs/heads/main'], @repo)
    end
    File.write(manifest, "version: 26.1.9\n")
    Maintenance.run(['git', 'commit', '-qam', 'fixture update'], @repo)
    head = Maintenance.run(%w[git rev-parse HEAD], @repo)
    Maintenance.run(['git', 'push', primary, 'HEAD:refs/heads/main'], @repo)
    Maintenance.stub(:verify_private_pair, nil) do
      2.times do
        Maintenance.finish_mirror({ 'base' => base, 'release' => '26.1.9' }, @repo, primary, mirror, head)
        assert_equal head, Maintenance.main_ref(mirror)
      end
    end
  end
end
