# Verify two staging Archive Receipts and their actual Slack posts.
require 'json'
require 'net/http'
require 'open3'
require 'optparse'
require 'timeout'

STAGING = 'https://staging.neonlaw.com'

def receipt(action, args, phase)
  output = nil
  command = ['navigator', 'release', 'archive-receipt', action, '--host', STAGING,
             '--tag', args.fetch(:tag), '--rollout-id', args.fetch(:rollout_id), '--phase', phase]
  Open3.popen3(*command) do |stdin, stdout, stderr, child|
    stdin.close
    diagnostics = Thread.new { stderr.read }
    begin
      Timeout.timeout(45) do
        output = stdout.read
        child.join
      end
    rescue Timeout::Error
      Process.kill('KILL', child.pid) if child.alive?
      raise
    ensure
      diagnostics.join
    end
  end

  value = JSON.parse(output)
  unless value.is_a?(Hash) && value['environment'] == 'staging'
    raise "#{phase} #{action}: expected a staging receipt"
  end
  unless value.values_at('release', 'rollout_id', 'phase') == [args.fetch(:tag), args.fetch(:rollout_id), phase]
    raise "#{phase} #{action}: receipt scope mismatch"
  end
  raise "#{phase}: capture failed (#{value.fetch('failure', 'unknown')})" if value['state'] == 'failed'

  value
rescue JSON::ParserError
  raise "#{phase} #{action}: Navigator returned no receipt"
end

def monotonic
  Process.clock_gettime(Process::CLOCK_MONOTONIC)
end

def await_verification(args, phase)
  deadline = monotonic + args.fetch(:timeout)
  while monotonic < deadline
    value = receipt('status', args, phase)
    if value['state'] == 'verified'
      facts = value.fetch('verified')
      raise "#{phase}: paired capture was empty" if facts.fetch('tables') < 1 || facts.fetch('objects') < 1

      return facts
    end
    sleep 15
  end
  raise "#{phase}: timed out waiting for verified archive receipt"
end

def slack_counts(token, channel, oldest, receipts)
  expected = receipts.map do |phase, facts|
    ["Iceberg archive verified | staging | #{phase}-rollout | generation #{facts.fetch('generation_id')}",
     "(#{facts.fetch('verification_scope')}) | #{facts.fetch('tables')} tables, " \
     "#{facts.fetch('rows')} rows, #{facts.fetch('objects')} objects"]
  end
  counts = Array.new(expected.length, 0)
  visited = {}
  query = { channel: channel, oldest: oldest, inclusive: true, limit: 100 }
  loop do
    url = URI('https://slack.com/api/conversations.history')
    url.query = URI.encode_www_form(query)
    response = Net::HTTP.start(url.host, url.port, use_ssl: true, open_timeout: 20, read_timeout: 20) do |http|
      http.get(url.request_uri, 'Authorization' => "Bearer #{token}")
    end
    return if response.code == '429'
    raise "Slack history returned HTTP #{response.code}" unless response.is_a?(Net::HTTPSuccess)

    data = JSON.parse(response.body)
    raise 'Slack history refused the staging ops-channel read' unless data['ok']

    data.fetch('messages', []).each do |message|
      text = message.fetch('text', '')
      expected.each_with_index do |(header, summary), index|
        counts[index] += 1 if text.include?(header) && text.include?(summary)
      end
    end
    raise 'Slack history is incomplete' if data['is_limited']

    cursor = data.dig('response_metadata', 'next_cursor')
    if cursor.nil? || cursor.empty?
      raise 'Slack history is incomplete' if data['has_more']

      return counts
    end
    raise 'Slack history cursor repeated' if visited[cursor]

    visited[cursor] = true
    query[:cursor] = cursor
  end
end

def main
  args = { timeout: 1800 }
  parser = OptionParser.new do |options|
    options.banner = 'Verify two staging Archive Receipts and their actual Slack posts.'
    options.on('--tag TAG') { |value| args[:tag] = value }
    options.on('--rollout-id ID') { |value| args[:rollout_id] = value }
    options.on('--channel ID', 'Staging ops channel ID') { |value| args[:channel] = value }
    options.on('--timeout SECONDS', Integer) { |value| args[:timeout] = value }
  end
  parser.parse!
  %i[tag rollout_id channel].each { |key| raise OptionParser::MissingArgument, key.to_s unless args[key] }
  token = ENV.fetch('SLACK_ARCHIVE_E2E_READ_TOKEN', '')
  raise OptionParser::InvalidArgument, 'set SLACK_ARCHIVE_E2E_READ_TOKEN and use a positive timeout' if token.empty? || args[:timeout] <= 0
  raise OptionParser::InvalidArgument, 'use a synthetic lowercase rollout ID' unless args[:rollout_id].match?(/\A[a-z0-9][a-z0-9._-]{2,95}\z/)

  oldest = (Time.now.to_i - 60).to_s
  unless slack_counts(token, args[:channel], oldest, [])
    raise 'Slack history rate-limited the preflight. Rerun after the limit clears'
  end

  pre_request = receipt('request', args, 'pre')
  if pre_request['state'] == 'verified' || pre_request['attempt'] != 1
    raise 'use a fresh staging smoke rollout ID'
  end
  retry_request = receipt('request', args, 'pre')
  unless pre_request.values_at('attempt', 'requested_at') == retry_request.values_at('attempt', 'requested_at')
    raise 'repeating the pre request admitted another attempt'
  end

  pre = await_verification(args, 'pre')
  receipt('request', args, 'post')
  post = await_verification(args, 'post')
  raise 'the two rollout phases reused a generation' if pre['generation_id'] == post['generation_id']

  phases = [['pre', pre], ['post', post]]
  deadline = monotonic + args[:timeout]
  while monotonic < deadline
    counts = slack_counts(token, args[:channel], oldest, phases)
    raise 'Slack contains duplicate Iceberg success notices' if counts && counts.any? { |count| count > 1 }

    if counts == [1, 1]
      phases.each do |phase, facts|
        puts "#{phase}: #{facts.fetch('generation_id')} (#{facts.fetch('verification_scope')}), one Slack notice"
      end
      return
    end
    sleep 60
  end
  raise 'timed out waiting for one verified Slack notice per phase'
end

if $PROGRAM_NAME == __FILE__
  begin
    main
  rescue OptionParser::ParseError => error
    warn error.message
    exit 2
  rescue RuntimeError, JSON::ParserError, KeyError, SystemCallError, Timeout::Error, SocketError => error
    abort "staging-iceberg-e2e: #{error}"
  end
end
