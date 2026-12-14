# Compare Typst PDF previews against Word previews converted by LibreOffice.
require 'fileutils'
require 'open3'
require 'optparse'
require 'tmpdir'
require 'timeout'

module FidelityHarness
  ROOT = File.expand_path('..', __dir__)
  REPORT = File.join(ROOT, 'docs/soffice-fidelity-drift-report.md')
  FIXTURES = {
    'pleading-nv-notice' => 'cli/tests/fixtures/synthetic_nevada_matter/templates/nevada_notice_of_compliance.md',
    'pleading-ca-notice' => 'cli/tests/fixtures/synthetic_matter/templates/notice_of_compliance.md',
    'pleading-ca-rfa' => 'cli/tests/fixtures/synthetic_matter/templates/rfa_responses.md',
    'agreement-mutual-nda' => 'templates/notations/neon_law/mutual_nda.md',
    'agreement-msa' => 'templates/notations/neon_law/master_services_agreement.md'
  }.freeze

  INSTALL_GUIDANCE = <<~TEXT
    navigator: LibreOffice (soffice) was not found. The fidelity harness needs it to convert DOCX to PDF.
    Install LibreOffice with brew install --cask libreoffice on macOS or install libreoffice-writer on Linux.
    To use an installation outside PATH, set NAVIGATOR_SOFFICE or pass --soffice /path/to/soffice.
  TEXT

  PdfFacts = Struct.new(:pages, :highlight_pages) do
    def text
      pages.join("\n")
    end
  end

  def self.find_soffice(explicit)
    candidates = [explicit, ENV['NAVIGATOR_SOFFICE']].compact.reject(&:empty?)
    candidates.concat(ENV.fetch('PATH', '').split(File::PATH_SEPARATOR).map { |dir| File.join(dir, 'soffice') })
    candidates.find { |path| File.file?(path) && File.executable?(path) }
  end

  def self.capture(*command, timeout: nil)
    return Open3.capture3(*command, chdir: ROOT) unless timeout

    Open3.popen3(*command, chdir: ROOT, pgroup: true) do |stdin, stdout, stderr, child|
      stdin.close
      output = Thread.new { stdout.read }
      diagnostics = Thread.new { stderr.read }
      begin
        Timeout.timeout(timeout) { [output.value, diagnostics.value, child.value] }
      rescue Timeout::Error
        begin
          Process.kill('KILL', -child.pid)
        rescue Errno::ESRCH
          # Conversion already exited.
        end
        raise
      end
    end
  end

  def self.pdf_facts(path)
    info, _, status = capture('pdfinfo', path)
    count = info[/^Pages:\s+(\d+)$/, 1]
    raise "could not count PDF pages for #{File.basename(path)}" unless status.success? && count

    pages = (1..Integer(count)).map do |page|
      text, _, result = capture('pdftotext', '-f', page.to_s, '-l', page.to_s, '-layout', path, '-')
      raise "could not extract page #{page} of #{File.basename(path)}" unless result.success?

      text
    end
    PdfFacts.new(pages, highlight_pages(path))
  end

  def self.highlight_pages(path)
    stem = path.delete_suffix('.pdf')
    _, _, status = capture('pdftoppm', '-r', '50', path, stem)
    return [] unless status.success?

    Dir.glob("#{stem}-*.ppm").sort.each_with_object([]) do |ppm, highlighted|
      number = ppm[/-(\d+)\.ppm\z/, 1]
      highlighted << Integer(number, 10) if number && ppm_has_yellow?(File.binread(ppm))
      File.delete(ppm)
    end.sort
  end

  def self.ppm_has_yellow?(data)
    # Poppler writes P6 RGB data. The width and height can share a line.
    header = data.match(/\AP6\s+(\d+)\s+(\d+)\s+255(?:\r\n|\s)/)
    raise 'invalid PPM raster header' unless header

    offset = header.end(0)
    finish = offset + Integer(header[1]) * Integer(header[2]) * 3
    raise 'incomplete PPM raster' unless finish == data.bytesize

    while offset < finish
      return true if data.getbyte(offset) > 220 && data.getbyte(offset + 1) > 210 && data.getbyte(offset + 2) < 190

      offset += 3
    end
    false
  end

  def self.clause_numbers(text)
    text.scan(/NO\.\s*(\d{1,2}):/).flatten +
      text.scan(/^\s*([IVXLC]+)\.(?=\s*\S)/).flatten.map { |item| "#{item}." } +
      text.scan(/^\s*(\d{1,2})\.(?=\s*\S)/).flatten
  end

  def self.normalized_words(text)
    # Ignore page numbers, pleading rails, and punctuation differences from layout.
    text.lines.reject { |line| line.include?('PREVIEW') }.join
        .gsub(/Page\s*\d*\s*(?:of\s*\d+)?/, ' ')
        .gsub(/^\s*\d{1,2}(?=\s{2,}\S)/, '')
        .tr("’‘“”–—", "''\"\"--").split
  end

  def self.character_difference(ours, theirs)
    left = normalized_words(ours).join.delete('_').each_char.each_with_object(Hash.new(0)) { |char, counts| counts[char] += 1 }
    right = normalized_words(theirs).join.delete('_').each_char.each_with_object(Hash.new(0)) { |char, counts| counts[char] += 1 }
    (left.keys | right.keys).select { |char| left.fetch(char, 0) != right.fetch(char, 0) }.sort.first(40)
  end

  def self.signature_page(pages)
    found = pages.index { |page| page.match?(%r{/s/|signature|verify}i) }
    found && found + 1
  end

  def self.draft_banner(pages)
    pages.each_index.select { |index| pages[index].include?('PREVIEW') }.map { |index| index + 1 }
  end

  def self.first_word_pages(pages)
    pages.each_with_index.each_with_object({}) do |(page, index), where|
      normalized_words(page).each { |word| where[word] ||= index + 1 }
    end
  end

  def self.page_break_drift(ours, theirs)
    right = first_word_pages(theirs)
    drift = first_word_pages(ours).each_with_object([]) do |(word, page), entries|
      landing = right[word]
      entries << "#{word.inspect}: page #{page} → #{landing}" if landing && landing != page
    end.sort
    drift.length > 12 ? drift.first(12) + ["… and #{drift.length - 12} more drifting words"] : drift
  end

  def self.compare(typst, soffice)
    metrics = {
      'Pages' => [typst.pages.length, soffice.pages.length],
      'Signature page' => [signature_page(typst.pages), signature_page(soffice.pages)],
      'Numbered items' => [clause_numbers(typst.text), clause_numbers(soffice.text)]
    }
    material = metrics.values.any? { |left, right| left != right }
    lines = metrics.map do |label, (left, right)|
      suffix = left == right ? '' : ' — **material drift**'
      "- #{label}: Typst #{left.nil? ? 'None' : left.inspect}, LibreOffice #{right.nil? ? 'None' : right.inspect}#{suffix}"
    end
    drift = page_break_drift(typst.pages, soffice.pages)
    lines << "- Page-break drift: #{drift.empty? ? 'none' : drift.join('; ')}"
    absent = character_difference(typst.text, soffice.text)
    inventory = absent.empty? ? 'identical' : "differs — #{absent.map(&:inspect).join(', ')}"
    if typst.pages.length != soffice.pages.length
      inventory += ' — expected while page counts differ (per-page running headers)'
    end
    lines << "- Character inventory (normalized): #{inventory}"
    lines << "- Draft banner pages: Typst #{draft_banner(typst.pages)}, LibreOffice #{draft_banner(soffice.pages)}"
    lines << "- Highlighted-placeholder pages: Typst #{typst.highlight_pages}, LibreOffice #{soffice.highlight_pages}"
    [material || !absent.empty?, lines]
  end

  def self.render(navigator, soffice, directory, label, template)
    fixture = File.join(directory, label)
    FileUtils.mkdir_p(fixture)
    typst = File.join(fixture, "#{label}_typst.pdf")
    word = File.join(fixture, "#{label}.docx")
    { 'pdf' => typst, 'word' => word }.each do |format, output|
      stdout, stderr, status = capture(navigator, 'notation', format, File.join(ROOT, template), '--out', output, '--preview')
      unless status.success? && File.file?(output)
        raise "render failed for #{label} (notation #{format}):\n#{stdout}\n#{stderr}"
      end
    end
    _, stderr, status = capture(soffice, '--headless', '--norestore', '--convert-to', 'pdf:writer_pdf_Export',
                                '--outdir', fixture, word, timeout: 180)
    converted = File.join(fixture, "#{label}.pdf")
    raise "soffice conversion failed for #{File.basename(word)}: #{stderr}" unless status.success? && File.file?(converted)

    compare(pdf_facts(typst), pdf_facts(converted))
  end

  def self.wrap(line)
    return line if line.length <= 118

    words = line.split
    wrapped = [words.shift]
    words.each do |word|
      if wrapped.last.length + word.length + 1 > 118
        wrapped << "  #{word}"
      else
        wrapped[-1] += " #{word}"
      end
    end
    wrapped.join("\n")
  end

  def self.main(argv)
    args = { report: REPORT }
    OptionParser.new do |options|
      options.banner = 'Compare Typst PDF previews against Word previews converted by LibreOffice.'
      options.on('--soffice PATH') { |path| args[:soffice] = path }
      options.on('--check', 'Detect soffice without rendering') { args[:check] = true }
      options.on('--report PATH') { |path| args[:report] = path }
    end.parse!(argv)
    soffice = find_soffice(args[:soffice])
    unless soffice
      warn INSTALL_GUIDANCE
      return 2
    end
    if args[:check]
      puts "navigator: soffice found at #{soffice}"
      return 0
    end

    navigator = File.join(ROOT, 'target/debug/navigator')
    unless File.executable?(navigator)
      warn 'navigator: build the CLI first: cargo build -p cli --locked'
      return 2
    end
    %w[pdfinfo pdftotext pdftoppm].each { |tool| capture(tool, '-v') }
    commit = capture('git', 'rev-parse', '--short', 'HEAD').first.strip
    report = [
      '# LibreOffice DOCX→PDF fidelity drift report',
      '',
      "Generated by scripts/fidelity_harness.rb against commit #{commit}.",
      '',
      'Both renders are previews. The report checks page counts, numbered items, signature pages, and normalized text.',
      'Page-break drift and highlights are recorded for reference.',
      ''
    ]
    any_drift = false
    Dir.mktmpdir('navigator-fidelity-') do |directory|
      FIXTURES.each do |label, template|
        material, lines = render(navigator, soffice, directory, label, template)
        any_drift ||= material
        report.concat(["## #{label}", '', "_#{label.split('-').first} fixture, rendered from_ #{template}", ''])
        report.concat(lines)
        report << ''
      end
    end
    report << "**Material drift: #{any_drift ? 'YES' : 'no'}** across #{FIXTURES.length} fixtures."
    File.write(args[:report], report.map { |line| wrap(line) }.join("\n") + "\n")
    puts "navigator: drift report written to #{args[:report]}"
    any_drift ? 1 : 0
  rescue RuntimeError, SystemCallError, ArgumentError, Timeout::Error => error
    warn "navigator: #{error}"
    2
  end
end

exit FidelityHarness.main(ARGV) if $PROGRAM_NAME == __FILE__
