#!/usr/bin/env ruby
# Apply a published Project release, or ask the isolated worker to repair it.
require 'date'
require 'digest'
require 'fileutils'
require 'json'
require 'net/http'
require 'open3'
require 'pathname'
require 'rbconfig'
require 'rubygems/package'
require 'set'
require 'tempfile'
require 'tmpdir'
require 'timeout'
require 'uri'
require 'yaml'
require 'zlib'

module Maintenance
  class Blocked < StandardError; end
  class Repairable < StandardError; end

  extend self

  def capture(command, cwd: nil, input: nil, timeout: 900, quiet: false)
    env = { 'GIT_TERMINAL_PROMPT' => '0' }
    options = { pgroup: true }
    options[:chdir] = cwd if cwd
    if quiet
      env['GCM_INTERACTIVE'] = 'never'
      options[:err] = File::NULL
    end
    open = quiet ? :popen2 : :popen2e
    Open3.public_send(open, env, *command, **options) do |stdin, output, child|
      begin
        Timeout.timeout(timeout) do
          stdin.write(input) if input
          stdin.close
          [output.read, child.value]
        end
      rescue Timeout::Error
        begin
          Process.kill('KILL', -child.pid)
        rescue Errno::ESRCH
          # The subprocess group already exited.
        end
        raise
      end
    end
  end

  def run(command, cwd = nil, timeout: 900)
    output, status = capture(command, cwd: cwd, timeout: timeout)
    unless status.success?
      raise output.empty? ? "#{File.basename(command.first)} failed" : output[-12_000, 12_000] || output
    end

    output.end_with?("\0") ? output : output.strip
  end

  def release_date(tag)
    raise Blocked, 'invalid stable release' unless tag.match?(/\A[0-9]{2}\.[1-9][0-9]?\.[1-9][0-9]?\z/)

    year, month, day = tag.split('.').map(&:to_i)
    Date.new(2000 + year, month, day)
  rescue ArgumentError
    raise Blocked, 'invalid stable release'
  end

  def canonical(value)
    value = value.sub(%r{\A(?:git@github\.com:|ssh://git@ssh\.github\.com:443/|ssh://git@github\.com/)}, 'https://github.com/')
    parsed = URI(value)
    path = parsed.path.sub(%r{/+\z}, '').delete_suffix('.git')
    unless parsed.scheme == 'https' && parsed.host && !parsed.userinfo && !parsed.query && !parsed.fragment &&
           path.match?(%r{\A/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+\z}) &&
           (path.split('/') & %w[. ..]).empty?
      raise Blocked, 'invalid forge URL'
    end

    authority = value[%r{\Ahttps://([^/]+)}, 1]
    "https://#{authority}#{path}"
  rescue URI::InvalidURIError, NoMethodError
    raise Blocked, 'invalid forge URL'
  end

  def main_ref(url)
    sha, ref, extra = run(['git', 'ls-remote', '--exit-code', url, 'refs/heads/main']).split
    unless ref == 'refs/heads/main' && extra.nil? && sha.match?(/\A[a-f0-9]{40}\z/)
      raise Blocked, 'main ref unavailable'
    end

    sha
  end

  def source_pin(path)
    content = File.read(path)
    match = content.match(/^version:[ \t]*(['"]?)(v?[0-9]+\.[0-9]+\.[0-9]+(?:-rc\.[0-9]+)?)\1[ \t]*(?:#[^\n]*)?$/)
    raise Blocked, 'stable manifest pin unavailable' unless match

    [content, match]
  end

  def exact_cli(release, cache, work)
    installed = ENV.fetch('PATH', '').split(File::PATH_SEPARATOR).map { |path| File.join(path, 'navigator') }
                   .find { |candidate| File.file?(candidate) && File.executable?(candidate) }
    return installed if installed && run([installed, '--version']) == "navigator #{release}"

    target = File.join(cache, release, 'navigator')
    unless File.exist?(target)
      platforms = { ['darwin', 'arm64'] => 'macos', ['linux', 'x86_64'] => 'linux' }
      host = RbConfig::CONFIG.values_at('host_os', 'host_cpu')
      system = platforms.find { |(os, arch), _| host.first.start_with?(os) && host.last == arch }&.last
      raise Blocked, 'unsupported CLI platform' unless system

      asset = "navigator-#{release}-#{system}.tar.gz"
      FileUtils.mkdir_p(File.dirname(target))
      Dir.mktmpdir('navigator-release-', work) do |download|
        run(['gh', 'release', 'download', release, '--repo', 'neon-law/navigator', '--dir', download,
             '--pattern', asset, '--pattern', "#{asset}.sha256"])
        archive = File.join(download, asset)
        digest = File.read("#{archive}.sha256").split.first
        raise Blocked, 'release checksum mismatch' unless Digest::SHA256.file(archive).hexdigest == digest

        Tempfile.create('navigator-', File.dirname(target)) do |output|
          output.binmode
          count = 0
          Zlib::GzipReader.open(archive) do |stream|
            Gem::Package::TarReader.new(stream) do |tar|
              tar.each do |member|
                next unless member.file? && File.basename(member.full_name) == 'navigator'

                count += 1
                raise Blocked, 'unexpected release archive' if count > 1

                IO.copy_stream(member, output)
              end
            end
          end
          raise Blocked, 'unexpected release archive' unless count == 1

          output.flush
          output.chmod(0o700)
          File.rename(output.path, target)
        end
      end
    end
    raise Blocked, 'release executable mismatch' unless run([target, '--version']) == "navigator #{release}"

    target
  end

  def owned?(path)
    %w[navigator.yaml AGENTS.md].include?(path) ||
      path.start_with?('.agents/skills/', '.github/workflows/', '.forgejo/workflows/') ||
      %w[package.json pnpm-lock.yaml].include?(File.basename(path))
  end

  def refresh_lockfile(directory)
    run(%w[pnpm install --lockfile-only --ignore-scripts --ignore-pnpmfile], directory)
  end

  def update_pins(repo, old, new_release)
    manifest = File.join(repo, 'navigator.yaml')
    content, pin = source_pin(manifest)
    content[pin.begin(2)...pin.end(2)] = new_release
    File.write(manifest, content)
    action_pattern = %r{(\bneon-law/navigator(?:/[\w./-]+)?@)#{Regexp.escape(old)}(?![\w.-])}
    %w[.github .forgejo].each do |directory|
      Dir.glob(File.join(repo, directory, 'workflows/*.y*ml')).each do |path|
        raise Blocked, 'workflow is a symlink' if File.symlink?(path)

        text = File.read(path)
        changed = text.gsub(action_pattern) { "#{Regexp.last_match(1)}#{new_release}" }
        File.write(path, changed) if changed != text
      end
    end

    package_pattern = /("@(?:neon-law|neonlaw)\/navigator[^"]*"\s*:\s*"[^"0-9]*)#{Regexp.escape(old)}(")/
    locks = Set.new
    run(%w[git ls-files -z -- *package.json], repo).split("\0").each do |name|
      path = File.join(repo, name)
      raise Blocked, 'package path is a symlink' if File.symlink?(path)

      text = File.read(path)
      changed = text.gsub(package_pattern) { "#{Regexp.last_match(1)}#{new_release}#{Regexp.last_match(2)}" }
      File.write(path, changed) if changed != text
      next if changed == text && run(['git', 'diff', 'HEAD', '--', name], repo).empty?

      directory = Pathname.new(File.dirname(path))
      while directory && (directory.to_s == repo || directory.to_s.start_with?("#{repo}/"))
        if (directory + 'pnpm-lock.yaml').file?
          locks << directory.to_s
          break
        end
        directory = directory.parent
      end
    end
    locks.sort.each { |lock| refresh_lockfile(lock) }
  end

  def tracked_changes(repo)
    tracked = run(%w[git diff HEAD --name-only -z], repo)
    untracked = run(%w[git ls-files --others --exclude-standard -z], repo)
    Set.new(tracked.split("\0") + untracked.split("\0"))
  end

  def forgejo_credential(repository)
    url = canonical(repository)
    uri = URI(url)
    fields = { 'protocol' => uri.scheme, 'host' => url[%r{\Ahttps://([^/]+)}, 1],
               'path' => uri.path.delete_prefix('/') }
    input = fields.map { |key, value| "#{key}=#{value}\n" }.join + "\n"
    output, status = capture(%w[git -c credential.useHttpPath=true credential fill],
                             cwd: '/', input: input, timeout: 20, quiet: true)
    reply = output.lines(chomp: true).select { |line| line.include?('=') }.map { |line| line.split('=', 2) }.to_h
    expiry = reply.fetch('password_expiry_utc', '')
    unless status.success? && fields.all? { |key, value| reply[key] == value } &&
           expiry.match?(/\A[0-9]{1,12}\z/) && (1..600).cover?(expiry.to_i - Time.now.to_i) &&
           !reply.fetch('password', '').empty?
      raise Blocked, 'short-lived Forgejo credential unavailable for this repository'
    end

    reply.fetch('password')
  end

  def verify_private_pair(job, primary, mirror)
    site = ENV.fetch('NAVIGATOR_MAINTENANCE_SITE')
    live = JSON.parse(run(['navigator', 'project', 'status', job.fetch('code'), '--host', site, '--json']))
    unless live['code'] == job['code'] && %w[open pitch].include?(live['project_status'])
      raise Blocked, 'Project is no longer eligible'
    end
    remotes = live.fetch('repository_remotes')
    raise Blocked, 'live primary changed' unless canonical(remotes.fetch('origin')) == primary

    github, forgejo = URI(primary).host == 'github.com' ? [primary, mirror] : [mirror, primary]
    if github == primary
      unless remotes['forgejo_status'] == 'verified' && canonical(remotes.fetch('forgejo')) == forgejo
        raise Blocked, 'live mirror changed'
      end
    else
      enrolled = JSON.parse(ENV.fetch('NAVIGATOR_MAINTENANCE_GITHUB_MIRRORS', '{}'))
      raise Blocked, 'GitHub mirror enrollment changed' unless canonical(enrolled.fetch(job.fetch('project'), '')) == github
    end
    gh_path = URI(github).path.delete_prefix('/')
    gh = JSON.parse(run(['gh', 'api', "repos/#{gh_path}"]))
    unless gh.fetch('full_name', '').casecmp?(gh_path) && gh['private'] == true && gh['archived'] == false
      raise Blocked, 'GitHub repository is not an active private destination'
    end

    path = URI(forgejo).path.delete_prefix('/')
    root = ENV.fetch('NAVIGATOR_FORGEJO_ROOT_URL').sub(%r{/+\z}, '')
    raise Blocked, 'Forgejo root mismatch' unless canonical("#{root}/#{path}") == forgejo

    url = URI("#{root}/api/v1/repos/#{path}")
    credential = forgejo_credential(forgejo)
    response = Net::HTTP.start(url.host, url.port, use_ssl: true, open_timeout: 20, read_timeout: 20) do |http|
      http.get(url.request_uri, 'Authorization' => "Bearer #{credential}")
    end
    raise Blocked, 'Forgejo repository lookup failed' unless response.is_a?(Net::HTTPSuccess)

    fj = JSON.parse(response.body)
    unless fj['full_name'] == path && fj['private'] == true && fj['archived'] == false
      raise Blocked, 'Forgejo repository is not an active private destination'
    end
  end

  def safe_tree(repo)
    root = File.realpath(repo)
    run(%w[git ls-files -s -z], repo).split("\0").each do |entry|
      next unless entry.start_with?('120000 ')

      path = File.join(root, entry.split("\t", 2).fetch(1))
      target = File.realdirpath(path)
      next if target == root || target.start_with?("#{root}/")

      raise Blocked, 'checkout contains an external symlink'
    rescue Errno::ENOENT, Errno::ELOOP
      raise Blocked, 'checkout contains an unresolved symlink'
    end
  end

  def checkout(job, repo, primary, mirror)
    branch = "maintenance/release-#{job.fetch('release')}"
    unless File.exist?(repo)
      run(['git', 'clone', '--no-checkout', '--', primary, repo])
      run(['git', 'switch', '-c', branch, job.fetch('base')], repo)
      secondary = URI(primary).host == 'github.com' ? 'forgejo' : 'github'
      run(['git', 'remote', 'add', secondary, mirror], repo)
      if secondary == 'forgejo'
        [primary, mirror].each { |destination| run(['git', 'remote', 'set-url', '--add', '--push', 'origin', destination], repo) }
      end
    end
    unless canonical(run(%w[git remote get-url origin], repo)) == primary
      raise Blocked, 'existing worktree identity changed'
    end
    raise Blocked, 'existing maintenance branch changed' unless run(%w[git branch --show-current], repo) == branch

    branch
  end

  def json_prefix(text)
    depth = 0
    quoted = false
    escape = false
    text.each_char.with_index do |char, index|
      if quoted
        if escape
          escape = false
        elsif char == '\\'
          escape = true
        elsif char == '"'
          quoted = false
        end
      elsif char == '"'
        quoted = true
      elsif char == '{'
        depth += 1
      elsif char == '}'
        depth -= 1
        return JSON.parse(text[0..index]) if depth.zero?
      end
    end
    nil
  rescue JSON::ParserError
    nil
  end

  def delivery_commit(output)
    start = output.enum_for(:scan, /^\{/).map { Regexp.last_match.begin(0) }
    start.reverse_each do |offset|
      report = json_prefix(output[offset..])
      next unless report.is_a?(Hash)

      merge = report.fetch('merge_commit', '')
      deployment = report['deployment'] || {}
      if merge.match?(/\A[a-f0-9]{40}\z/) && deployment['commit'] == merge && deployment['conclusion'] == 'success'
        return merge
      end
    end
    raise Blocked, 'delivery report has no successful deployment for the merge'
  end

  def finish_mirror(job, repo, primary, mirror, delivery)
    verify_private_pair(job, primary, mirror)
    raise Blocked, 'primary has advanced since the verified deployment' unless main_ref(primary) == delivery

    run(['git', 'fetch', '--no-tags', primary, 'refs/heads/main'], repo)
    raise Blocked, 'primary moved during reconciliation' unless run(%w[git rev-parse FETCH_HEAD], repo) == delivery

    run(['git', 'merge-base', '--is-ancestor', job.fetch('base'), delivery], repo)
    manifest = run(['git', 'show', "#{delivery}:navigator.yaml"], repo)
    release = Regexp.escape(job.fetch('release'))
    unless manifest.match?(/^version:[ \t]*['"]?#{release}['"]?[ \t]*(?:#.*)?$/)
      raise Blocked, 'merged manifest did not reach the queued release'
    end

    observed = main_ref(mirror)
    if observed != delivery
      raise Blocked, 'mirror changed since parity verification' unless observed == job.fetch('base')

      run(['git', 'push', '--porcelain', mirror, "#{delivery}:refs/heads/main"], repo)
    end
    unless main_ref(primary) == delivery && main_ref(mirror) == delivery
      raise Blocked, 'delivery awaits mirror reconciliation'
    end
  end

  def published_release(job)
    release = job.fetch('release')
    published = JSON.parse(run(['gh', 'release', 'view', release, '--repo', 'neon-law/navigator',
                                '--json', 'tagName,isDraft,isPrerelease,publishedAt,body']))
    if published['tagName'] != release || published['isDraft'] || published['isPrerelease'] || !published['publishedAt']
      raise Blocked, 'queued release is not published and stable'
    end

    published
  end

  def execute(job, mode)
    require_relative 'repair'

    code, base, release, project = job.values_at('code', 'base', 'release', 'project')
    unless code.match?(/\A[a-z0-9]+(?:-[a-z0-9]+)*\z/) && base.match?(/\A[0-9a-f]{40}\z/) &&
           project.match?(/\A[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\z/i)
      raise Blocked, 'invalid Project coordinates'
    end
    release_date(release)
    primary, mirror = job.values_at('primary', 'mirror').map { |url| canonical(url) }
    forge = ENV.fetch('NAVIGATOR_FORGEJO_ROOT_URL')[%r{\Ahttps://([^/]+)}, 1]
    authorities = [primary, mirror].map { |url| url[%r{\Ahttps://([^/]+)}, 1] }.to_set
    unless authorities == Set['github.com', forge] && [primary, mirror].all? { |url| URI(url).path.split('/').last == code }
      raise Blocked, 'source and mirror bindings differ from the queued Project'
    end

    root = File.expand_path(ENV.fetch('NAVIGATOR_MAINTENANCE_WORKDIR'))
    work = File.join(root, project.downcase, release, base)
    FileUtils.mkdir_p(work, mode: 0o700)
    File.open(File.join(work, 'lock'), 'a+') do |lease|
      lease.flock(File::LOCK_EX)
      repo = File.join(work, 'repo')
      receipt = File.join(work, 'delivered')
      verified_merge = File.join(work, 'verified-merge')
      verify_private_pair(job, primary, mirror)
      if File.exist?(verified_merge)
        delivery = File.read(verified_merge).strip
        finish_mirror(job, repo, primary, mirror, delivery)
        File.write(receipt, delivery)
        return
      end

      observed = main_ref(primary)
      raise Blocked, 'forge parity changed' unless observed == main_ref(mirror)
      return if File.exist?(receipt) && File.read(receipt).strip == observed
      raise Blocked, 'primary moved before maintenance' unless observed == base

      File.write(File.join(work, 'release-notes'), published_release(job).fetch('body'))
      cli = exact_cli(release, File.join(root, '.releases'), work)
      branch = checkout(job, repo, primary, mirror)
      safe_tree(repo)
      manifest = YAML.safe_load(File.read(File.join(repo, 'navigator.yaml')), permitted_classes: [Date, Time], aliases: true)
      unless manifest.fetch('project').fetch('host') == ENV.fetch('NAVIGATOR_MAINTENANCE_SITE')
        raise Blocked, 'manifest host differs from worker site'
      end

      baseline = File.join(work, 'base-manifest')
      File.write(baseline, run(['git', 'show', "#{base}:navigator.yaml"], repo))
      pin = source_pin(baseline).last[2]
      if release_date(pin.delete_prefix('v').split('-rc.').first) > release_date(release)
        raise Blocked, 'release would downgrade the Project'
      end

      begin
        Repair.propose(repo, work, release) if mode == 'repair'
        update_pins(repo, pin, release)
        run([cli, 'project', 'repository', 'sync-skills'], repo)
        run([cli, 'project', 'gate', '--check'], repo)
      rescue RuntimeError => error
        File.write(File.join(work, 'diagnostic'), error.message)
        raise Repairable
      end
      approved = mode == 'repair' ? Repair.approved_sources(repo) : Set.new
      unless tracked_changes(repo).all? { |path| owned?(path) || approved.include?(path) }
        raise Blocked, 'gate produced a change outside release maintenance'
      end

      verify_private_pair(job, primary, mirror)
      raise Blocked, 'base changed before review' unless main_ref(primary) == base && main_ref(mirror) == base

      output = run([cli, 'project', 'repository', 'push', '--branch', branch, '--title',
                    "Update Navigator to #{release}", '--body',
                    'Update the published Navigator release and verify the repository gate.'], repo, timeout: 5400)
      delivery = delivery_commit(output)
      File.write(verified_merge, delivery)
      finish_mirror(job, repo, primary, mirror, delivery)
      File.write(receipt, delivery)
    end
  end

  def main(args, input)
    File.umask(0o077)
    mode = args.first
    raise Blocked, 'unknown maintenance operation' unless args.length == 1 && %w[update repair].include?(mode)

    data = JSON.parse(input.read)
    execute(mode == 'repair' ? data.fetch('job') : data, mode)
    0
  rescue Repairable
    1
  rescue Blocked, RuntimeError, SystemCallError, IOError, ArgumentError, KeyError, TypeError,
         NoMethodError, JSON::ParserError, Psych::Exception, Timeout::Error, SocketError, OpenSSL::SSL::SSLError
    75
  end
end

exit Maintenance.main(ARGV, $stdin) if $PROGRAM_NAME == __FILE__
