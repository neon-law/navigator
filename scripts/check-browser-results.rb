# Check the release browser report and streamed output after Nextest succeeds.
require 'rexml/document'

def check(report, log)
  expected = %w[server::browser_e2e server::accessibility_e2e server::notation_preview_layout]
  suites = REXML::Document.new(File.read(report)).root.get_elements('testsuite')
  unless suites.map { |suite| suite.attributes['name'] }.sort == expected.sort
    raise ArgumentError, 'expected one JUnit suite for each required browser binary'
  end

  suites.each do |suite|
    name = suite.attributes['name']
    cases = suite.get_elements('testcase')
    if cases.empty? || cases.length != Integer(suite.attributes['tests'])
      raise ArgumentError, "#{name} has an empty or incomplete JUnit report"
    end
    if cases.any? { |test| %w[skipped failure error].any? { |tag| test.elements[tag] } }
      raise ArgumentError, "#{name} has a skipped or unsuccessful test"
    end
  end

  File.foreach(log) do |line|
    raise ArgumentError, "browser test returned early: #{line.strip}" if line.match?(/^\s*skipping\b.*\btest:/i)
  end
end

begin
  check(*ARGV)
rescue SystemCallError, ArgumentError, TypeError, REXML::ParseException => error
  abort error.message
end
