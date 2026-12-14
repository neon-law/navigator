# Compare complete Docker mount sets without trusting their presentation order.
require 'json'

class UniqueObject < Hash
  def []=(key, value)
    raise ArgumentError, 'duplicate object key' if key?(key)

    super
  end
end

def canonical_mounts(raw)
  # JSON versions with native duplicate detection build the hash before
  # calling custom setters. Older versions call UniqueObject as they parse.
  mounts = JSON.parse(raw, object_class: UniqueObject, allow_duplicate_key: false)
  raise ArgumentError, 'nonempty mount array required' unless mounts.is_a?(Array) && !mounts.empty?

  destinations = {}
  mounts.each do |mount|
    raise ArgumentError, 'mount object required' unless mount.is_a?(Hash)

    destination = mount['Destination']
    unless destination.is_a?(String) && destination.start_with?('/') && !destinations.key?(destination)
      raise ArgumentError, 'invalid or duplicate mount destination'
    end
    raise ArgumentError, 'mount type required' unless mount['Type'].is_a?(String) && !mount['Type'].empty?
    raise ArgumentError, 'boolean mount access required' unless [true, false].include?(mount['RW'])

    %w[Source Name Driver Mode Propagation].each do |field|
      raise ArgumentError, 'invalid mount string field' if mount.key?(field) && !mount[field].is_a?(String)
    end
    destinations[destination] = true
  end

  # Hash equality ignores key order and still compares every field.
  mounts.sort_by { |mount| mount.fetch('Destination') }
end

begin
  exit 1 unless ARGV.length == 2 && canonical_mounts(ARGV[0]).eql?(canonical_mounts(ARGV[1]))
rescue JSON::ParserError, ArgumentError, SystemStackError
  abort 'Invalid mount inspection; retaining captured runtime role-proof ID.'
end
