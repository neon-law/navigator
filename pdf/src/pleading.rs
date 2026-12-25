//! Court-paper geometry as a Typst template — jurisdiction as a
//! parameter, not a fork (#889).
//!
//! A pleading is not generic paper. It is a fixed number frame that
//! single-spaced material — the counsel block, the caption, footnotes —
//! floats over. Every measurement a calibration produces derives from one
//! number: its [`Calibration::text_height`]. [`Calibration::grid_unit`] is
//! the baseline pitch; [`Calibration::lines_per_page`] is the frame.
//! Everything else is expressed in whole grid units, because a pleading's
//! vertical rhythm is the thing the numbered rail registers against: a
//! line that lands off-grid is a line whose number is wrong.
//!
//! # Jurisdiction is a parameter
//!
//! Three calibrations differ only in their top margin, whether a numbered
//! rail exists, and how leading is set. The governing rule:
//!
//! > **Absolute leading when a rail exists to register against, relative
//! > leading when it does not.**
//!
//! A wrong calibration silently shifts every line on the page, which is
//! the failure mode this module exists to prevent. That is why the
//! calibration is a closed enum ([`Variant`]) whose table is asserted in
//! tests rather than a set of loose arguments a caller can transpose.
//!
//! # One type size, per calibration
//!
//! A given calibration has no type scale of its own: everything renders
//! at [`Calibration::type_size`], and hierarchy comes from case, weight,
//! underline, centring, and indent. Face, size, and grid are coupled —
//! leading is a function of type size — so they travel together as one
//! [`Calibration`] rather than as independent constants a caller could
//! recombine into a pitch nothing was measured against.
//!
//! # One renderer
//!
//! Typst generates the pleading paper and the browser does not
//! reimplement it, so there is no second renderer to agree with and no
//! geometry-agreement test. The browser displays what Rust produced — the
//! rendered PDF, or the page renderings from #893 — and edits Markdown.

/// The face, size, and vertical grid a pleading renders at, coupled into
/// one value because leading is a function of type size: a caller who
/// could vary [`Calibration::grid_unit`] independently of
/// [`Calibration::type_size`] could produce a pitch nothing was measured
/// against, and a rail that registers against the wrong baselines is the
/// failure this module exists to prevent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Calibration {
    /// The Typst font family this calibration sets. Never the firm's own
    /// `pdf::BRAND_FONT_STACK` — a pleading's face is a court-rule
    /// compliance decision (CRC 2.105: "essentially equivalent to
    /// Courier, Times New Roman, or Arial"), not a branding one, so
    /// [`preamble`] emits its own `#set text(font: ..)` rule that
    /// overrides the firm stack for the document it produces.
    pub face: &'static str,
    /// Point size. CRC 2.104 sets a floor — "a font size not smaller
    /// than 12 points" — not a ceiling.
    pub type_size: f64,
    /// The vertical grid a numbered rail registers against, in points.
    pub grid_unit: f64,
    /// Lines in the fixed number frame.
    pub lines_per_page: u32,
}

impl Calibration {
    /// Tinos at 14.5pt on a 24pt grid, 28 lines to the page — the one
    /// calibration this module defines today.
    ///
    /// **Tinos.** CRC 2.105 requires a face "essentially equivalent to
    /// Courier, Times New Roman, or Arial." Tinos (Steve Matteson /
    /// Ascender) is metrically identical to Times New Roman, which
    /// cannot itself be embedded here — it is Monotype-licensed. Tinos
    /// ships from Google Fonts under the SIL Open Font License, the same
    /// license family as the Noto Serif faces already embedded in this
    /// crate, so vendoring it needed no new licensing analysis.
    ///
    /// **14.5pt.** CRC 2.104's "not smaller than 12 points" is a floor.
    /// S.D. Cal. `CivLR` 5.1(a) and FRAP 32(a)(5) both require at least 14
    /// points. 14.5pt clears every floor this module currently targets.
    /// (S.D. Cal. `CivLR` 5.1(a) also says "double space," and separately
    /// permits "not more than 28 lines per page" at "no smaller than
    /// 14-point" — a page is only reachable at that line count under
    /// sub-double leading, so the two clauses contradict each other. The
    /// specific 28-line permission controls over the general
    /// double-spacing instruction; this is not wired to a `Variant` yet,
    /// so nothing here depends on the resolution, but record it so a
    /// future S.D. Cal. calibration is not "fixed" back into the
    /// contradiction.)
    ///
    /// **28 lines.** Twenty-eight numbered lines is the conventional
    /// California pleading-paper count. At a 24pt (1/3in) grid the
    /// frame is a 672pt (9⅓in) text column. CRC 2.111(1) puts line 1
    /// exactly 1in down the Letter page (792pt), so the frame ends 48pt
    /// (⅔in) above the bottom edge, and that foot is the bottom margin.
    /// The grid places three line numbers in every vertical inch, which
    /// meets CRC 2.108(4)'s "at least three line numbers for every
    /// vertical inch" floor.
    ///
    /// No rule fixes the count: CRC 2.108(4) sets the three-per-inch
    /// floor and nothing more, and a court's own packet (the Santa Clara
    /// generic pleading packet numbers 25 lines) is an example, not a
    /// rule. The 28-line frame is measured, not assumed: it ends at 744pt,
    /// and the footer's page number (750pt), rule, and 10pt title (bottom
    /// 776pt) sit in the 48pt below it with 16pt to spare before the
    /// sheet's edge. `tests/pleading_paper.rs` pins that against the
    /// rendered page.
    ///
    /// A Century-family calibration for SCOTUS booklet filings (Sup. Ct.
    /// R. 33.1(b) mandates the Century family at 12pt with 2pt-or-more
    /// leading, which Tinos cannot satisfy) is a follow-up, not built
    /// here. TODO: TeX Gyre Schola (GUST Font License, built from URW
    /// Century Schoolbook L) is the OFL-compatible candidate face.
    pub const DEFAULT: Calibration = Calibration {
        face: "Tinos",
        type_size: 14.5,
        grid_unit: 24.0,
        lines_per_page: 28,
    };

    /// Washington court paper: the same face and size, 28 lines on
    /// a 23pt grid.
    ///
    /// GR 14(a) wants letter paper with at least 1in at the top of every
    /// page after the first and at least 1in at the bottom and both sides.
    /// [`Calibration::DEFAULT`]'s 28 lines of 24pt need 672pt, which leaves
    /// only 48pt of an 11in page under a 1in top margin, so the grid shrinks
    /// instead of the line count: 28 x 23pt = 644pt, and the bottom margin
    /// is the 76pt that remains. 23pt still puts more than three numbered
    /// lines in every vertical inch.
    pub const WASHINGTON: Calibration = Calibration {
        face: "Tinos",
        type_size: 14.5,
        grid_unit: 23.0,
        lines_per_page: 28,
    };

    /// Washoe District Court Rule 10 requires 12pt type and double spacing.
    pub const WASHOE: Calibration = Calibration {
        type_size: 12.0,
        ..Self::DEFAULT
    };

    /// The text column height this calibration's grid implies:
    /// `lines_per_page x grid_unit`.
    #[must_use]
    pub fn text_height(&self) -> f64 {
        self.grid_unit * f64::from(self.lines_per_page)
    }
}

const US_LETTER_HEIGHT_POINTS: f64 = 792.0;
const POINTS_PER_INCH: f64 = 72.0;
const TWIPS_PER_POINT: f64 = 20.0;
const TWIPS_PER_INCH: f64 = POINTS_PER_INCH * TWIPS_PER_POINT;

/// A page measurement rounded to the whole unit Word records it in. Every
/// value passed here is a small positive page dimension.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn rounded(value: f64) -> u32 {
    value.round() as u32
}

/// How leading is specified for a calibration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leading {
    /// Baselines pinned to the 24pt grid, because a rail registers
    /// against them.
    Absolute,
    /// Conventional double spacing, used where no rail exists to
    /// register against.
    Relative,
}

/// A jurisdiction calibration of the same court-paper geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// Trial court with a numbered rail: 28 numbers, a double rule on the
    /// left and a single rule on the right.
    NumberedRailTrial,
    /// Trial court without a rail — a deeper top margin instead.
    NoRailTrial,
    /// Appellate brief: no rail, relative (double) leading.
    Appellate,
    /// Washington superior court (GR 14): a numbered rail on
    /// [`Calibration::WASHINGTON`], 1in at the bottom and on both sides, and
    /// the first page's top 3in kept clear by the caption.
    WashingtonSuperior,
    /// Washington court of limited jurisdiction, with counsel and the caption
    /// below GR 14's first-page clear space.
    WashingtonLimited,
    /// Second Judicial District Court of Nevada (WDCR 10).
    WashoeDistrict,
}

impl Variant {
    /// Every calibration, so a caller can enumerate rather than guess.
    pub const ALL: &'static [Variant] = &[
        Variant::NumberedRailTrial,
        Variant::NoRailTrial,
        Variant::Appellate,
        Variant::WashingtonSuperior,
        Variant::WashingtonLimited,
        Variant::WashoeDistrict,
    ];

    /// Top margin in inches.
    #[must_use]
    pub fn top_margin_inches(self) -> f64 {
        match self {
            Variant::NumberedRailTrial
            | Variant::WashingtonSuperior
            | Variant::WashingtonLimited
            | Variant::WashoeDistrict => 1.0,
            Variant::NoRailTrial | Variant::Appellate => 1.5,
        }
    }

    /// Bottom margin in points. A railed page ends its text column where
    /// the numbered frame ends, so the margin is whatever of the Letter
    /// page the top margin and [`Calibration::text_height`] leave over
    /// (48pt at the default calibration); an unrailed page keeps a plain
    /// 1in margin.
    #[must_use]
    pub fn bottom_margin_points(self) -> f64 {
        if self.has_rail() {
            US_LETTER_HEIGHT_POINTS
                - self.top_margin_inches() * POINTS_PER_INCH
                - self.calibration().text_height()
        } else {
            POINTS_PER_INCH
        }
    }

    /// Left margin in inches: the rail sits in a wider left margin.
    #[must_use]
    pub fn left_margin_inches(self) -> f64 {
        if self.has_rail() {
            1.5
        } else {
            1.0
        }
    }

    /// Right margin in inches. GR 14 keeps 1in on both sides of a
    /// Washington paper, rail or not.
    #[must_use]
    pub fn right_margin_inches(self) -> f64 {
        match self {
            Variant::NumberedRailTrial | Variant::WashoeDistrict => 0.5,
            _ => 1.0,
        }
    }

    /// The same geometry for the editable Word render, so the `.docx` and
    /// the PDF frame a pleading identically: margins, face, size, the
    /// baseline pitch, and — exactly when this calibration has one — the
    /// numbered rail.
    #[must_use]
    pub fn word_frame(self) -> word::PleadingFrame {
        let cal = self.calibration();
        word::PleadingFrame {
            face: cal.face,
            type_size_half_points: rounded(cal.type_size * 2.0),
            top_margin_twips: rounded(self.top_margin_inches() * TWIPS_PER_INCH),
            first_page_clearance_twips: rounded(
                self.first_page_clearance_points() * TWIPS_PER_POINT,
            ),
            bottom_margin_twips: rounded(self.bottom_margin_points() * TWIPS_PER_POINT),
            left_margin_twips: rounded(self.left_margin_inches() * TWIPS_PER_INCH),
            right_margin_twips: rounded(self.right_margin_inches() * TWIPS_PER_INCH),
            line_pitch_twips: rounded(cal.grid_unit * TWIPS_PER_POINT),
            rail_lines: self.has_rail().then_some(cal.lines_per_page),
        }
    }

    /// The caption layout this paper carries for a `jurisdiction:`.
    /// Washington superior-court paper prints counsel's office in the
    /// footer and no counsel block; a Nevada pleading carries Clark
    /// County's caption (LAW-243); every other puts counsel's block on
    /// lines 1–7 over the trial caption.
    #[must_use]
    pub fn caption_style(self, jurisdiction: &str) -> word::matter::CaptionStyle {
        match (self, jurisdiction.trim()) {
            (Variant::WashingtonSuperior, _) => word::matter::CaptionStyle::Washington,
            (_, "CA") => word::matter::CaptionStyle::California,
            (_, "NV") => word::matter::CaptionStyle::Nevada,
            _ => word::matter::CaptionStyle::Trial,
        }
    }

    /// Whether this calibration draws the numbered rail.
    #[must_use]
    pub fn has_rail(self) -> bool {
        match self {
            Variant::NumberedRailTrial
            | Variant::WashingtonSuperior
            | Variant::WashingtonLimited
            | Variant::WashoeDistrict => true,
            Variant::NoRailTrial | Variant::Appellate => false,
        }
    }

    /// Absolute leading exactly when a rail exists to register against.
    #[must_use]
    pub fn leading(self) -> Leading {
        if self.has_rail() {
            Leading::Absolute
        } else {
            Leading::Relative
        }
    }

    /// The face, size, and grid this calibration renders at.
    ///
    /// Washington and Washoe paper use their own court calibrations. Other
    /// variants share [`Calibration::DEFAULT`].
    #[must_use]
    pub fn calibration(self) -> Calibration {
        match self {
            Variant::WashingtonSuperior | Variant::WashingtonLimited => Calibration::WASHINGTON,
            Variant::WashoeDistrict => Calibration::WASHOE,
            Variant::NumberedRailTrial | Variant::NoRailTrial | Variant::Appellate => {
                Calibration::DEFAULT
            }
        }
    }

    /// Leave seven rail lines clear before the first page's content. At 23pt
    /// per line, this clears the two additional inches required by GR 14(a).
    fn first_page_clearance_points(self) -> f64 {
        if self == Variant::WashingtonLimited {
            f64::from(COUNSEL_LINES) * self.calibration().grid_unit
        } else {
            0.0
        }
    }

    /// The name this calibration is declared under.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Variant::NumberedRailTrial => "numbered_rail_trial",
            Variant::NoRailTrial => "no_rail_trial",
            Variant::Appellate => "appellate",
            Variant::WashingtonSuperior => "washington_superior",
            Variant::WashingtonLimited => "washington_limited",
            Variant::WashoeDistrict => "washoe_district",
        }
    }

    /// Parse a declared calibration name.
    #[must_use]
    pub fn parse(name: &str) -> Option<Variant> {
        Self::ALL
            .iter()
            .copied()
            .find(|v| v.as_str() == name.trim())
    }
}

/// The calibration a pleading renders on: a court-specific frame only where
/// that court's own rules require one, and the standard numbered pleading
/// paper ([`Variant::NumberedRailTrial`]) everywhere else (LAW-435).
/// `jurisdiction` is a code from `store/seeds/Jurisdiction.yaml`; `court` is
/// the matter's printed court title (`matter.court` in `navigator.yaml`),
/// because one state's courts can differ.
///
/// - **`WA`, a superior court** → [`Variant::WashingtonSuperior`]. GR 14(a):
///   letter paper, a 3in top margin on the first page, and 1in at the
///   bottom, at both sides, and at the top of every later page. A
///   Washington district or municipal court takes [`Variant::WashingtonLimited`],
///   with the same margins and a counsel block below the first-page clearance.
///   [GR 14(c)](https://www.courts.wa.gov/court_rules/pdf/GR/GA_GR_14_00_00.pdf)
///   applies the rule throughout Washington unless a court rule says otherwise.
/// - **`NV`, the Second Judicial District Court in Washoe County** →
///   [`Variant::WashoeDistrict`]. WDCR 10 sets 12pt type and the caption rail positions.
/// - **`US`** → [`Variant::NoRailTrial`]. Federal district local rules are
///   not uniform on the numbered rail: nothing in the Federal Rules of Civil
///   Procedure requires one, and most districts run no rail at all.
/// - **`NY`** → [`Variant::NoRailTrial`]. The CPLR and the Uniform Rules set
///   no numbered rail.
/// - **Everything else** → [`Variant::NumberedRailTrial`]: counsel block on
///   lines 1–7, the 28-line rail, and a document-title footer — the paper
///   EDCR 7.20 (Nevada) and California Rules of Court 2.108(4) require, and
///   the safe default for a court with no verified calibration.
///
/// A template overrides the choice with `pleading_frame:` (see
/// [`Variant::parse`]).
#[must_use]
pub fn variant_for(jurisdiction: &str, court: &[String]) -> Variant {
    let superior = court
        .iter()
        .any(|line| line.to_ascii_uppercase().contains("SUPERIOR COURT"));
    match jurisdiction.trim() {
        "WA" if superior => Variant::WashingtonSuperior,
        "WA" => Variant::WashingtonLimited,
        "NV" if is_washoe_district(court) => Variant::WashoeDistrict,
        "NY" | "US" => Variant::NoRailTrial,
        _ => Variant::NumberedRailTrial,
    }
}

/// Vertical space, expressible **only** in whole grid units of
/// [`Calibration::DEFAULT`].
///
/// Nothing inside the text column takes an arbitrary margin: a half-unit
/// skip would put every following baseline off the rail. Callers state
/// intent in lines, and this is the only way to move down the page.
#[must_use]
pub fn grid_skip(units: u32) -> String {
    format!(
        "#v({}pt, weak: false)\n",
        Calibration::DEFAULT.grid_unit * f64::from(units)
    )
}

/// A brief that exceeds its allowed length, reported rather than silently
/// overflowed.
///
/// Court page limits are jurisdictional and a filing over the limit gets
/// stricken, so this returns a message a caller surfaces — it never
/// truncates, because dropping a page of argument is worse than filing a
/// long one.
#[must_use]
pub fn page_limit_warning(pages: u32, limit: u32) -> Option<String> {
    (pages > limit).then(|| {
        format!("pleading runs {pages} pages against a {limit}-page limit; it will be over length")
    })
}

/// One table-of-authorities entry: italic case name, roman reporter
/// cite, dotfill, page.
///
/// The closest thing to a Bluebook rule in this crate — the case name is
/// italicised and the reporter citation is not, which is the distinction
/// a court reads the table for.
#[must_use]
pub fn authority_entry(case_name: &str, reporter_cite: &str, page: u32) -> String {
    format!(
        "#block[#emph[{case}], {cite}#box(width: 1fr, repeat[.]){page}]\n",
        case = escape(case_name),
        cite = escape(reporter_cite),
        page = page,
    )
}

/// Escape Typst markup sigils so a party or reporter name renders
/// verbatim. Case names carry ampersands, brackets, and apostrophes.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(
            c,
            '\\' | '#' | '$' | '*' | '_' | '`' | '<' | '@' | '[' | ']'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The Typst chrome for a pleading page under `variant`.
///
/// Emits the geometry from [`Variant::calibration`] so there is exactly
/// one source of truth for the measurements; changing a calibration's
/// grid changes the rail, the leading, and the text height together.
#[must_use]
pub fn preamble(variant: Variant) -> String {
    let top = variant.top_margin_inches();
    let cal = variant.calibration();
    let par_rule = match variant.leading() {
        Leading::Absolute => {
            // Typst's baseline-to-baseline pitch is text-height (the span
            // from top-edge to bottom-edge, here exactly 1em = type_size)
            // plus `leading`. So `leading` is *derived* from the
            // calibration rather than set equal to the type size: it is
            // the remainder that completes one grid unit, and only
            // happens to equal the type size when the type size is
            // exactly half the grid (as the previous 12pt/24pt pair was).
            // At 14.5pt/24pt it is not, and the rail must still register
            // against the text regardless of which face or size is
            // installed.
            let leading = cal.grid_unit - cal.type_size;
            format!(
                "#set text(font: (\"{face}\"), size: {size}pt, top-edge: 0.75em, bottom-edge: -0.25em)\n\
                 #set par(justify: false, leading: {leading}pt, spacing: {leading}pt)\n\
                 #set block(spacing: {leading}pt)\n\
                 {headings}",
                face = cal.face,
                size = cal.type_size,
                headings = heading_rules(cal.type_size, &format!("{leading}pt")),
            )
        }
        Leading::Relative => {
            format!(
                "#set text(font: (\"{face}\"), size: {size}pt)\n\
                 #set par(justify: false, leading: 1em, spacing: 1em)\n\
                 {headings}",
                face = cal.face,
                size = cal.type_size,
                headings = heading_rules(cal.type_size, "1em"),
            )
        }
    };

    let background = if variant.has_rail() {
        let count = cal.lines_per_page;
        let pitch = cal.grid_unit;
        format!(
            "  background: place(top + left, dx: 0.75in, dy: {top}in, \
             rail(count: {count}, pitch: {pitch}pt)),\n"
        )
    } else {
        String::new()
    };

    format!(
        "{rail_fn}\
         #set page(\n\
        \x20 paper: \"us-letter\",\n\
        \x20 margin: (top: {top}in, bottom: {bottom}pt, left: {left}in, right: {right}in),\n\
         {background}\
         )\n\
         {par_rule}\n",
        rail_fn = if variant.has_rail() { RAIL_FN } else { "" },
        top = top,
        bottom = variant.bottom_margin_points(),
        left = variant.left_margin_inches(),
        right = variant.right_margin_inches(),
        background = background,
        par_rule = par_rule,
    )
}

/// Page-number size in the footer. CRC 2.109 sets none.
const FOOTER_NUMBER_SIZE_POINTS: f64 = 12.0;

/// Paper-title size in the footer. CRC 2.110: "at least 10-point font".
pub const FOOTER_TITLE_SIZE_POINTS: f64 = 10.0;
const _: () = assert!(FOOTER_TITLE_SIZE_POINTS >= 10.0);

/// Counsel lines kept clear above the court's title: CRC 2.111(1) puts the
/// attorney block in lines 1 through 7, and 2.111(3) the court's title on
/// line 8, at or below 3⅓in from the top of the page.
const COUNSEL_LINES: u32 = 7;

/// Gap between compactly set caption lines. The counsel block and the
/// caption are single-spaced, independent of the body's grid leading.
const CAPTION_LEADING_POINTS: f64 = 4.0;

/// Convert the body after the caption so only ordinary California pleading prose is indented.
#[must_use]
pub fn body_source(paper: &word::paper::Paper) -> String {
    crate::markdown::pleading_to_typst(paper)
}

/// The Typst chrome a pleading's paper adds to [`preamble`]: the footer on
/// every page and, when the body carries a caption, the first-page counsel
/// block, court title, and two-column caption.
///
/// The footer holds the page number (CRC 2.109, Arabic, consecutive, at
/// the bottom), then a printed rule, then the paper's title at 10pt
/// (CRC 2.110) abbreviated to one line by [`word::paper::footer_title`].
/// A paper with no `#` title gets the number and rule alone.
///
/// Each caption piece is laid out compactly, then padded up to a whole
/// number of grid lines, so the body that follows starts on a numbered
/// line. The counsel block is padded to seven lines, which lands the
/// court's title on line 8: 1in plus seven 24pt lines is 3⅓in down.
///
/// A caption that carries counsel's `office` (Washington) moves counsel to
/// the footer instead: the title and "Page N of M" on the left, the office
/// on the right, under the rule, on every page.
#[must_use]
pub fn chrome(variant: Variant, paper: &word::paper::Paper) -> String {
    let office = paper
        .caption
        .as_ref()
        .map_or(&[][..], |caption| caption.office.as_slice());
    let position = paper.page_number_position();
    let roman = paper.roman_front_matter_end().is_some();
    let mut out = if office.is_empty() {
        footer(paper.footer(), position, roman)
    } else {
        office_footer(paper.footer(), office, position, roman)
    };
    if let Some(caption) = &paper.caption {
        out.push_str(&caption_typst(variant, caption, roman));
    } else {
        push_first_page_clearance(&mut out, variant);
    }
    if paper
        .body
        .trim_start()
        .starts_with(word::paper::STIPULATION)
    {
        out.push_str("#set par(justify: true, first-line-indent: (amount: 0.5in, all: true))\n");
    }
    out
}

fn push_first_page_clearance(out: &mut String, variant: Variant) {
    let clearance = variant.first_page_clearance_points();
    if clearance > 0.0 {
        let _ = writeln!(out, "#v({clearance}pt, weak: false)");
    }
}

/// Office lines in a Washington footer: small enough that four of them sit
/// in the 76pt bottom margin under the rule.
const FOOTER_OFFICE_SIZE_POINTS: f64 = 9.0;

fn page_number(roman: bool, with_total: bool) -> String {
    let arabic = if with_total {
        r#"counter(page).display("1 of 1", both: true)"#
    } else {
        r#"counter(page).display("1")"#
    };
    if roman {
        format!(
            r#"#if here().page() < query(<navigator-pleading-body-start>).first().location().page() {{ counter(page).display("i") }} else {{ {arabic} }}"#
        )
    } else {
        format!("#{arabic}")
    }
}

fn office_footer(
    title: Option<&str>,
    office: &[String],
    position: word::paper::PageNumberPosition,
    roman: bool,
) -> String {
    let centered = position == word::paper::PageNumberPosition::BottomCenter;
    let number = page_number(roman, !centered);
    let centered_number = if centered {
        format!("align(center, text(size: {FOOTER_NUMBER_SIZE_POINTS}pt)[{number}])\n")
    } else {
        String::new()
    };
    let left_number = if centered {
        String::new()
    } else {
        format!("Page {number}")
    };
    let title = title
        .map(word::paper::footer_title)
        .filter(|t| !t.is_empty())
        .map(|t| format!("{} \\\n", escape(&t)))
        .unwrap_or_default();
    format!(
        "#set page(footer-descent: 6pt, footer: context {{\n\
         \x20 set par(leading: 2pt, spacing: 0pt)\n\
         \x20 set block(spacing: 0pt)\n\
         \x20 line(length: 100%, stroke: 0.5pt)\n\
         \x20 v(3pt)\n\
         {centered_number}\
         \x20 grid(columns: (1fr, auto), column-gutter: 12pt,\n\
         \x20   text(size: {FOOTER_TITLE_SIZE_POINTS}pt)[{title}{left_number}],\n\
         \x20   align(right, text(size: {FOOTER_OFFICE_SIZE_POINTS}pt)[{office}]),\n\
         \x20 )\n\
         }})\n",
        office = caption_lines(office),
    )
}

fn footer(title: Option<&str>, position: word::paper::PageNumberPosition, roman: bool) -> String {
    let left = position == word::paper::PageNumberPosition::Left;
    let align = if left { "left" } else { "center" };
    let prefix = if left { "Page " } else { "" };
    let number = page_number(roman, left);
    let title = title
        .map(word::paper::footer_title)
        .filter(|t| !t.is_empty())
        .map(|t| {
            format!(
                "    #text(size: {FOOTER_TITLE_SIZE_POINTS}pt)[{}]\n",
                escape(&t)
            )
        })
        .unwrap_or_default();
    format!(
        "#set page(footer-descent: 6pt, footer: context {{\n\
         \x20 set par(leading: 0pt, spacing: 0pt)\n\
         \x20 set block(spacing: 0pt)\n\
         \x20 set text(top-edge: \"ascender\", bottom-edge: \"descender\")\n\
         \x20 align({align})[\n\
         \x20   #text(size: {FOOTER_NUMBER_SIZE_POINTS}pt)[{prefix}{number}]\n\
         \x20   #v(3pt)\n\
         \x20   #line(length: 100%, stroke: 0.5pt)\n\
         \x20   #v(3pt)\n\
         {title}\
         \x20 ]\n\
         }})\n"
    )
}

fn caption_lines(lines: &[String]) -> String {
    lines
        .iter()
        .map(|line| escape(line))
        .collect::<Vec<_>>()
        .join(" \\\n")
}

use std::fmt::Write as _;

/// The caption's left cell: the main action, then any cross-action under a
/// rule drawn beneath the main action's last line (`Defendants.`).
fn party_cell(caption: &word::paper::Caption) -> String {
    if caption.cross_parties.is_empty() {
        return caption_lines(&caption.parties);
    }
    format!(
        "#block(width: 100%, stroke: (bottom: 0.5pt), inset: (bottom: 3pt), below: 6pt)[{}]{}",
        caption_lines(&caption.parties),
        caption_lines(&caption.cross_parties),
    )
}

/// The left column's width: half the text (or the page's center on
/// California paper), widened to 15/26 of the text — 5400 of 9360 twips on
/// a 6.5in column — when two actions' parties share it.
fn party_column(variant: Variant, caption: &word::paper::Caption, page_center: f64) -> String {
    if !caption.cross_parties.is_empty() {
        let text =
            (8.5 - variant.left_margin_inches() - variant.right_margin_inches()) * POINTS_PER_INCH;
        format!("{}pt", text * 15.0 / 26.0)
    } else if caption.california {
        format!("{page_center}pt")
    } else {
        "1fr".into()
    }
}

fn caption_typst(variant: Variant, caption: &word::paper::Caption, roman: bool) -> String {
    let cal = variant.calibration();
    let grid = cal.grid_unit;
    // On a rail, every block is followed by the leading's worth of space
    // (`#set block(spacing: ..)` in the preamble), so a block that is to
    // take whole grid lines is that much shorter than they are.
    let gap = if variant.has_rail() {
        cal.grid_unit - cal.type_size
    } else {
        0.0
    };
    let counsel_min = if variant.has_rail() { COUNSEL_LINES } else { 0 };
    let page_center = f64::from(variant.word_frame().to_page_center_twips()) / TWIPS_PER_POINT;
    let counsel_width = if caption.california {
        format!("{page_center}pt")
    } else {
        "58%".into()
    };
    let mut out = String::new();
    if caption.page_count {
        // In the top margin of page 1, clear of the rail and the text.
        let front_pages = if roman {
            " + query(<navigator-pleading-body-start>).first().location().page() - 1"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "#place(top + left, dy: -0.5in)[#context [Total pages: \
             #(counter(page).final().first(){front_pages})]]"
        );
    }
    push_first_page_clearance(&mut out, variant);
    let _ = write!(
        out,
        "#let snap(min: 0, body) = layout(size => {{\n\
         \x20 let h = measure(block(width: size.width, body)).height\n\
         \x20 let lines = calc.max(min, calc.ceil(h / {grid}pt - 0.001))\n\
         \x20 block(width: 100%, height: lines * {grid}pt - {gap}pt, body)\n\
         }})\n"
    );
    if variant == Variant::WashoeDistrict {
        write_washoe_caption(&mut out, caption, grid, gap, page_center);
        return out;
    }
    // A railed page keeps its first seven lines for counsel; a caption with
    // no counsel block (Washington) keeps them blank, which is what holds
    // the court's title below GR 14's 3in first-page margin.
    if !caption.counsel.is_empty() || (variant.has_rail() && !caption.court.is_empty()) {
        let counsel = if caption.california && !caption.counsel.is_empty() {
            wrap_counsel(&mut out, &caption.counsel, page_center)
        } else {
            caption_lines(&caption.counsel)
        };
        let _ = write!(
            out,
            "#snap(min: {counsel_min})[\n\
             #set par(leading: {CAPTION_LEADING_POINTS}pt, spacing: {CAPTION_LEADING_POINTS}pt)\n\
             #block(width: {counsel_width})[{counsel}]\n\
             ]\n"
        );
    }
    if !caption.court.is_empty() {
        let _ = writeln!(
            out,
            "#align(center)[#strong[{}]]",
            caption_lines(&caption.court)
        );
    }
    if !caption.parties.is_empty() || !caption.case.is_empty() {
        write_caption_columns(&mut out, variant, caption, page_center, gap);
    }
    out
}

fn is_washoe_district(court: &[String]) -> bool {
    let title = court.join(" ").to_ascii_lowercase();
    title.contains("second judicial district")
        && (title.contains("washoe county") || title.contains("county of washoe"))
}

// WDCR 10(11) sets separate rail positions for the title, parties, and case fields.
fn write_washoe_caption(
    out: &mut String,
    caption: &word::paper::Caption,
    grid: f64,
    gap: f64,
    page_center: f64,
) {
    let case_offset = grid * 2.0;
    let _ = writeln!(
        out,
        "#let washoe-caption-slot(lines, body) = layout(size => {{\n\
         \x20 let height = lines * {grid}pt - {gap}pt\n\
         \x20 let required = measure(block(width: size.width, body)).height\n\
         \x20 assert(required <= height, message: \"The Washoe caption is too tall for its numbered lines\")\n\
         \x20 block(width: 100%, height: height, body)\n\
         }})\n\
         #washoe-caption-slot(5)[#set par(leading: 0pt, spacing: 0pt)\n\
           #block(width: {page_center}pt)[{}]]\n\
         #washoe-caption-slot(3)[#move(dx: -0.5in)[#block(width: 6.5in)[#align(center)[#strong[{}]]]]]\n\
         #snap(min: 1)[#grid(columns: ({page_center}pt, 1fr),\n\
           grid.cell(stroke: (right: 0.5pt, bottom: 0.5pt), inset: (right: 8pt, bottom: 8pt))[{}],\n\
           grid.cell(inset: (left: 8pt))[#v({case_offset}pt, weak: false){}],\n\
         )]",
        caption_lines(&caption.counsel),
        caption_lines(&caption.court),
        party_cell(caption),
        caption_lines(&caption.case),
    );
}

/// Give exceptionally wide tokens invisible line-break opportunities. The
/// rest of the counsel block wraps at its ordinary word boundaries.
fn wrap_counsel(out: &mut String, lines: &[String], width: f64) -> String {
    let _ = writeln!(
        out,
        r#"#let wrap-counsel(lines) = context {{
  lines.map(line => line.split(" ").map(word => {{
    if measure(text(word)).width > {width}pt {{
      let pieces = ()
      let piece = ""
      for cluster in word.clusters() {{
        if piece != "" and measure(text(piece + cluster)).width > {width}pt {{
          pieces.push(piece)
          piece = cluster
        }} else {{ piece += cluster }}
      }}
      pieces.push(piece)
      text(pieces.join("\u{{200b}}"))
    }} else {{ text(word) }}
  }}).join([ ])).join(linebreak())
}}"#
    );
    let arguments = lines
        .iter()
        .map(|line| crate::markdown::typst_string(line))
        .collect::<Vec<_>>()
        .join(", ");
    format!("#wrap-counsel(({arguments},))")
}

fn write_caption_columns(
    out: &mut String,
    variant: Variant,
    caption: &word::paper::Caption,
    page_center: f64,
    gap: f64,
) {
    let grid = variant.calibration().grid_unit;
    let left = party_column(variant, caption, page_center);
    let compact = format!(
        "[#set par(leading: {CAPTION_LEADING_POINTS}pt, spacing: {CAPTION_LEADING_POINTS}pt)\n\
         #grid(columns: ({left}, 1fr),\n\
         grid.cell(stroke: (right: 0.5pt, bottom: 0.5pt), inset: (right: 8pt, bottom: 8pt))[{}],\n\
         grid.cell(inset: (left: 8pt))[{}],\n\
         )]",
        party_cell(caption),
        caption_lines(&caption.case),
    );
    if caption.california && variant.has_rail() {
        let bottom = US_LETTER_HEIGHT_POINTS - variant.bottom_margin_points();
        let _ = write!(
            out,
            "#let caption-row(last: false, body) = layout(size => {{\n\
             \x20 let h = measure(block(width: size.width, body)).height\n\
             \x20 let lines = calc.max(1, calc.ceil(h / {grid}pt - 0.001))\n\
             \x20 block(width: 100%, height: lines * {grid}pt - if last {{ {gap}pt }} else {{ 0pt }}, body)\n\
             }})\n\
             #let flow-caption(compact, continued) = context {{\n\
             \x20 let y = here().position().y\n\
             \x20 if measure(block(width: {width}pt, compact)).height <= {bottom}pt - y {{ snap(min: 1, compact) }}\n\
             \x20 else {{ continued }}\n\
             }}\n",
            width = (8.5 - variant.left_margin_inches() - variant.right_margin_inches())
                * POINTS_PER_INCH
        );
        let mut cells = String::from("grid.vline(x: 1, stroke: 0.5pt),\n");
        let parties: Vec<&String> = caption
            .parties
            .iter()
            .chain(&caption.cross_parties)
            .collect();
        if !caption.cross_parties.is_empty() {
            let _ = writeln!(
                cells,
                "grid.hline(y: {}, start: 0, end: 1, stroke: 0.5pt),",
                caption.parties.len()
            );
        }
        let rows = parties.len().max(caption.case.len());
        for index in 0..rows {
            let party = parties.get(index).map_or("", |line| line.as_str());
            let case = caption.case.get(index).map_or("", String::as_str);
            let last = index + 1 == rows;
            let _ = writeln!(
                cells,
                "grid.cell(inset: (right: 8pt))[#caption-row(last: {last})[{}]],\n\
                 grid.cell(inset: (left: 8pt))[#caption-row(last: {last})[{}]],",
                escape(party),
                escape(case),
            );
        }
        cells.push_str("grid.hline(start: 0, end: 1, stroke: 0.5pt),\n");
        let _ = writeln!(
            out,
            "#flow-caption({compact})[\n\
             #set par(leading: {CAPTION_LEADING_POINTS}pt, spacing: {CAPTION_LEADING_POINTS}pt)\n\
             #grid(columns: ({left}, 1fr), {cells})\n\
             ]"
        );
    } else {
        let _ = writeln!(out, "#snap(min: 1){compact}");
    }
}

/// Headings in the calibration's one type size, set apart by weight, with
/// the same space above and below as between paragraphs — so a heading
/// takes whole grid lines and the body under it stays on the rail. A
/// paper's `#` title is centred, as a court expects.
fn heading_rules(type_size: f64, gap: &str) -> String {
    format!(
        "#show heading: set text(size: {type_size}pt, weight: \"bold\")\n\
         #show heading: set block(above: {gap}, below: {gap})\n\
         #show heading.where(level: 1): set align(center)\n"
    )
}

/// The numbered rail: `count` line numbers on a `pitch` grid, a double
/// rule to their right, and a single rule at the right margin. Defined
/// once as Typst so the numbers and the rules share one coordinate
/// system and cannot drift apart.
const RAIL_FN: &str = "\
#let rail(count: 28, pitch: 24pt) = {\n\
\x20 box(width: 100%, height: count * pitch)[\n\
\x20   #for i in range(count) [\n\
\x20     #place(top + left, dy: i * pitch, \
box(width: 0.35in)[#align(right)[#text(size: 12pt)[#(i + 1)]]])\n\
\x20   ]\n\
\x20   #place(top + left, dx: 0.45in, line(angle: 90deg, length: count * pitch, \
stroke: 0.5pt))\n\
\x20   #place(top + left, dx: 0.47in, line(angle: 90deg, length: count * pitch, \
stroke: 0.5pt))\n\
\x20   #place(top + right, line(angle: 90deg, length: count * pitch, stroke: 0.5pt))\n\
\x20 ]\n\
}\n";

#[cfg(test)]
mod tests {
    use super::{
        authority_entry, chrome, grid_skip, page_limit_warning, preamble, variant_for, Calibration,
        Leading, Variant,
    };

    /// The single derivation the layout hangs off. If this drifts, every
    /// other measurement is wrong.
    #[test]
    fn text_height_is_twenty_eight_twenty_four_point_lines() {
        let cal = Calibration::DEFAULT;
        assert!((cal.text_height() - 672.0).abs() < f64::EPSILON);
        assert!((cal.grid_unit - 24.0).abs() < f64::EPSILON);
        assert_eq!(cal.lines_per_page, 28);
        assert!((cal.type_size - 14.5).abs() < f64::EPSILON);
        assert_eq!(cal.face, "Tinos");
    }

    /// GR 14(a): Washington paper keeps at least 1in at the bottom and both
    /// sides of every page, and its 28-line frame fills the column exactly.
    #[test]
    fn washington_paper_keeps_an_inch_at_the_bottom_and_both_sides() {
        let variant = Variant::WashingtonSuperior;
        assert!(variant.bottom_margin_points() >= 72.0);
        assert!(variant.left_margin_inches() >= 1.0);
        assert!(variant.right_margin_inches() >= 1.0);
        let column = 792.0 - variant.top_margin_inches() * 72.0 - variant.bottom_margin_points();
        assert!((column - variant.calibration().text_height()).abs() < f64::EPSILON);
        assert!(72.0 / variant.calibration().grid_unit >= 3.0);
    }

    /// The railed text column is exactly the numbered frame: line 1 sits
    /// 1in down the Letter page and the bottom margin is the 48pt foot the
    /// 672pt frame leaves, so `792pt - 72pt - 48pt = 672pt`. A column
    /// taller or shorter than the frame would put a line beside no number,
    /// or a number beside no line.
    #[test]
    fn the_railed_text_column_is_exactly_the_numbered_frame() {
        const US_LETTER_HEIGHT_PT: f64 = 792.0;
        let variant = Variant::NumberedRailTrial;
        let top = variant.top_margin_inches() * 72.0;
        let bottom = variant.bottom_margin_points();
        assert!((bottom - 48.0).abs() < f64::EPSILON);
        let column = US_LETTER_HEIGHT_PT - top - bottom;
        assert!((column - variant.calibration().text_height()).abs() < f64::EPSILON);
        // Three numbered lines in every vertical inch: CRC 2.108(4)'s floor.
        assert!(72.0 / variant.calibration().grid_unit >= 3.0);
    }

    /// The Word frame carries the PDF's geometry in Word's own units, so
    /// the two renders cannot disagree about where a line lands.
    #[test]
    fn the_word_frame_carries_the_pdf_geometry() {
        let railed = Variant::NumberedRailTrial.word_frame();
        assert_eq!(
            railed,
            word::PleadingFrame {
                face: "Tinos",
                type_size_half_points: 29,
                top_margin_twips: 1440,
                first_page_clearance_twips: 0,
                bottom_margin_twips: 960,
                left_margin_twips: 2160,
                right_margin_twips: 720,
                line_pitch_twips: 480,
                rail_lines: Some(28),
            }
        );
        assert_eq!(
            Variant::WashingtonSuperior.word_frame(),
            word::PleadingFrame {
                face: "Tinos",
                type_size_half_points: 29,
                top_margin_twips: 1440,
                first_page_clearance_twips: 0,
                bottom_margin_twips: 1520,
                left_margin_twips: 2160,
                right_margin_twips: 1440,
                line_pitch_twips: 460,
                rail_lines: Some(28),
            }
        );
        let plain = Variant::NoRailTrial.word_frame();
        assert_eq!(plain.rail_lines, None);
        assert_eq!(plain.top_margin_twips, 2160);
        assert_eq!(plain.bottom_margin_twips, 1440);
    }

    /// The calibration table from the issue, asserted rather than
    /// trusted: a transposed row silently shifts every line on the page.
    #[test]
    fn the_three_calibrations_match_their_specified_geometry() {
        let table = [
            (Variant::NumberedRailTrial, 1.0, true, Leading::Absolute),
            (Variant::NoRailTrial, 1.5, false, Leading::Relative),
            (Variant::Appellate, 1.5, false, Leading::Relative),
        ];
        for (variant, top, rail, leading) in table {
            let variant_str = variant.as_str();
            assert!(
                (variant.top_margin_inches() - top).abs() < f64::EPSILON,
                "{variant_str} top margin"
            );
            assert_eq!(variant.has_rail(), rail, "{} rail", variant.as_str());
            assert_eq!(variant.leading(), leading, "{} leading", variant.as_str());
            let variant_str = variant.as_str();
            assert_eq!(
                variant.calibration(),
                Calibration::DEFAULT,
                "{variant_str} calibration"
            );
        }
    }

    /// The governing rule, stated as an invariant over every calibration
    /// so a fourth one cannot be added that violates it unnoticed.
    #[test]
    fn leading_is_absolute_exactly_when_a_rail_exists_to_register_against() {
        for variant in Variant::ALL {
            let expected = if variant.has_rail() {
                Leading::Absolute
            } else {
                Leading::Relative
            };
            assert_eq!(variant.leading(), expected, "{}", variant.as_str());
        }
    }

    #[test]
    fn a_calibration_round_trips_through_its_declared_name() {
        for variant in Variant::ALL {
            assert_eq!(Variant::parse(variant.as_str()), Some(*variant));
        }
        assert_eq!(Variant::parse("some_other_court"), None);
    }

    /// Vertical space is expressible only in whole grid units.
    #[test]
    fn grid_skip_moves_in_whole_lines_only() {
        assert_eq!(grid_skip(1), "#v(24pt, weak: false)\n");
        assert_eq!(grid_skip(3), "#v(72pt, weak: false)\n");
        assert_eq!(grid_skip(0), "#v(0pt, weak: false)\n");
    }

    /// A brief over the limit is reported, never silently overflowed and
    /// never truncated — dropping argument is worse than filing long.
    #[test]
    fn page_limit_warns_rather_than_truncating() {
        assert!(page_limit_warning(30, 30).is_none());
        let warning = page_limit_warning(31, 30).expect("over-length brief must warn");
        assert!(warning.contains("31"));
        assert!(warning.contains("30"));
    }

    /// Italic case name, roman reporter cite, dotfill, page.
    #[test]
    fn an_authority_entry_italicises_only_the_case_name() {
        let entry = authority_entry("Marbury v. Madison", "5 U.S. 137", 12);
        assert!(entry.contains("#emph[Marbury v. Madison]"));
        assert!(
            entry.contains("5 U.S. 137"),
            "the reporter cite stays roman"
        );
        assert!(!entry.contains("#emph[5 U.S. 137]"));
        assert!(entry.contains("repeat[.]"), "dotfill to the page number");
        assert!(entry.ends_with("12]\n"));
    }

    /// The frame table, asserted rather than assumed: a transposed row
    /// would silently render the wrong court's paper (LAW-435).
    #[test]
    fn the_frame_table_falls_back_to_standard_numbered_paper() {
        let superior = ["SUPERIOR COURT OF WASHINGTON, COUNTY OF SAMPLE".to_string()];
        let district = ["DISTRICT COURT OF WASHINGTON, COUNTY OF SAMPLE".to_string()];
        let table = [
            ("WA", &superior[..], Variant::WashingtonSuperior),
            ("WA", &district[..], Variant::WashingtonLimited),
            ("WA", &[][..], Variant::WashingtonLimited),
            ("NV", &[][..], Variant::NumberedRailTrial),
            ("CA", &superior[..], Variant::NumberedRailTrial),
            ("NY", &[][..], Variant::NoRailTrial),
            ("US", &[][..], Variant::NoRailTrial),
            ("TX", &[][..], Variant::NumberedRailTrial),
            ("", &[][..], Variant::NumberedRailTrial),
        ];
        for (jurisdiction, court, expected) in table {
            assert_eq!(
                variant_for(jurisdiction, court),
                expected,
                "{jurisdiction} {court:?}"
            );
        }
    }

    /// A party name carrying Typst sigils must render verbatim.
    #[test]
    fn an_authority_entry_escapes_markup_in_a_party_name() {
        let entry = authority_entry("Ford & Sons [Nev.]", "1 P.2d 1", 3);
        assert!(entry.contains("Ford \\& Sons \\[Nev.\\]") || entry.contains("\\["));
        assert!(!entry.contains("[Nev.]"));
    }

    /// The rail is emitted for exactly the calibration that has one, and
    /// the geometry comes from [`Variant::calibration`].
    #[test]
    fn only_the_railed_calibration_emits_a_rail() {
        let railed = preamble(Variant::NumberedRailTrial);
        assert!(railed.contains("#let rail("));
        assert!(railed.contains("count: 28"));
        assert!(railed.contains("bottom: 48pt"));
        assert!(railed.contains("pitch: 24pt"));
        assert!(railed.contains("top: 1in"));

        for variant in [Variant::NoRailTrial, Variant::Appellate] {
            let plain = preamble(variant);
            let variant_str = variant.as_str();
            assert!(
                !plain.contains("#let rail("),
                "{variant_str} must not draw a rail"
            );
            assert!(plain.contains("top: 1.5in"), "{}", variant.as_str());
        }
    }

    /// One type size everywhere — the preamble must not introduce a
    /// second one, because a given calibration has no type scale of its
    /// own.
    #[test]
    fn the_preamble_sets_exactly_one_type_size() {
        for variant in Variant::ALL {
            let src = preamble(*variant);
            let sizes: Vec<&str> = src.match_indices("size: ").map(|(_, s)| s).collect();
            assert!(!sizes.is_empty(), "{}", variant.as_str());
            let variant_str = variant.as_str();
            assert!(
                !src.contains("size: 14pt") && !src.contains("size: 10pt"),
                "{variant_str} introduced a second type size"
            );
            assert!(
                src.contains(&format!("size: {}pt", variant.calibration().type_size)),
                "{variant_str} must set the one type size"
            );
        }
    }

    /// The face this calibration names — not the firm's own brand stack —
    /// is what the preamble actually sets, and it has to be embedded for
    /// the compile to resolve it without depending on the host.
    #[test]
    fn the_preamble_sets_the_calibrations_own_face_not_the_firm_stack() {
        for variant in Variant::ALL {
            let src = preamble(*variant);
            let variant_str = variant.as_str();
            assert!(
                src.contains(&format!("font: (\"{}\")", variant.calibration().face)),
                "{variant_str} must set its calibration's own face"
            );
            assert!(
                !src.contains("GORP Serif") && !src.contains("Noto Serif"),
                "{variant_str} must not fall back to the firm brand stack — a pleading's \
                 face is a court-rule decision, not a branding one"
            );
        }
    }

    /// Absolute leading is derived so the baseline pitch lands exactly on
    /// the grid: `text-height (= type_size) + leading = grid_unit`. This
    /// only reduces to `leading == type_size` when the type size happens
    /// to be exactly half the grid, which 14.5pt/24pt is not — a
    /// regression here would silently walk the rail off the text.
    #[test]
    fn absolute_leading_completes_the_grid_unit_rather_than_echoing_the_type_size() {
        let cal = Calibration::DEFAULT;
        let expected_leading = cal.grid_unit - cal.type_size;
        assert!(
            (expected_leading - 9.5).abs() < f64::EPSILON,
            "sanity: 24pt grid minus 14.5pt type is 9.5pt"
        );

        let src = preamble(Variant::NumberedRailTrial);
        assert!(
            src.contains(&format!("leading: {expected_leading}pt")),
            "leading must complete the grid unit, not restate the type size: {src}"
        );
        assert!(
            !src.contains(&format!("leading: {}pt", cal.type_size)),
            "leading must not be set equal to the type size at this calibration"
        );
    }

    fn paper(markdown: &str) -> word::paper::Paper {
        word::paper::parse(markdown).expect("parse")
    }

    /// The footer is the same on every page: number, rule, then the title
    /// at the CRC 2.110 floor; a paper with no title keeps number and rule.
    #[test]
    fn the_footer_holds_number_rule_and_a_ten_point_title() {
        let with = chrome(Variant::NumberedRailTrial, &paper("# MOTION TO COMPEL\n"));
        assert!(with.contains("counter(page).display(\"1\")"), "{with}");
        assert!(with.contains("#line(length: 100%"), "{with}");
        assert!(with.contains("size: 10pt)[MOTION TO COMPEL]"), "{with}");
        let without = chrome(Variant::NumberedRailTrial, &paper("Body.\n"));
        assert!(without.contains("#line(length: 100%") && !without.contains("size: 10pt"));
        assert!(
            !without.contains("#let snap"),
            "no caption, no caption layout"
        );
    }

    /// A title carrying Typst sigils prints verbatim in the footer.
    #[test]
    fn a_footer_title_escapes_typst_markup() {
        let out = chrome(Variant::NumberedRailTrial, &paper("# A & B [Nev.] #1 $5\n"));
        assert!(out.contains("A & B \\[Nev.\\] \\#1 \\$5"), "{out}");
    }

    /// Counsel is padded to seven grid lines on a railed page so the court's
    /// title lands on line 8; an unrailed page has no such floor. Each
    /// snapped block is shorter by the gap that follows it, so the body
    /// after it stays on the grid.
    #[test]
    fn the_caption_pads_counsel_to_seven_grid_lines_less_the_block_gap() {
        let caption = "```caption\ncounsel: Pat\ncourt: COURT\nparties: A\ncase: No. 1\n```\n";
        let railed = chrome(Variant::NumberedRailTrial, &paper(caption));
        assert!(railed.contains("#snap(min: 7)"), "{railed}");
        assert!(railed.contains("lines * 24pt - 9.5pt"), "{railed}");
        assert!(railed.contains("#snap(min: 1)"), "{railed}");
        let plain = chrome(Variant::NoRailTrial, &paper(caption));
        assert!(plain.contains("#snap(min: 0)") && plain.contains("lines * 24pt - 0pt"));
    }

    /// Caption fields escape Typst sigils and keep every line.
    #[test]
    fn caption_lines_are_escaped_and_joined_with_line_breaks() {
        let caption = "```caption\ncounsel: A & B #1\ncounsel: Second\n```\n";
        let out = chrome(Variant::NumberedRailTrial, &paper(caption));
        assert!(out.contains("A & B \\#1 \\\nSecond"), "{out}");
    }

    /// Headings are the calibration's one type size, centred when they are
    /// the paper's title, with the paragraph gap above and below.
    #[test]
    fn headings_take_the_one_type_size_and_the_paragraph_gap() {
        let src = preamble(Variant::NumberedRailTrial);
        assert!(
            src.contains("#show heading: set text(size: 14.5pt"),
            "{src}"
        );
        assert!(
            src.contains("#show heading: set block(above: 9.5pt, below: 9.5pt)"),
            "{src}"
        );
        assert!(src.contains("#set block(spacing: 9.5pt)"), "{src}");
        assert!(src.contains("#show heading.where(level: 1): set align(center)"));
    }

    #[test]
    fn the_caption_style_follows_the_variant_then_the_jurisdiction() {
        use word::matter::CaptionStyle;
        assert_eq!(
            Variant::WashingtonSuperior.caption_style("CA"),
            CaptionStyle::Washington
        );
        assert_eq!(
            Variant::NumberedRailTrial.caption_style(" CA "),
            CaptionStyle::California
        );
        assert_eq!(
            Variant::NumberedRailTrial.caption_style("NV"),
            CaptionStyle::Nevada
        );
        assert_eq!(
            Variant::NoRailTrial.caption_style("AZ"),
            CaptionStyle::Trial
        );
    }

    #[test]
    fn a_bottom_center_page_number_is_centered_under_the_office_footer() {
        use word::paper::PageNumberPosition;
        let office = ["Sample Firm".to_string()];
        let centered = super::office_footer(
            Some("Motion"),
            &office,
            PageNumberPosition::BottomCenter,
            false,
        );
        assert!(centered.contains("align(center, text(size:"), "{centered}");
        assert!(!centered.contains("Page "), "{centered}");
        let left = super::office_footer(Some("Motion"), &office, PageNumberPosition::Left, false);
        assert!(left.contains("Page "), "{left}");
    }

    /// Unrailed paper keeps no lines for counsel a caption does not name.
    #[test]
    fn an_unrailed_caption_without_counsel_opens_on_the_court() {
        let caption = word::paper::Caption {
            court: vec!["EXAMPLE COURT".into()],
            ..word::paper::Caption::default()
        };
        let plain = super::caption_typst(Variant::NoRailTrial, &caption, false);
        assert!(plain.contains("#strong[EXAMPLE COURT]") && !plain.contains("#snap(min:"));
        let railed = super::caption_typst(Variant::NumberedRailTrial, &caption, false);
        assert!(railed.contains("#snap(min: 7)"), "{railed}");
    }

    /// Roman front matter restarts the count, so the total on page 1 adds it.
    #[test]
    fn the_total_page_count_adds_the_roman_front_pages() {
        let caption = word::paper::Caption {
            page_count: true,
            california: true,
            counsel: vec!["EXAMPLE COUNSEL".into()],
            ..word::paper::Caption::default()
        };
        let front = "query(<navigator-pleading-body-start>)";
        for (variant, counsel) in [
            (
                Variant::NumberedRailTrial,
                "#wrap-counsel((\"EXAMPLE COUNSEL\",))",
            ),
            (
                Variant::NoRailTrial,
                "#wrap-counsel((\"EXAMPLE COUNSEL\",))",
            ),
            (Variant::WashoeDistrict, "#washoe-caption-slot(5)"),
        ] {
            let total = |roman| super::caption_typst(variant, &caption, roman);
            assert!(total(true).contains("Total pages:") && total(true).contains(front));
            assert!(total(false).contains("Total pages:") && !total(false).contains(front));
            assert!(total(false).contains(counsel), "{variant:?}");
        }
    }
}
