//! A synthetic California pleading's whole paper, proven through the
//! renderer: the first-page counsel block, court title, and caption; the
//! page number and paper-title footer on every page; and request/response
//! groups that stay whole (LAW-106).
//!
//! Every name, date, and case number here is synthetic. Positions come
//! from the rendered PDF — `pdf::locate` for text, the page's own `Tf`
//! operators for type size — not from the Typst the renderer was handed.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use lopdf::Document;
use pdf::pleading::Variant;
use pdf::{Letterhead, OutputFormat};

const PAGE_H: f64 = 792.0;
const PAGE_W: f64 = 612.0;
const TITLE: &str = "RESPONSES TO REQUESTS FOR ADMISSION, SET ONE";

fn california() -> Variant {
    Variant::NumberedRailTrial
}

fn caption(counsel: &[&str]) -> String {
    let counsel = counsel.iter().fold(String::new(), |mut out, line| {
        let _ = writeln!(out, "counsel: {line}");
        out
    });
    format!(
        "```caption\n{counsel}court: SUPERIOR COURT OF THE STATE OF CALIFORNIA\n\
         court: COUNTY OF SAMPLE\n\
         parties: SAMPLE PLAINTIFF,\nparties: Plaintiff,\nparties: v.\n\
         parties: EXAMPLE DEFENDANT,\nparties: Defendant.\n\
         case: Case No. 00CV000000\ncase: Dept. 12\ncase: Judge: Hon. Sample Jurist\n```\n\n"
    )
}

const SEVEN_COUNSEL: [&str; 7] = [
    "Pat Sample (SBN 000000)",
    "SAMPLE LAW GROUP",
    "100 Example Boulevard",
    "Sampleton, California 90000",
    "Telephone: (000) 555-0100",
    "Email: pat@example.invalid",
    "Attorneys for Plaintiff",
];

/// A pleading with a caption, a title, and `pairs` request/response
/// groups, each wrapped to stay whole, then a kept verification.
fn pleading(counsel: &[&str], pairs: usize) -> String {
    let mut body = caption(counsel);
    let _ = write!(body, "# {TITLE}\n\n## 1. Responses\n\n");
    for n in 1..=pairs {
        let _ = write!(
            body,
            "<!-- keep -->\n\nREQUEST NO. {n}:\n\nAdmit that synthetic fact {n} is true.\n\n\
             RESPONSE NO. {n}:\n\nDenied. Synthetic denial number {n}, stated at some length so \
             the group is more than a single line of the page.\n\n<!-- /keep -->\n\n"
        );
    }
    body.push_str(
        "## 2. Verification\n\n<!-- keep -->\n\nI declare under penalty of perjury that the \
         foregoing is true.\n\nExecuted on 1 July 2026.\n\nDeclarant.\n\n<!-- /keep -->\n",
    );
    body
}

fn render(body: &str) -> Vec<u8> {
    pdf::render_document(
        body,
        OutputFormat::Pleading(california()),
        &Letterhead::default(),
    )
    .expect("the pleading renders")
}

#[test]
fn california_pleading_only_indents_the_first_line_of_body_paragraphs() {
    for title in ["MOTION", "DECLARATION", "COMPLAINT"] {
        let mut source = caption(&SEVEN_COUNSEL);
        let closing_fence = source.rfind("```").unwrap();
        source.insert_str(closing_fence, "california: true\n");
        writeln!(source, "# {title}\n\n## Allegations\n").unwrap();
        writeln!(
            source,
            "Opening words {} Wrap tail.\n",
            "sentence ".repeat(12)
        )
        .unwrap();
        source.push_str("Second paragraph.\n\n1. List item.\n\n> Quoted line.\n");
        let bytes = render(&source);
        let start = left(&bytes, "Opening words", 1);
        assert!((start - 144.0).abs() < 1.0, "{title}: {start}");
        let first_line = top(&bytes, "Opening words", 1);
        assert!((1..=12).any(|occurrence| {
            top(&bytes, "sentence", occurrence) > first_line + 12.0
                && (left(&bytes, "sentence", occurrence) - 108.0).abs() < 1.0
        }));
        assert!((left(&bytes, "Second paragraph", 1) - start).abs() < 1.0);
        assert!((left(&bytes, "Allegations", 1) - 108.0).abs() < 1.0);
        assert!(left(&bytes, "List item", 1) < start);
    }
}

#[test]
fn a_california_caption_continues_on_the_next_numbered_page() {
    let mut source = caption(&SEVEN_COUNSEL);
    let closing_fence = source.rfind("```").unwrap();
    let mut parties = String::new();
    for n in 1..=46 {
        writeln!(parties, "parties: RESPONDENT{n:02},").unwrap();
    }
    source.insert_str(closing_fence, &format!("california: true\n{parties}"));
    source.push_str("# COMPLAINT\n\nThe pleading body begins here.\n");

    let bytes = render(&source);
    let page = |quote: &str| pdf::locate(&bytes, quote, 1).unwrap().rects[0].page_index;
    assert_eq!(page("RESPONDENT01"), page("SUPERIOR COURT"));
    assert!(page("RESPONDENT46") > page("RESPONDENT01"));
    for n in 1..=46 {
        assert!(page(&format!("RESPONDENT{n:02}")) <= page("The pleading body"));
    }
    let lines = (top(&bytes, "The pleading body", 1) - top(&bytes, "Pat Sample", 1)) / 24.0;
    assert!(
        (lines - lines.round()).abs() < 0.03,
        "body restarts on the rail: {lines}"
    );
}

#[test]
fn a_brief_keeps_footnotes_and_builds_its_tables_from_the_body() {
    let mut source = caption(&SEVEN_COUNSEL);
    source.push_str(concat!(
        "# MOTION\n\n<!-- table-of-contents -->\n\n<!-- table-of-authorities -->\n\n",
        "<!-- pagebreak -->\n\n## 1. Synthetic argument\n\n",
        "The motion rests on [Example Court Rule](https://example.com/rule \"authority\")[^note].\n\n",
        "It cites the [Example Court Rule](https://example.com/rule \"authority\") again[^note].\n\n",
        "[^note]: Unique footnote text and **emphasis**.\n",
    ));
    let bytes = render(&source);
    let page = |quote, ordinal| pdf::locate(&bytes, quote, ordinal).unwrap().rects[0].page_index;
    assert!(page("Synthetic argument", 1) < page("Synthetic argument", 2));
    assert!(page("Example Court Rule", 1) < page("Example Court Rule", 2));
    assert_eq!(
        page("Unique footnote text", 1),
        page("Synthetic argument", 2)
    );
    assert!(pdf::locate(&bytes, "Unique footnote text", 2).is_err());
}

#[test]
fn a_brief_can_number_front_matter_and_restart_the_body() {
    let bytes = render(concat!(
        "```caption\npage_number_position: left\nroman_front_matter: true\n```\n\n",
        "# Motion\n\n<!-- table-of-contents -->\n\n<!-- table-of-authorities -->\n\n",
        "<!-- pagebreak -->\n\n## Argument\n\nSubstantive example body.\n",
    ));
    let location = |text| pdf::locate(&bytes, text, 1).unwrap().rects[0];
    let front = location("Page i");
    let body = location("Page 1 of 1");
    assert_eq!(front.page_index + 1, body.page_index);
    assert_eq!(
        location("Substantive example body").page_index,
        body.page_index
    );
    assert!((body.rect.x * PAGE_W - 108.0).abs() < 1.0);
}

/// Top edge of a located quote, in points from the page top.
fn top(bytes: &[u8], quote: &str, ordinal: usize) -> f64 {
    let located = pdf::locate(bytes, quote, ordinal).expect("locate");
    located.rects[0].rect.y * PAGE_H
}

fn left(bytes: &[u8], quote: &str, ordinal: usize) -> f64 {
    let located = pdf::locate(bytes, quote, ordinal).expect("locate");
    located.rects[0].rect.x * PAGE_W
}

/// Every `Tf` size a page sets, as hundredths of a point.
fn font_sizes(doc: &Document, page: lopdf::ObjectId) -> BTreeSet<u32> {
    let content = doc.get_page_content(page);
    let text = String::from_utf8_lossy(&content);
    let mut sizes = BTreeSet::new();
    let words: Vec<&str> = text.split_whitespace().collect();
    for window in words.windows(2) {
        if window[1].ends_with("Tf") {
            if let Ok(size) = window[0].parse::<f64>() {
                // A page's font sizes are small positive numbers.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                sizes.insert((size * 100.0).round() as u32);
            }
        }
    }
    sizes
}

#[test]
fn a_washoe_family_pleading_uses_the_courts_caption_rail() {
    let court = [
        "IN THE FAMILY DIVISION",
        "OF THE SECOND JUDICIAL DISTRICT COURT OF THE STATE OF NEVADA",
        "IN AND FOR THE COUNTY OF WASHOE",
    ];
    let source = pleading(&SEVEN_COUNSEL, 8)
        .replace("```caption\n", "```caption\ncounsel: 2350\n")
        .replace(
            "court: SUPERIOR COURT OF THE STATE OF CALIFORNIA\ncourt: COUNTY OF SAMPLE",
            &court.map(|line| format!("court: {line}")).join("\n"),
        );
    let court = court.map(str::to_string);
    let variant = pdf::pleading::variant_for("NV", &court);
    assert_eq!(variant, Variant::WashoeDistrict);
    let bytes = pdf::render_document(
        &source,
        OutputFormat::Pleading(variant),
        &Letterhead::default(),
    )
    .expect("the Washoe pleading renders");
    for (text, line) in [
        ("IN THE FAMILY DIVISION", 6.0),
        ("SAMPLE PLAINTIFF", 9.0),
        ("Case No. 00CV000000", 11.0),
        ("Dept. 12", 12.0),
    ] {
        let y = top(&bytes, text, 1);
        let line_top = 72.0 + (line - 1.0) * 24.0;
        assert!(
            (line_top - 1.0..line_top + 24.0).contains(&y),
            "{text}: {y}"
        );
    }
    assert!(left(&bytes, "Case No. 00CV000000", 1) > PAGE_W / 2.0);
    let document = Document::load_mem(&bytes).unwrap();
    let sizes = font_sizes(&document, document.get_pages()[&1]);
    assert!(sizes.contains(&1200));
    assert!(!sizes.contains(&1450));
    let body_pitch =
        top(&bytes, "Admit that synthetic fact 1 is true.", 1) - top(&bytes, "REQUEST NO. 1:", 1);
    assert!((body_pitch - 24.0).abs() < 0.75);
    let page = |quote| pdf::locate(&bytes, quote, 1).unwrap().rects[0].page_index;
    assert_eq!(page("Executed on 1 July 2026."), page("Declarant."));
}

/// CRC 2.111(1)–(3): the attorney block starts on line 1, 1in down; the
/// clerk's space to its right stays clear through line 7; the court's title
/// sits on line 8, at or below 3⅓in from the top of the page.
#[test]
fn the_first_page_puts_counsel_on_line_one_and_the_court_title_on_line_eight() {
    let bytes = render(&pleading(&SEVEN_COUNSEL, 3));

    let counsel_top = top(&bytes, "Pat Sample", 1);
    assert!(
        (72.0..96.0).contains(&counsel_top),
        "counsel starts {counsel_top}pt down, expected within line 1 (72–96pt)"
    );

    let court_top = top(&bytes, "SUPERIOR COURT OF THE STATE", 1);
    assert!(
        (240.0 - 1.0..264.0).contains(&court_top),
        "the court's title starts {court_top}pt down, expected line 8 (240–264pt), at or \
         below 3⅓in (240pt)"
    );

    // The right of the counsel block is the clerk's: nothing but the
    // counsel column's own text sits right of its 58% column through line 7.
    let widest = SEVEN_COUNSEL
        .iter()
        .map(|line| {
            let hit = pdf::locate(&bytes, line, 1).expect("locate counsel line");
            let rect = hit.rects[0].rect;
            (rect.x + rect.width) * PAGE_W
        })
        .fold(0.0_f64, f64::max);
    assert!(
        widest <= 108.0 + 0.58 * 432.0 + 1.0,
        "a counsel line reaches {widest}pt, into the clerk's space"
    );
}

/// The caption is one two-column block — parties left, case right — that
/// appears once, however many pages follow. A data table would repeat its
/// header row on every page it broke across.
#[test]
fn the_caption_is_two_columns_and_never_repeats() {
    let bytes = render(&pleading(&SEVEN_COUNSEL, 24));
    assert!(
        pdf::page_count(&bytes).expect("pages") >= 3,
        "need a long pleading"
    );
    assert_eq!(
        pdf::occurrence_count(&bytes, "Case No. 00CV000000").expect("count"),
        1
    );
    assert_eq!(
        pdf::occurrence_count(&bytes, "SAMPLE PLAINTIFF").expect("count"),
        1
    );

    let party_x = left(&bytes, "SAMPLE PLAINTIFF", 1);
    let case_x = left(&bytes, "Case No. 00CV000000", 1);
    assert!(
        party_x < 120.0,
        "parties start at the left margin: {party_x}"
    );
    assert!(
        case_x > 108.0 + 432.0 / 2.0,
        "the case fields sit in the right column: {case_x}"
    );
    assert!(
        (top(&bytes, "SAMPLE PLAINTIFF", 1) - top(&bytes, "Case No. 00CV000000", 1)).abs() < 1.0,
        "both columns start on the same line"
    );
}

/// A caption's cells wrap long party names without clipping them, and the
/// body that follows still starts on a numbered line.
#[test]
fn a_long_party_name_wraps_and_the_body_stays_on_the_rail() {
    let long = "A SYNTHETIC HOLDING COMPANY OF NORTHERN CALIFORNIA AND SOUTHERN OREGON, A LIMITED \
                LIABILITY COMPANY, AND DOES 1 THROUGH 50, INCLUSIVE,";
    let body = pleading(&SEVEN_COUNSEL, 3).replace("SAMPLE PLAINTIFF,", long);
    let bytes = render(&body);
    // The whole name reaches the page (it is searchable text).
    assert_eq!(
        pdf::occurrence_count(&bytes, "INCLUSIVE").expect("count"),
        1
    );
    // Every body line is a whole number of 24pt grid lines from line 1,
    // wherever the caption's height ended: compare two lines of the
    // same face against the counsel block's first line.
    let line_one = top(&bytes, "Pat Sample", 1);
    for quote in ["REQUEST NO. 1:", "RESPONSE NO. 1:", "REQUEST NO. 3:"] {
        let steps = (top(&bytes, quote, 1) - line_one) / 24.0;
        eprintln!(
            "DEBUG {quote}: line_one={line_one} top={} page={}",
            top(&bytes, quote, 1),
            pdf::locate(&bytes, quote, 1).unwrap().rects[0].page_index
        );
        // A line on page two or later restarts the frame, so the
        // distance is whole lines either way.
        assert!(
            (steps - steps.round()).abs() < 0.03,
            "`{quote}` sits {steps} grid lines below line 1, off the rail"
        );
    }
}

/// CRC 2.109 and 2.110: on every page, an Arabic page number at the
/// bottom, a printed rule below it, and the paper's title below the rule
/// at 10pt or larger. All sit in the bottom margin, clear of the frame.
#[test]
fn every_page_carries_a_page_number_and_a_title_footer_below_the_frame() {
    let bytes = render(&pleading(&SEVEN_COUNSEL, 24));
    let pages = pdf::page_count(&bytes).expect("pages");
    assert!(pages >= 3);

    let title_hits = pdf::occurrence_count(&bytes, TITLE).expect("count");
    let mut footer_pages = BTreeSet::new();
    for ordinal in 1..=title_hits {
        let hit = pdf::locate(&bytes, TITLE, ordinal).expect("locate title");
        let rect = hit.rects[0];
        let y = rect.rect.y * PAGE_H;
        if y > 744.0 {
            footer_pages.insert(rect.page_index);
            assert!(
                y + rect.rect.height * PAGE_H < PAGE_H - 6.0,
                "the footer title runs off the page bottom"
            );
        }
    }
    assert_eq!(
        footer_pages,
        (0..pages).collect::<BTreeSet<_>>(),
        "every page carries the paper-title footer"
    );

    // Type sizes: the body is at least 12pt (CRC 2.104), the footer title
    // at least 10pt (CRC 2.110), and nothing on any page is below 10pt.
    let doc = Document::load_mem(&bytes).expect("load");
    for (number, page) in doc.get_pages() {
        let sizes = font_sizes(&doc, page);
        assert!(
            sizes.iter().all(|s| *s >= 1000),
            "page {number} sets text below 10pt: {sizes:?}"
        );
        assert!(
            sizes.contains(&1000),
            "page {number} has no 10pt footer title"
        );
        assert!(
            sizes.contains(&1450),
            "page {number} has no 14.5pt body: {sizes:?}"
        );
    }
}

/// Every pair stays on one page when it fits on one: a request is never
/// stranded from its response across a page break.
#[test]
fn a_request_stays_with_its_response() {
    let bytes = render(&pleading(&SEVEN_COUNSEL, 30));
    for n in 1..=30 {
        let request = pdf::locate(&bytes, &format!("REQUEST NO. {n}:"), 1).expect("request");
        let response = pdf::locate(&bytes, &format!("RESPONSE NO. {n}:"), 1).expect("response");
        assert_eq!(
            request.rects[0].page_index, response.rects[0].page_index,
            "request {n} was separated from its response"
        );
    }
    // The verification stays whole with its date and signature line.
    let first = pdf::locate(&bytes, "I declare under penalty", 1).expect("declaration");
    let last = pdf::locate(&bytes, "Declarant.", 1).expect("signature");
    assert_eq!(first.rects[0].page_index, last.rects[0].page_index);
}

/// A group taller than a page is not clipped and does not strand blank
/// pages: every line of it reaches the PDF, and the page count stays
/// close to the text's own length.
#[test]
fn an_oversized_group_flows_across_pages_without_clipping() {
    let mut body = caption(&SEVEN_COUNSEL);
    let _ = write!(body, "# {TITLE}\n\n## 1. Responses\n\n<!-- keep -->\n\n");
    for n in 1..=90 {
        let _ = write!(body, "Oversized line number {n}.\n\n");
    }
    body.push_str("<!-- /keep -->\n");
    let bytes = render(&body);
    for n in [1, 45, 90] {
        assert_eq!(
            pdf::occurrence_count(&bytes, &format!("Oversized line number {n}.")).expect("count"),
            1,
            "line {n} was clipped"
        );
    }
    let pages = pdf::page_count(&bytes).expect("pages");
    // 90 double-spaced paragraphs at 28 lines a page is a little over
    // three pages after a caption; a stranded block would add more.
    assert!(
        (4..=5).contains(&pages),
        "an oversized group took {pages} pages"
    );
}

/// A title too long for one footer line is abbreviated rather than
/// wrapping into the text column.
#[test]
fn a_long_title_is_abbreviated_in_the_footer_and_stays_in_the_margin() {
    let long = "DEFENDANT OPPOSITION TO PLAINTIFF MOTION FOR LEAVE TO FILE A SECOND AMENDED \
                COMPLAINT AND REQUEST FOR JUDICIAL NOTICE AND DECLARATION OF COUNSEL IN SUPPORT";
    let body = pleading(&SEVEN_COUNSEL, 2).replace(TITLE, long);
    let bytes = render(&body);
    let hit = pdf::locate(&bytes, "DEFENDANT OPPOSITION", 2).expect("the abbreviated footer title");
    let rect = hit.rects[0].rect;
    assert!(
        rect.y * PAGE_H > 744.0,
        "the footer title sits in the bottom margin"
    );
    assert!(
        (rect.x + rect.width) * PAGE_W <= PAGE_W - 36.0 + 1.0,
        "the footer title stays inside the right margin"
    );
    // One line: its height is a single 10pt line, not two.
    assert!(rect.height * PAGE_H < 14.0);
}

/// Left margin of at least 1in and right of at least 0.5in, on every page.
#[test]
fn text_stays_inside_the_pleading_margins() {
    let bytes = render(&pleading(&SEVEN_COUNSEL, 24));
    for n in [1, 12, 24] {
        let hit = pdf::locate(&bytes, &format!("Denied. Synthetic denial number {n}"), 1)
            .expect("locate response");
        for rect in &hit.rects {
            let left = rect.rect.x * PAGE_W;
            let right = (rect.rect.x + rect.rect.width) * PAGE_W;
            assert!(left >= 72.0, "text starts {left}pt from the left edge");
            assert!(
                right <= PAGE_W - 36.0 + 0.5,
                "text ends {right}pt, inside 0.5in of the edge"
            );
        }
    }
}

/// LAW-327: Washington superior-court paper under GR 14. Letter size; the
/// first page keeps at least 3in clear at the top (here, seven blank rail
/// lines); every page keeps at least 1in at the bottom and both sides; 28
/// numbered lines; the footer carries the title, "Page N of M", and
/// counsel's office; and a clerk's page-count rule prints the total at the
/// top left of page 1.
#[test]
fn washington_paper_keeps_gr_14_margins_and_carries_counsel_in_the_footer() {
    let variant = Variant::WashingtonSuperior;
    let mut body = String::from(
        "```caption\ncourt: SUPERIOR COURT OF WASHINGTON, COUNTY OF SAMPLE\n\
         parties: In re the Marriage of:\nparties: Petitioner:\nparties: PAT ONE\n\
         parties: And Respondent:\nparties: SAM TWO\n\
         case: No. __________\ncase: NOTICE OF APPEARANCE\n\
         footer: NOTICE OF APPEARANCE\n\
         office: SAMPLE LAW\noffice: 1 Example Way, Sampleton, WA 99000\n\
         office: Tel. (000) 555-0100 · pat@example.invalid\npage_count: true\n```\n\n\
         # NOTICE OF APPEARANCE\n\n",
    );
    for n in 1..=40 {
        let _ = write!(
            body,
            "Synthetic paragraph {n}, stated at some length so the paper runs past one page.\n\n"
        );
    }
    let bytes = pdf::render_document(
        &body,
        OutputFormat::Pleading(variant),
        &Letterhead::default(),
    )
    .expect("the pleading renders");
    let pages = pdf::page_count(&bytes).expect("pages");
    assert!(pages >= 2, "need a second page");

    let court_top = top(&bytes, "SUPERIOR COURT OF WASHINGTON", 1);
    assert!(
        court_top >= 216.0,
        "the court's title starts {court_top}pt down, above GR 14's 3in first-page margin"
    );
    assert_eq!(
        pdf::occurrence_count(&bytes, &format!("Total pages: {pages}")).expect("count"),
        1,
        "the page count prints once, on page 1"
    );
    assert!(
        top(&bytes, "Total pages", 1) < 72.0,
        "the page count sits in the top margin"
    );
    assert_eq!(
        pdf::occurrence_count(&bytes, &format!("Page 1 of {pages}")).expect("count"),
        1
    );
    assert_eq!(
        pdf::occurrence_count(&bytes, "SAMPLE LAW").expect("count"),
        pages,
        "counsel's office prints in every page's footer"
    );
    assert_eq!(
        pdf::occurrence_count(&bytes, "In re the Marriage of:").expect("count"),
        1
    );

    // The body column ends at least 1in above the bottom edge and at least
    // 1in from the right edge; the footer lives in the bottom margin.
    for n in 1..=40 {
        let hit = pdf::locate(&bytes, &format!("Synthetic paragraph {n},"), 1).expect("locate");
        let rect = hit.rects[0].rect;
        assert!(
            (rect.y + rect.height) * PAGE_H <= PAGE_H - 72.0 + 0.5,
            "paragraph {n} runs into the bottom inch"
        );
        assert!(
            (rect.x + rect.width) * PAGE_W <= PAGE_W - 72.0 + 0.5,
            "paragraph {n} runs into the right inch"
        );
    }
    assert_eq!(variant.calibration().lines_per_page, 28);
}

#[test]
fn washington_district_court_keeps_counsel_below_the_first_page_margin() {
    let court = "DISTRICT COURT OF WASHINGTON";
    let variant = pdf::pleading::variant_for("WA", &[court.to_string()]);
    let mut source = caption(&SEVEN_COUNSEL).replace("SUPERIOR COURT OF THE STATE", court);
    source.push_str("# MOTION\n\nFirst page.\n\n<!-- pagebreak -->\n\nSecond page.\n");
    let bytes = pdf::render_document(
        &source,
        OutputFormat::Pleading(variant),
        &Letterhead::default(),
    )
    .expect("the pleading renders");
    assert!(variant.has_rail());
    assert!(top(&bytes, "Pat Sample", 1) >= 216.0);
    let next_top = top(&bytes, "Second page.", 1);
    assert!(
        (72.0..96.0).contains(&next_top),
        "second page starts at {next_top}pt"
    );
}

// --- LAW-327: Washington ---

fn washington() -> Variant {
    Variant::WashingtonSuperior
}

fn washington_render(body: &str) -> Vec<u8> {
    pdf::render_document(
        body,
        OutputFormat::Pleading(washington()),
        &Letterhead::default(),
    )
    .expect("the Washington pleading renders")
}

#[test]
fn a_washington_pattern_form_numbers_its_items_and_draws_its_check_boxes() {
    let bytes = washington_render(
        "# PARENTING PLAN\n\n## 1. Residential Schedule\n\n1. The child resides with the \
         custodial parent.\n2. The other parent has visitation.\n3. Holidays alternate.\n\n\
         \u{2610} Proposed by mother    \u{2610} Proposed by father\n",
    );

    for item in [
        "The child resides with the custodial parent.",
        "The other parent has visitation.",
        "Holidays alternate.",
        "Proposed by mother",
        "Proposed by father",
    ] {
        assert_eq!(
            pdf::occurrence_count(&bytes, item).expect("count"),
            1,
            "{item} reached the page"
        );
    }
    // The pattern form's paragraph numbers print before their items.
    for marker in ["1.", "2.", "3."] {
        assert!(
            pdf::occurrence_count(&bytes, marker).expect("count") >= 1,
            "the numbered item {marker} did not print"
        );
    }

    // Each check box is a stroked square path in the first page's
    // content stream, drawn at this primitive's 0.6pt stroke width — a
    // weight nothing else on an unrailed, caption-free page uses (the
    // footer rule strokes at 0.5pt). Two boxes, two stroke settings.
    let doc = Document::load_mem(&bytes).expect("load");
    let page = doc.get_pages().into_iter().next().expect("page").1;
    let raw = doc.get_page_content(page);
    let content = String::from_utf8_lossy(&raw);
    assert_eq!(
        content.matches("0.6 w").count(),
        2,
        "expected two drawn check boxes: {content}"
    );
}

/// LAW-738 in `notation pdf`: a synthetic case with a cross-complaint
/// prints the main action, a rule, then the cross-action, every line in
/// order and all of it — with the body's first line — on page 1.
#[test]
fn a_cross_complaint_caption_prints_both_blocks_in_order_on_page_one() {
    use word::matter::{compose, CaptionStyle, Counsel, CrossAction, Filing, Matter, Party};

    let party = |name: &str, role: &str| Party {
        name: name.into(),
        role: role.into(),
    };
    let matter = Matter {
        court: vec![
            "SUPERIOR COURT OF THE STATE OF CALIFORNIA".into(),
            "COUNTY OF SAMPLE".into(),
        ],
        case_number: "00CV000000".into(),
        judicial_officer: "Hon. Sample Jurist".into(),
        department: "12".into(),
        filed_on: "2026-02-02".into(),
        parties: vec![
            party("ALPHA SAMPLE", "Plaintiff"),
            party("BETA SAMPLE", "Plaintiff"),
            party("GAMMA CORP", "Defendant"),
            party("DELTA CORP", "Defendant"),
            party("EPSILON LLC", "Defendant"),
            party("ZETA SAMPLE", "Defendant"),
        ],
        fictitious: "DOES 1 through 20, inclusive".into(),
        cross_action: CrossAction {
            parties: vec![
                party("GAMMA CORP", "Cross-Complainant"),
                party("ALPHA SAMPLE", "Cross-Defendant"),
                party("BETA SAMPLE", "Cross-Defendant"),
                party("KAPPA SAMPLE", "Cross-Defendant"),
                party("THETA LLC", "Cross-Defendant"),
            ],
            fictitious: "ROES 1 through 20, inclusive".into(),
        },
        counsel: Counsel {
            name: "Pat Sample".into(),
            bar_jurisdiction: "California".into(),
            bar_number: "000000".into(),
            firm: "SAMPLE LAW GROUP".into(),
            address: vec![
                "100 Example Boulevard".into(),
                "Sampleton, California 90000".into(),
            ],
            telephone: "(000) 555-0100".into(),
            email: "pat@example.invalid".into(),
            appears_for: "Defendant and Cross-Complainant GAMMA CORP".into(),
            pro_per: false,
        },
        ..Matter::default()
    };
    let filing = Filing {
        caption_title: "ANSWER TO COMPLAINT".into(),
        footer_title: "ANSWER".into(),
        hearing_date: Some("2027-01-15".into()),
        ..Filing::default()
    };
    let caption = compose(&matter, &filing, CaptionStyle::California);
    let bytes = render(&format!(
        "{}# ANSWER\n\nThe answering body begins here.\n",
        caption.to_fence()
    ));
    let mut seen = std::collections::HashMap::new();
    let mut last = 0.0;
    for line in caption.parties.iter().chain(&caption.cross_parties) {
        let quote = line.as_str();
        let ordinal = seen.entry(quote.to_string()).or_insert(0);
        *ordinal += 1;
        let located = pdf::locate(&bytes, quote, *ordinal)
            .unwrap_or_else(|e| panic!("locate `{quote}` #{ordinal}: {e}"));
        let rect = located.rects[0];
        assert_eq!(rect.page_index, 0, "`{line}` is off page 1");
        let y = rect.rect.y * PAGE_H;
        assert!(y > last, "`{line}` prints out of order");
        last = y;
    }
    let body = pdf::locate(&bytes, "The answering body begins", 1).unwrap();
    assert_eq!(body.rects[0].page_index, 0);
}

/// A cross-complaint too long for page 1 still compiles and continues on
/// the next numbered page, its rule drawn between the two actions.
#[test]
fn a_long_cross_complaint_caption_continues_on_the_next_page() {
    let mut source = caption(&SEVEN_COUNSEL);
    let closing_fence = source.rfind("```").unwrap();
    let mut cross = String::from("california: true\ncross_parties: CROSSER,\ncross_parties: Cross-Complainant,\ncross_parties: v.\n");
    for n in 1..=40 {
        writeln!(cross, "cross_parties: ROE{n:02},").unwrap();
    }
    cross.push_str("cross_parties: Cross-Defendants.\n");
    source.insert_str(closing_fence, &cross);
    source.push_str("# ANSWER\n\nThe answering body begins here.\n");
    let bytes = render(&source);
    let page = |quote: &str| pdf::locate(&bytes, quote, 1).unwrap().rects[0].page_index;
    assert_eq!(page("CROSSER"), page("SAMPLE PLAINTIFF"));
    assert!(page("ROE40") > page("ROE01"));
    assert!(page("ROE40") <= page("The answering body"));
}
