# Scan tracked source for values from an operator-owned denylist.
# Only the count of matching files may be reported.
require 'fileutils'
require 'open3'
require 'optparse'
require 'tmpdir'

module DeploymentCoordinates
  DENYLIST_ENV = 'NAVIGATOR_DEPLOYMENT_COORDINATES_DENYLIST'.freeze
  READ_FAILURE = 'deployment-coordinate scan could not run (invalid input or source read failure)'.freeze

  def self.git_output(root, *args)
    output, status = Open3.capture2('git', '-C', root, *args, err: File::NULL, binmode: true)
    raise ArgumentError unless status.success?

    output
  end

  def self.validate(root, denylist)
    root = File.realpath(root)
    denylist = File.realpath(denylist)
    raise ArgumentError if denylist == root || denylist.start_with?("#{root}/") || !File.file?(denylist)

    values = File.read(denylist, encoding: 'UTF-8')
    raise ArgumentError unless values.valid_encoding?

    needles = values.split(/\R/).map { |line| line.gsub(/\A[[:space:]]+|[[:space:]]+\z/, '') }
                    .reject { |value| value.empty? || value.start_with?('#') }.map(&:b)
    raise ArgumentError if needles.empty? || git_output(root, 'rev-parse', '--show-prefix') != "\n"

    git_output(root, 'ls-files', '--cached', '-z').split("\0").count do |relative|
      path = File.join(root, relative)
      content = File.symlink?(path) ? File.readlink(path).b : File.binread(path)
      needles.any? { |value| content.include?(value) }
    end
  end

  def self.main(argv, stderr: $stderr, stdout: $stdout)
    root = Dir.pwd
    self_test = false
    OptionParser.new do |options|
      options.on('--root DIR') { |directory| root = directory }
      options.on('--self-test') { self_test = true }
    end.parse!(argv)
    if self_test
      test
      stdout.puts 'deployment-coordinate scanner self-test passed'
      return 0
    end

    configured = ENV.fetch(DENYLIST_ENV, '')
    if configured.empty?
      stderr.puts 'set NAVIGATOR_DEPLOYMENT_COORDINATES_DENYLIST to an external file'
      return 2
    end

    matches = validate(root, configured)
    if matches.positive?
      stderr.puts "deployment-coordinate denylist matched #{matches} repository file(s)"
      return 1
    end
    stdout.puts 'deployment-coordinate denylist scan passed'
    0
  rescue ArgumentError, SystemCallError
    stderr.puts READ_FAILURE
    2
  end

  def self.test
    require 'stringio'

    Dir.mktmpdir('navigator-coordinates-') do |directory|
      root = File.join(directory, 'source')
      external = File.join(directory, 'private')
      FileUtils.mkdir_p([root, external])
      git_output(root, 'init', '--quiet')
      probe = 'synthetic-coordinate-probe.invalid'
      denylist = File.join(external, 'coordinates.txt')
      ordinary = File.join(root, 'ordinary.txt')
      File.write(denylist, "#{probe}\n")
      File.write(ordinary, "synthetic source\n")
      FileUtils.mkdir_p(File.join(root, 'node_modules'))
      File.write(File.join(root, 'node_modules/private.txt'), probe)
      raise 'ignored source was scanned' unless validate(root, denylist).zero?

      FileUtils.mkdir_p(File.join(root, 'target'))
      File.write(File.join(root, 'target/planted.txt'), probe)
      File.symlink(probe, File.join(root, 'link-text'))
      File.write(File.join(external, 'outside.txt'), probe)
      File.symlink('../private/outside.txt', File.join(root, 'outside-link'))
      git_output(root, 'add', '--', 'ordinary.txt', 'target/planted.txt', 'link-text', 'outside-link')
      raise 'tracked additions or symlinks were scanned incorrectly' unless validate(root, denylist) == 2

      File.binwrite(File.join(root, 'binary.bin'), "\x00#{probe}\xff".b)
      git_output(root, 'add', '--', 'binary.bin')
      raise 'tracked binary was skipped' unless validate(root, denylist) == 3

      previous = ENV[DENYLIST_ENV]
      begin
        failures = [
          [File.join(root, 'target'), denylist],
          [File.join(root, 'source-private-root'), denylist],
          [ordinary, denylist],
          [external, denylist],
          [root, ordinary],
          [root, File.join(external, 'missing-private-name.txt')]
        ]
        File.delete(ordinary)
        failures << [root, denylist]
        failures.each do |input_root, input_denylist|
          ENV[DENYLIST_ENV] = input_denylist
          stderr = StringIO.new
          status = main(['--root', input_root], stderr: stderr)
          unless status == 2 && stderr.string == "#{READ_FAILURE}\n"
            raise 'incomplete scan was accepted or revealed an input path'
          end
        end
      ensure
        ENV[DENYLIST_ENV] = previous
      end
    end
  end
end

exit DeploymentCoordinates.main(ARGV) if $PROGRAM_NAME == __FILE__
