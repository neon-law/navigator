# Ephemeris

The reference for Navigator's own [Ephemeris](glossary/ephemeris.md): its pinned sources, the private [Astrology
Chart](glossary/astrology-chart.md) and [Astrocartography](glossary/astrocartography.md) calculations and the surfaces
that expose them, and the [Ephemeris Reference Table](glossary/ephemeris-reference-table.md) bundles `scorpio` builds.
Code lives in the `ephemeris` crate (calculation) and the `scorpio` crate (operator CLI).

## Sources, time and frame

Navigator computes positions itself instead of calling an external provider. The `ephemeris` workspace crate reads
NASA/JPL DAF/SPK kernels and interpolates barycentric positions in kilometers, so a chart is reproducible from pinned
kernel bytes plus the conversion settings recorded here. Source coverage dates use proleptic Gregorian TDB.

- **Kernels** — `de440.bsp` (type-2 Chebyshev segments), covered 1549-12-31 through 2650-01-25 TDB, plus a JPL
  Horizons-generated SPK for 2060 Chiron (type-21 modified-difference-array segments), covered 1899-12-30 through
  2050-01-02 TDB. Kernel files stay outside the repository; `ephemeris/manifest.json` pins each file's SHA-256 digest,
  byte size, source URL, retrieval UTC, upstream version, and coverage window.
- **Loading** — the boot-time loader verifies every file's byte size and SHA-256 before parsing and refuses any
  mismatch. Storage resolves through the `EphemerisStore` trait. `FilesystemStore` rooted at `$NAVIGATOR_EPHEMERIS_DIR`
  serves development and tests. A deployment without that directory reads each pinned file at boot from its private
  documents bucket (`NAVIGATOR_DOCUMENTS_BUCKET`) under `ephemeris/<file name>`, for example `ephemeris/de440.bsp`; the
  chart doors answer 503 until every file has loaded and verified. Kernels are never placed in the public assets bucket.
- **Time standard** — normalized civil birth labels before 1972 are UT1. Adding the pinned delta-T model gives physical
  TT. From 1972, hifitime converts UTC→TAI→TT using pinned IERS leap seconds and TT = TAI + 32.184 s; TAI−UTC is 37 s
  from 2017. Both paths convert TT→TDB with the periodic relativistic term, bounded by about 1.7 ms. SPK segments are
  functions of physical TDB. The historical civil convention approximates UTC without reconstructing fractional
  1961–1971 adjustments.
- **Reference frame** — ICRF/J2000 (SPK frame id 1). Segments declared in any other frame are refused rather than
  rotated.
- **Verification** — JPL geometric comparison gates are 0.01 km for tested major-body states, 0.1 km for the Moon,
  and 50 km for Chiron. They are software/model cross-check margins, not absolute astronomical uncertainties.

The mean ascending lunar node uses the IERS Conventions (2003) longitude from ERFA 2.0.1, with IAU 2000B nutation and
IAU 2006 true obliquity. The calculation provenance names these models. Swiss Ephemeris 2.10.03 supplies independent
validation fixtures; the mean-node grid retains a one-arcsecond comparison limit. ERFA-derived routines retain the
upstream notice in the repository `NOTICE`.

## Raw-source acquisition

After `navigator site login --host <deployment>`, run:

```bash
scorpio download --host <deployment> --dir ./jpl-reference
```

The deployment authorizes the signed session as Owner or Admin through `GET /app/api/ephemeris/sources` before any
source transfer or local bundle check. Cached credential roles do not grant access, and scoped CI sessions cannot use
this door. The bounded version-2 catalogue contains only the checked-in DE440 pin. The CLI rejects different versions,
source URLs, hashes, sizes, additional fields, or files rather than adopting new pins.

The CLI obtains `de440.bsp` directly from its pinned NAIF URL using a separate client without Navigator credentials;
neither client follows redirects. [NAIF's kernel rules](https://naif.jpl.nasa.gov/naif/rules.html) permit downloading
and using kernels on its server and redistributing unmodified NAIF kernels. The [official planetary kernel
directory](https://naif.jpl.nasa.gov/pub/naif/generic_kernels/spk/planets/) distributes DE440. Generated Horizons
kernels are outside this acquisition catalogue.

`--dir` names an immutable completed bundle containing the ordinary raw `de440.bsp` file and `source-manifest.json`. The
CLI verifies the exact byte count and SHA-256 in a sibling staging directory before atomic publication without
replacement. A repeated command accepts only the same fully verified bundle. Existing empty directories, different or
corrupt contents, links, and concurrent destination creation are refused without replacing user data. Failed transfers
remove only their own staging directory. This command acquires raw reference sources; it creates no personal chart
export or derived numerical table.

## Private chart calculation

`AstrologyChartProvider` loads a version-2 manifest and calculates locally. It makes no network calls and creates no
persistent records. Its owner chooses the authorized sharing scope, bounded FIFO cache capacity, and lifetime.
`clear_cache()` releases retained results; existing callers may still hold their returned references. Cache identity
includes the original civil input and precision, resolved instant, coordinates, body order, every setting, IANA rules
version, algorithm version, and the complete source manifest. Concurrent callers receive their own original input.

A [Birth Time](glossary/birth-time.md) resolves through pinned IANA rules. The initial calculation window is 1900-01-01
inclusive to 2050-01-01 exclusive in the normalized universal civil calendar. The whole uncertainty interval must fit
that window. Unknown times retain only the date and zone and return no positions or angles. Approximate times return
nominal positions with their stated uncertainty, without houses or angles. Civil leap-second input is rejected.

| Convention | Supported selection |
| --- | --- |
| Zodiac | Tropical |
| Observer | Geocentric |
| Frame | True equator and ecliptic of date, IAU 2006/2000B |
| Lunar points | Mean and true [Lunar Nodes](glossary/lunar-node.md) as separate bodies; [Lilith](glossary/lilith.md) |
| Refraction | None |
| Houses | None, Equal, Whole Sign, [Placidus](glossary/placidus.md) |

Sidereal/Lahiri, topocentric, refracted, and raw ICRF chart output requests return an explicit error, as does Placidus
inside a polar circle. There is no substituted house system. At a pole or degenerate horizon/ecliptic intersection,
angles and houses are absent. Equal houses start at the ascendant; Whole Sign starts at the beginning of its tropical
sign.

The selectable inventory is Sun, Moon, Mercury, Venus, Mars, Jupiter, Saturn, Uranus, Neptune, Pluto, Chiron, the mean
and true North and South Nodes, and Lilith. Astrocartography lines use the first twelve, through the mean North Node. It
includes no fixed-star catalog or additional minor bodies. Each physical body records its SPK target ID. The lunar
points have neither a target ID nor a physical distance. Empty selections request angles only; repeated bodies are
rejected.

Positions include ecliptic longitude/latitude and right ascension/declination in degrees, plus light-time-corrected
physical distance in kilometers. Signed speeds use a centered 60-second difference, in degrees/day and kilometers/day;
longitude differences wrap across zero. The apparent solver applies light time, annual aberration, precession, and
nutation. It does not apply gravitational light deflection or atmospheric refraction. Position lookup evaluates native
SPK polynomials rather than interpolating a daily table.

Provenance records the civil calendar and its UT1/UTC scale, physical TT/TDB, and explicit UT1. Historical inputs have
no invented UTC reading. Modern Earth rotation uses TT minus [Delta T](glossary/delta-t.md), with pinned USNO
observations and forecasts and explicit extrapolation beyond the published forecast. Historical dates before 1955 use
the published Espenak-Meeus polynomials. The quoted source error is separate from a guaranteed model error; missing
errors and extrapolation are not labeled zero uncertainty. Precession, nutation, and node series use TDB as a TT
approximation within about 1.7 ms. Future UTC follows the pinned clock model. Calculation errors omit birth input and
derived positions; personal request and response types have no debug formatting.

The calculation provenance and cache identity include every numerical model and the original Earth-rotation source URLs,
retrieval UTC, upstream snapshot identity, SHA-256, and byte count. These public source data are verified and normalized
at compile time; requests perform no source-network calls. The source contract is in
[`ephemeris/data/usno/README.md`](../ephemeris/data/usno/README.md).

Resolved chart results carry a `ChartInstant`, pairing the physical epoch with explicit UT1. Use `gast_degrees_for`,
`lines_for_instant`, and `LineProvenance::for_instant` for these results. Raw `Epoch` line APIs interpret their input
through hifitime's proleptic UTC model and do not resolve historical birth clocks. The algorithm identity is chart-v3.

### Chart benchmark

Run the synthetic full-inventory benchmark with exact manifest files available locally:

```bash
NAVIGATOR_EPHEMERIS_DIR=/path/to/pinned-kernels cargo run -p ephemeris --release --example chart_benchmark
```

It reports verified loading, first private calculation, and 100 observations per operation: request-local
`calculate_uncached`, bounded-cache miss, independently prewarmed cache hit, canonical geometry construction, ordered
numerical-row materialization, and GeoJSON encoding. Cache clearing and hit prewarming occur outside timed calls;
returned-value destruction also occurs outside each timed operation. Geometry and encoding use the same fixed synthetic
full-inventory chart. Output contains durations and counts, without birth inputs, positions, epochs or provenance.

Summaries use nearest-rank p50 and p95: sort observations and select the one-based rank `ceil(p * count / 100)`. For an
even count, nearest-rank p50 selects the lower middle observation rather than an averaged median. These are local
measurements, without a CI latency threshold or an inference about source accuracy. The benchmark measures native
SPK-backed calculations; it supplies no sampled-table interpolation or replacement astronomy engine.

Swiss house fixtures validate the angle construction with explicit sidereal angle and obliquity inputs, independently of
the chosen Earth-rotation prediction model.

## Chart surfaces

The design gallery shows a calculated reference for 2000-01-01 at 12:00 UTC, at latitude and longitude zero. It collects
no birth information. Its pinned JPL source, calculation settings, body states, and generator identity travel with the
reference. The wheel and text tables show signed motion, house cusps, and selectable aspect relationships.

On Vesta, a signed-in Person opens their own chart at `/me`. The profile page saves their birth date, local birth time,
city, and country in `person_birth_details`, linked to their Person. The same Person can edit or remove those details
from their profile. Calculation on `/me` loads those details only for that Person and creates no saved chart.

A signed-in Person can also calculate their own chart at `/app/chart` using one-time inputs. The form asks for a birth
date, local birth time, birth city, and country, plus bodies and houses. `POST /app/api/astrology-chart` resolves the
city through Navigator's offline place index to coordinates, the IANA zone, and the UTC offset in effect on that date;
no place lookup leaves the server. By default it calculates the Sun through Pluto, Chiron, the true [Lunar
Nodes](glossary/lunar-node.md), and [Lilith](glossary/lilith.md), with [Placidus](glossary/placidus.md) houses. CI and
other scoped machine sessions and read-only client viewing sessions cannot calculate. It follows the same consent,
purpose, no-store, and no-history rules as the Project endpoint below.

`POST /app/api/projects/{id}/astrology-chart` accepts birth inputs only in its JSON body, with explicit consent and
`personal_reflection` purpose for that calculation. A participating Client or lawyer-tier viewer may calculate. Clerks,
unrelated viewers, scoped machine sessions, and read-only client viewing sessions cannot calculate. Cookie requests
require the existing CSRF protection.

The endpoint uses verified local JPL sources and returns rendering values with calculation provenance. An unknown [Birth
Time](glossary/birth-time.md) supplies no assumed instant or positions; an approximate clock supplies no houses. Birth
inputs and results remain within request handling and its private response, outside the shared result cache and standing
stores. Responses, including refusals, use `private, no-store`. No saved chart or chart history is created; the caller
controls the lifetime of its response copy.

A Project can opt into the `astrology_chart` Section on an `estate_plan_console` Matter Page, separately for its
declared Client and Lawyer lenses. The private form starts blank and disabled until its matching page hydrates. It asks
for clock precision, explicit birth inputs, supported bodies and house convention (equal, whole-sign, or Placidus), and
consent for personal reflection. It uses the same calculated wheel and position tables as the reference renderer.
Read-only viewing and local Project previews expose no calculation controls.

The form keeps its draft and result only in page-owned browser state. Editing, clearing, changing Project or leaving the
page discards them and invalidates any in-flight response. Page hiding synchronously hides personal controls and
results; a back-forward-cache restoration loads a fresh authorized blank page. No browser storage, chart history,
analytics or third-party map request receives personal chart values. Clearing releases application-owned values; it does
not promise secure erasure of browser memory or a response the reader has copied.

## Astrocartography geometry

The design gallery uses public-domain land geometry and a calculated fixed reference, with explicit source provenance.
It demonstrates projection, line visibility, selection, and a text alternative. The reference does not use a person's
birth information and supplies no personal relocation advice.

`AstrocartographyGeometry::from_response` adapts selected exact-time [Astrology Chart](glossary/astrology-chart.md)
provider states into ordered WGS84 longitude/latitude segments, equivalent numerical point rows, and GeoJSON. It
preserves body selection and order, each physical body's SPK target ID, and the mean node's absent target ID. It uses
the supplied right ascension, declination, and precise instant without source I/O or body-position recalculation.
Unknown and approximate clocks return no exact-time geography.

The convention is a geocentric, unrefracted true geographic horizon at zero altitude, with no topocentric parallax. MC
and IC have local hour angles of zero and 180 degrees. ASC and DSC follow the altitude derivative under instantaneous
diurnal rotation at fixed right ascension and declination; tangent endpoints bound the crossing arcs. Horizon curves
omit circumpolar latitudes. Antimeridian crossings retain separate segments and paired boundary vertices. Physical pole
coordinates remain available; display projection and Mercator clipping are separate operations.

Provenance retains the exact source manifest and hashes, calculation and solver versions, settings, normalized
fractional calendar reference, and TT/TDB/UT1 readings. Native ICRF source coordinates and apparent true-of-date sky
directions are identified separately. The 0.000000001-degree tolerances describe emitted-vertex altitude and meridian
hour-angle residuals, separately from astronomical source accuracy.

The canonical solver refines horizon segments until every straight WGS84 longitude/latitude edge has a continuous
0.001-degree horizon angular-condition residual bound relative to the supplied body direction. This is the
coordinate-linear interpolation defined by [GeoJSON](https://www.rfc-editor.org/rfc/rfc7946#section-3.1.1), not a bound
on geographic displacement, geodesic paths, or a map provider's projected display. Meridians retain their constant
hour-angle condition. Original physical vertices, segment order, and paired antimeridian edges are preserved.

The continuous bound follows from a second-derivative remainder for sine altitude, with conservative unit coefficient
bounds and outward-inflated arithmetic. Provenance identifies the solver version, interpolation metric, bound and a
separate 0.000000000001 sine-altitude allowance for supported-platform floating-point trigonometry and conversion. This
allowance is distinct from source accuracy and is not formal verification of the platform math library. Refinement has
finite point/depth limits and fails closed if it cannot meet the bound or make numerical progress.

This is request-local calculated data, including a precise epoch, without the original birth input or birth location. A
basemap adapter receives only geographic segments and public body labels; precise private provenance stays on the
application side. Numerical rows follow the same body, angle, segment, and vertex order as GeoJSON, with zero-based
indices and no stored-chart identity.

### Mercator display adapter

The pure `webapp::astrocartography::mercator` adapter accepts canonical lines without the private epoch or calculation
provenance. It clips each straight geographic longitude/latitude edge to the square Mercator band at `atan(sinh(pi))`,
approximately 85.05112878 degrees north and south, inserting boundary intersections. It preserves source segment order,
paired antimeridian edges and separate exit/reentry subpaths; zero-length tangencies are omitted. Canonical physical
geometry remains unchanged, including its poles and continuous geographic condition bound.

The [Google world-coordinate convention](https://developers.google.com/maps/documentation/javascript/coordinates) uses
an eastward x and southward y from the northwest corner. The adapter normalizes the base world to 0–1 on each axis;
multiplication by 256 gives zoom-zero world pixels. Paired longitude edges remain x=0 and x=1 before an explicit integer
world offset. At most eight distinct world copies may be requested, a display resource limit rather than an astronomical
convention. Output carries body, source ID, angle and source indices, with no copied birth input or private provenance.
It has no debug formatting or serialization and activates no map provider, route, or rendered surface.

Geographic intersections follow coordinate-linear edges, not geodesics. A projected straight chord does not inherit the
canonical geographic horizon-condition certificate. This adapter defines clipping and coordinate conversion, without a
new astronomical accuracy, screen-space approximation or viewport-cropping guarantee. Projection roundoff at the square
boundary is checked within sixteen machine epsilons before its final 0–1 normalization.

## Reference tables

An Ephemeris Reference Table contains reusable celestial positions at universal civil midnight, with explicit time,
frame, source and numerical conventions. It contains no person, Project, matter, birth location, timezone, consent,
chart request, house calculation or result-cache record.

`ephemeris::EphemerisReferenceTable::calculate` reads the pinned DE440 bytes through `EphemerisStore` and returns an
owned in-memory table. It validates the interval before reading sources. It creates no file, snapshot identifier,
derived-release manifest or publication. The [Ephemeris](glossary/ephemeris.md) raw-source manifest remains distinct
from this row contract.

### Sampling and inventory

The interval is start-inclusive and end-exclusive, inside `[1900-01-01, 2050-01-01)`. Each batch contains 1 through 366
days and at most 4,026 rows. This is an in-memory resource bound, not a smaller dataset coverage policy. Each calendar
midnight is constructed afresh; UTC leap seconds make some adjacent physical epochs 86,401 seconds apart.

Dates before 1972 use UT1, with no invented historical UTC reading. Dates from 1972 use UTC and the pinned leap-second
table. The calendar is proleptic Gregorian. No timezone or unknown birth-clock inference occurs. Every sample uses the
native exact-instant SPK evaluator; daily-row interpolation is unsupported.

Rows are ordered by date, then by this fixed eligible inventory:

| Body key | Source ID | Source identity |
| --- | --- | --- |
| `sun` | 10 | DE440 Sun |
| `moon` | 301 | DE440 Moon center |
| `mercury` | 199 | DE440 planet center |
| `venus` | 299 | DE440 planet center |
| `mars` | 4 | DE440 system barycenter |
| `jupiter` | 5 | DE440 system barycenter |
| `saturn` | 6 | DE440 system barycenter |
| `uranus` | 7 | DE440 system barycenter |
| `neptune` | 8 | DE440 system barycenter |
| `pluto` | 9 | DE440 system barycenter |
| `mean_node` | null | IERS 2003 mean ascending lunar node |

The Earth center is the observer, not a selectable direction. Chiron, other minor bodies and fixed stars are outside
this reference inventory. Only the compiled eligible DE440 source is read; no Chiron kernel is required or mirrored.

### Row dictionary

| Field | Representation and meaning |
| --- | --- |
| `reference_calendar` | Universal Gregorian midnight without a UTC suffix. |
| `reference_scale` | `ut1` before 1972, otherwise `utc`. |
| `julian_day_utc` | UTC Julian day, null for historical UT1 references. |
| `tt_nanoseconds_since_j2000` | Signed 64-bit coordinate from 2000-01-01T12:00:00 **TT**, in nanoseconds. |
| `tdb_nanoseconds_since_j2000` | Signed 64-bit coordinate from 2000-01-01T12:00:00 **TDB**, in nanoseconds. |
| `spk_tdb_seconds_since_j2000` | Actual floating-point seconds passed to the native SPK evaluator. |
| `model_julian_day_ut1` | Explicit modeled Earth-rotation reading, not live Earth-orientation data. |
| `delta_t_seconds` | Model TT minus UT1, seconds. |
| `delta_t_kind` | `historical_model`, `observation`, `forecast` or `extrapolation`. |
| `delta_t_reported_error_seconds` | Quoted source error only; null means unavailable. |
| `body` | Stable key from the inventory above. |
| `source_id` | Actual SPK target ID, null for the analytic mean node. |
| `longitude_deg`, `latitude_deg` | Tropical ecliptic-of-date direction, degrees; longitude is in `[0, 360)`. |
| `right_ascension_deg`, `declination_deg` | True-equator-of-date direction, degrees; RA is in `[0, 360)`. |
| `distance_km` | Emission-time geocentric range in kilometers, null for the mean node. |
| `longitude_speed_deg_per_day`, `latitude_speed_deg_per_day` | Signed angular derivatives, degrees per TDB day. |
| `distance_speed_km_per_day` | Signed derivative of the corrected range, kilometers per TDB day; null for the node. |

The TT and TDB origins are noon in their respective scales and are different physical instants. Integer coordinates
preserve computed clock readings without claiming nanosecond astronomical accuracy. The actual floating-point SPK
argument is retained separately, without rounding positions or rates. Each derivative uses a centered window of
plus/minus 30 TDB-coordinate seconds and a day of 86,400 TDB-coordinate seconds, rather than a UTC civil day.

### Models and versioning

Metadata records the row schema version, Navigator release, shared numerical algorithm, exact raw-source manifest, USNO
delta-T source hashes/model, IERS node convention, and explicit calculation settings. The raw SPK frame is ICRF/J2000;
the output frame is the true equator and ecliptic of date, using IAU 2006 precession/frame bias, IAU 2000B nutation and
true obliquity. Physical SPK directions include light time and annual aberration. The mean node follows its separate
analytic convention. Gravitational deflection and atmospheric refraction are not applied.

The row schema version, numerical algorithm version and raw-source manifest version identify different contracts. Frame,
units and time scale are explicit; samples from different conventions must not be silently combined. Node ranges/range
rates and source IDs remain null, as do unavailable quoted delta-T errors. The raw sources provide no position
covariance or guaranteed absolute astronomical error bound through this reader. Numerical validation margins are
software/model cross-checks and do not supply that missing uncertainty. Extrapolated delta-T readings have no quoted
error bound when the underlying model supplies none.

### Authenticated local files

The administrative CLI calculates a bounded table from an immutable raw DE440 bundle acquired by `scorpio download`:

```bash
scorpio tables --host <deployment> --source-dir <raw-bundle> \
  --from 1900-01-01 --to-exclusive 1900-01-03 --dir <new-table-bundle>
```

The protected source catalog authorizes the current Owner/Admin session before any local source or output read,
calculation or reuse. Cached role labels grant no access. This command performs no JPL transfer. It opens the verified
ordinary kernel file without following a link, retains that descriptor, and verifies its bounded bytes again in the
exact evaluator. The raw bundle must contain only `de440.bsp` and its matching `source-manifest.json`.

Without `--iceberg`, the completed directory contains four ordinary files:

| File | Contents |
| --- | --- |
| `reference.parquet` | Snappy-compressed rows with explicit Arrow physical types and stable field IDs 1 through 20. |
| `reference.csv` | The same ordered columns/rows; empty fields represent documented nulls. |
| `source-manifest.json` | The distinct compiled raw-source declaration and checksum pin. |
| `derived-manifest.json` | Coverage, row count, schema, model/settings, source and artifact byte/hash identities. |

TT/TDB coordinates remain signed 64-bit integers. All floating-point columns retain 64-bit values, including columns
whose entire batch is null. Calendar, scale, model-kind and body labels are strings; source IDs are nullable 32-bit
integers. CSV uses round-trip decimal representations for floating-point values and exact integer decimal strings.
Consumers must use the manifest's column types rather than infer historical all-null columns or coerce epochs through
floating-point numbers.

The content snapshot ID is the SHA-256 of the compact `serde_json` content object, with object keys recursively sorted
lexicographically and array order retained. It includes coverage, schema, model/settings, source identity and all
artifact byte/hash identities. Generation time is recorded separately and does not change that identity. The raw
manifest version, row schema version and file-format identity remain separate. A changed source, algorithm, schema or
encoded file produces a different content identity.

Each artifact is limited to 4 MiB and the derived manifest to 64 KiB. The command stages sibling files, verifies bytes,
opens fresh Parquet and CSV readers to compare schema, field IDs, rows, nulls and values, then atomically publishes the
completed directory without replacing an existing path. A failed publication removes only its own staging directory. A
matching rerun reauthorizes, checks coverage/schema/source/version, recalculates the bounded expected table and verifies
exact settings and file bytes; existing files and generation time remain unchanged. Incomplete, unrelated, corrupt,
differently configured or linked output is refused and preserved. Concurrent publication cannot replace a completed
directory.

No latest-release pointer, public hosting, cloud resources or snapshot-expiry service is created. The command accepts
universal reference dates and a pinned raw bundle only; it has no personal-chart import or export selector.

### Fixed-location Iceberg layout

`scorpio tables --iceberg` adds one immutable local Iceberg v2 table over the same reference Parquet file. It accepts
the same raw DE440 bundle and bounded dates. Authorization through the protected catalog precedes output path
canonicalization and every local source/output read, calculation or reuse.

The full canonical output path must be URI-safe ASCII, with no spaces, percent signs, non-ASCII characters or other
characters requiring URI escaping. Unsupported paths are refused before source calculation or staging. The native
filesystem reader strips the `file:` prefix without decoding escaped path characters. The command keeps valid fully
qualified file URIs and refuses unsupported locations rather than substituting an invalid URI or renaming user files.

Iceberg v2 metadata embeds the final absolute file location. The completed table must remain at that location; moving it
does not create a relocatable table. A rerun at a different location is refused and preserves the files. No relative v2
metadata paths, cloud filesystem adapter or implicit relocation are provided.

The opt-in directory retains the four reference files and adds `iceberg-manifest.json` plus a `metadata` directory:

| Metadata file | Contents |
| --- | --- |
| `v1.metadata.json` | One native Iceberg v2 schema, unpartitioned spec, unsorted order and immutable snapshot. |
| `<uuid>-m0.avro` | The native data manifest, naming only the final `reference.parquet` URI. |
| `snap-<native-id>-<uuid>.avro` | The native manifest list for that snapshot. |
| `version-hint.text` | The initial metadata version, `1`. |

The native schema retains field IDs 1 through 20 and the same physical value types. Its fields are optional; the Parquet
file's nonnullable fields remain stricter. Missing or mismatched columns fail validation; documented unavailable
quantities retain their exact null masks. Integer epoch coordinates remain native long values.

The existing v1 `derived-manifest.json` content and reference snapshot ID are unchanged by the mode. The three
Parquet/CSV/source files are byte-identical for the same calculation/settings. Independently created directories each
record their own `generated_at`; a rerun preserves all four reference files byte for byte.

`iceberg-manifest.json` separately binds `reference_snapshot_id`, final table/metadata locations, native table UUID,
snapshot ID, timestamp and each metadata file's size/hash. Its `artifact_id` hashes that actual layout. It can depend on
random UUID filenames, native generation time and final location; it is not a generation-time-independent reference
identity. Native snapshot IDs need uniqueness only within the one immutable table and are not global reference IDs.

Each native metadata file and the layout receipt is limited to 64 KiB. The command reads a closed, exact file inventory
without following links and verifies its checksums. Before publication, genuine native Iceberg readers plan and scan
staged bytes loaded into an explicit memory filesystem under their final URIs. Planned paths must name exactly the
verified reference Parquet file. All 20 ordered columns, schema/field IDs, integer values, floating-point bits, nulls
and row counts must match the computed table. No ambient filesystem or network backend can supply another file. Extra
schema/history/spec/sort/ref/statistics metadata is refused; this command supports only its own new-table shape.

Only after staged reference readers, native Iceberg scans and both receipts pass does the existing atomic NOREPLACE
publication expose the completed directory. Fresh filesystem readers verify the real final table in the interoperability
tests. Reruns reauthorize and recalculate the bounded expected reference data, verify the existing native layout and
preserve its bytes and timestamps; they do not regenerate random metadata for equality. Plain and Iceberg modes refuse
each other's existing directory shapes. There is no append, expiry, deletion or multi-snapshot maintenance command.

### Portable DuckDB file

`scorpio tables --duckdb-bin /path/to/duckdb` adds a materialized `reference.duckdb`, a typed `duckdb-manifest.json`
receipt and tested `query.sql` Moon/date-range query. It combines with `--iceberg`; the ordinary four-file bundle and
its stable reference-content snapshot ID retain the same format. The native receipt separately binds the actual
database/query bytes, reference snapshot and creator executable. Native layout bytes need not match between independent
creations. Reruns verify and preserve the existing files, generation time and timestamps.

The operator supplies an executable expanded from the exact platform asset in the [official DuckDB 2.0.0
release](https://github.com/duckdb/duckdb/releases/tag/v2.0.0), using the [checked-in
pins](../scorpio/src/ephemeris_duckdb_pins.json) for macOS arm64 or Linux amd64 GNU/musl. Expanded size and SHA-256 must
match; the version string alone is insufficient. Match the GNU or musl engine to the available Linux runtime. Navigator
does not install or download it. Linux engine runtime requirements remain separate from Navigator's static musl
executable. Authorization through the protected source catalog precedes opening the tool, raw source or output.
Navigator copies the executable through a regular-file descriptor into a private directory, verifies its exact size and
SHA-256, and executes that copy with an empty environment and owned home. User startup files and agents are disabled.

The file explicitly uses storage version `v0.10.0`. Readers tested with DuckDB 2.0.0 on macOS arm64 and Linux amd64
GNU/musl, and 1.4.5 on macOS arm64, retain the full reference schema and values. These are specific tested consumers,
not a promise about every engine version. The 1.4.5 reader is not an approved creator. DuckDB describes its storage
compatibility in the [versioned storage documentation](https://duckdb.org/docs/2.0/internals/storage).

The database contains only the 20-column materialized `ephemeris_reference_table` and three-column
`reference_provenance` table. Provenance retains the reference snapshot ID and exact derived/source manifest JSON; there
are no external views or relations. Integer nanoseconds stay native BIGINT, nullable source IDs stay INTEGER, angular
and clock quantities stay DOUBLE, and calendar/model labels stay VARCHAR. Fresh processes compare all columns, integer
values, floating-point bits and exact null masks; documented unavailable quantities remain null. The database can be
copied without the Parquet source and read independently. An accompanying Iceberg layout retains its own fixed-location
constraint.

Each child starts with clean memory. Autoloading and extension installation are disabled before attaching any database;
external access is disabled and locked after setting an exact private-file allowlist. Creation permits only its owned
Parquet, database and two observed checkpoint/WAL paths. Read-only verification permits only a verified private database
copy and its absent WAL path. Operator WAL files are never copied. No directory-wide access or spill directory is
allowed. The process uses one thread and a 128 MB working-memory limit; SQL input, output and runtime are bounded. SQL
travels through stdin, without shell execution or data in process arguments. Errors omit child output and SQL.

Checkpointing and process termination precede validation. Sidecars must be absent, database/query checksums must match,
and strict schema, object inventory, provenance and row checks must pass before the bundle's existing atomic NOREPLACE
publication. Failure removes only owned stages; completed or unrelated operator artifacts are preserved. The native file
shares the 4 MiB artifact cap. This is one immutable reference file, without append, expiry or analytical-server
lifecycle services.

### Existing-bundle observations

`scorpio tables --measure` observes an existing matching DuckDB bundle. Supply the same source directory, coverage and
output directory as the completed bundle, an explicit `--duckdb-bin`, and `--iceberg` when that layout is present. The
command never creates a missing bundle or changes its files, permissions, modification times, reference identity or
generation time. A missing, mismatched or corrupt bundle is refused. Server-authoritative Owner/Admin admission precedes
local tool, source and output access; a cached role grants no access.

Source, coverage, schema, exact artifact bytes and native table semantics are verified before observations begin.
Verification recalculates the bounded expected reference rows with the current validated source/model/release. Queries
run against a checksum-verified private read-only database copy using the existing bounded child runner. No arbitrary
SQL, import selector, original WAL file, persistent report file or analytical service is added.

The stdout JSON report binds the reference snapshot ID, coverage-day/row/body counts, Navigator release, OS,
architecture, debug-assertion mode and available parallelism when known. Storage fields contain ordinary file lengths:
Parquet, CSV and DuckDB bytes, auxiliary-file bytes, total file count and the actual Parquet row-group count. These are
logical file sizes, not allocated disk blocks. The current Arrow writer and closed file inventories remain unchanged.

Four fixed queries read every ordered column: all rows, Moon rows, the first 31 calendar days or the whole shorter
coverage, and Moon rows in that window. Their complete results are checked against expected values/nulls outside the
timing phase. The engine uses one thread, a 128 MB working-memory limit and disabled spilling. The report includes the
verified engine version and these limits.

Each query has five independent fresh-process observations. A separate process performs one excluded prewarm followed by
five warm observations in the same process. Engine seconds come from the pinned native query profile. Fresh driver
seconds start before spawning and end after child exit and captured I/O; they include bootstrap, read-only attachment,
query execution and output transfer, but exclude source verification, private copies and JSON decoding. Warm engine
seconds exclude the prewarm and process setup. Validation and cleanup are outside the measured query operations.

A fresh process is not a cold OS page cache or cold storage device. The command neither flushes system caches nor claims
that control. Engine-reported read-byte counters describe engine I/O requests, not physical device reads; they can
exceed file length and need not fall on repeated queries. Raw profiles, SQL text, file paths and ambiguous rows-scanned
counters are omitted from the report.

Summaries use the one-based nearest rank `ceil(p * count / 100)` for p50 and p95. With five samples, p95 is the maximum
observation, not a stable tail-latency estimate or performance guarantee. No timing threshold is a test requirement. For
reproducible engineering evidence, record CPU model, RAM, exact OS version, Cargo build profile/optimization,
concurrency and cache conditions alongside the report and its snapshot identity. OS/architecture and debug-assertion
fields alone do not describe all hardware or build settings.

These observations measure the current bounded inventory. The flat layout is provisional; observations do not promise an
optimal partition policy for a larger inventory or authorize public publication. The source/model/coverage and resource
bounds remain those of the reference table. Query profiling is described in the [DuckDB 2.0
documentation](https://duckdb.org/docs/2.0/sql/statements/profiling).

### Local latest-validated manifest

Use `scorpio promote` with `--release-dir`, `--bundle`, `--source-dir`, `--from`, and `--to-exclusive` to select a
completed bundle. The release directory is an existing operator-owned local directory without group or world write
permission. The bundle is its direct child, named with ASCII letters, digits, hyphens or underscores and beginning with
a letter or digit. Supply `--iceberg` and `--duckdb-bin` when the completed bundle contains those artifacts. The
protected catalogue authorizes Owner/Admin before the command accesses local files, and the existing bundle verification
checks the pinned source, data and any native artifacts before promotion.

Use `--expect-current absent` for the first promotion. For a replacement, take the current `release_id` from
`latest-validated.json` and pass it as `--expect-current`. The manifest identifies the relative bundle location,
coverage, reference snapshot ID and hashes of the exact verified receipts. The release ID binds those values and can
distinguish layouts that share a reference snapshot ID. Readers can retain a release ID and its bundle selection for
reproducibility. An exact, reverified retry preserves the existing manifest. For rollback, explicitly select an older
completed sibling with the current release ID and reverify it with the same command.

Keep the directory and completed bundles stable while using this workflow. The directory lock serializes cooperating
promotions on the local filesystem and assumes that other processes leave these files alone. A busy lock or a stale
expectation for a different selection fails without replacing the manifest. Verification and staging failures preserve
the previous selection. If directory sync fails after atomic replacement, the command reports that replacement occurred
and durability is uncertain. The command changes only the local selection and leaves all completed bundles intact.
