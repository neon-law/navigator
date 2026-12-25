# frozen_string_literal: true

# Name each uncovered line in the required coverage scope.
#
# Usage: missed-lines.rb EXPORT EXCLUSIONS ROOT, where EXPORT is the output of
# `cargo llvm-cov report --json`.
#
# A generic or inlined function is compiled into several binaries. The coverage
# total credits its best-covered copy, so one copy must run every line. This
# prints the lines the best copy missed.

require 'json'

# Each line's count: the highest region that starts there, else the one it continues.
def line_counts(regions)
  code = regions.select { |region| region[5].zero? && region[7].zero? }
  points = code.flat_map { |region| [region[0, 2], region[2, 2]] }.uniq.sort
  return {} if points.empty?

  by_line = Hash.new { |lines, line| lines[line] = [] }
  points.each do |point|
    around = code.select { |region| (region[0, 2] <=> point) < 1 && (point <=> region[2, 2]).negative? }
    inner = around.max_by { |region| [region[0], region[1], -region[2], -region[3]] }
    by_line[point[0]] << [inner && inner[4], inner && inner[0, 2] == point]
  end
  carried = nil
  (points.first[0]..points.last[0]).each_with_object({}) do |line, counts|
    here = by_line.fetch(line, [])
    starts = here.select(&:last).map(&:first)
    counts[line] = [carried || 0, *starts].max if carried || starts.any?
    carried = here.last[0] unless here.empty?
  end
end

export, exclusions, root = ARGV
skipped = File.readlines(exclusions, chomp: true)
data = JSON.parse(File.read(export))['data'][0]
short = data['files'].to_h { |file| [file['filename'], file['filename'].delete_prefix(root)] }
copies = Hash.new { |all, key| all[key] = [] }
data['functions'].each do |function|
  name = short[function['filenames'][0]]
  next if name.nil? || skipped.include?(name)

  copies[[name, *function['regions'][0][0, 2]]] << function['regions']
end
copies.sort_by(&:first).each do |(name, _), regions|
  next if regions.any? { |copy| copy.all? { |region| region[4].positive? } }

  best = regions.map { |copy| line_counts(copy) }.max_by { |lines| lines.values.count(&:positive?) }
  best.each { |line, count| puts "#{name}:#{line}" if count.zero? }
end
