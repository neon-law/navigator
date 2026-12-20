//! *Tansy v. Tansy*: the divorce sample matter, from the January 2025
//! complaint through decree and into post-decree motion practice over the
//! orders that divide the husband's retirement plans, now set for an
//! evidentiary hearing on the pension's Qualified Domestic Relations Order.
//!
//! The docket is the case history the Daybridge sample repository's Drafts
//! (one per motion, opposition, and reply the client filed) sit beside.
//!
//! **Everything here is invented.** No person, plan, court paper, or date
//! names a real matter; the Authorities are real law.

use uuid::Uuid;

use super::{Ahead, CaseFixture, Entry, LitAuthority};
use crate::application_store::ApplicationStore;
use crate::cases::{Device, EntryKind};
use crate::projects::Project;

const PLAINTIFF: &str = "Plaintiff Juniper Tansy";
const DEFENDANT: &str = "Defendant Hollis Tansy";
const COURT: Option<&str> = None;

const fn entry(
    on: &'static str,
    kind: EntryKind,
    title: &'static str,
    party: Option<&'static str>,
) -> Entry {
    Entry {
        on,
        kind,
        title,
        party,
    }
}

const fn ours(on: &'static str, kind: EntryKind, title: &'static str) -> Entry {
    entry(on, kind, title, Some(PLAINTIFF))
}

const fn theirs(on: &'static str, kind: EntryKind, title: &'static str) -> Entry {
    entry(on, kind, title, Some(DEFENDANT))
}

const fn court(on: &'static str, kind: EntryKind, title: &'static str) -> Entry {
    entry(on, kind, title, COURT)
}

/// The case history, 6 January 2025 to 25 November 2026, in date order.
pub(super) const DOCKET: &[Entry] = &[
    // Pleadings and temporary orders.
    ours("2025-01-06", EntryKind::Event, "Engagement letter signed with Daybridge Divorce"),
    ours("2025-01-14", EntryKind::Pleading, "Complaint for Divorce (with minor children)"),
    court("2025-01-14", EntryKind::Other, "Summons and Joint Preliminary Injunction issued"),
    ours("2025-01-22", EntryKind::Notice, "Affidavit of service: summons, complaint, and Joint Preliminary Injunction served on Hollis Tansy"),
    ours("2025-01-28", EntryKind::Motion, "Motion for Temporary Custody, Child Support, Spousal Support, Exclusive Possession of the Marital Residence, and Attorney's Fees"),
    ours("2025-01-28", EntryKind::Other, "General Financial Disclosure Form"),
    theirs("2025-02-11", EntryKind::Pleading, "Answer and Counterclaim for Divorce"),
    theirs("2025-02-14", EntryKind::Opposition, "Opposition to Motion for Temporary Orders and Countermotion for Joint Physical Custody and Sale of the Marital Residence"),
    theirs("2025-02-14", EntryKind::Other, "General Financial Disclosure Form"),
    ours("2025-02-24", EntryKind::Reply, "Reply in Support of Motion for Temporary Orders and Opposition to Countermotion"),
    ours("2025-03-04", EntryKind::Pleading, "Reply to Counterclaim"),
    court("2025-03-06", EntryKind::Hearing, "Hearing on the motion for temporary orders and the countermotion"),
    court("2025-03-20", EntryKind::Order, "Order After Hearing: temporary joint legal custody, primary physical custody to Plaintiff, temporary child and spousal support, exclusive possession to Plaintiff; countermotion to sell the residence denied; fees deferred"),
    ours("2025-03-24", EntryKind::Notice, "Notice of Entry of Order After Hearing of March 6, 2025"),
    court("2025-04-08", EntryKind::Hearing, "Case management conference; custody referred to the Family Mediation Center"),
    court("2025-04-10", EntryKind::Order, "Case Management Order: discovery closes December 31, 2025; trial set on the March 2026 stack"),
    // Discovery, and the first motion to compel.
    ours("2025-04-22", EntryKind::Event, "NRCP 16.2 initial disclosures served"),
    ours("2025-04-29", EntryKind::DiscoveryRequest, "Plaintiff's First Requests for Production served"),
    ours("2025-04-29", EntryKind::DiscoveryRequest, "Plaintiff's First Set of Interrogatories served"),
    theirs("2025-05-13", EntryKind::Event, "NRCP 16.2 initial disclosures served, without any retirement plan statement"),
    theirs("2025-06-02", EntryKind::DiscoveryResponse, "Responses and objections to Plaintiff's First Requests for Production"),
    theirs("2025-06-02", EntryKind::DiscoveryResponse, "Answers to Plaintiff's First Set of Interrogatories"),
    court("2025-06-10", EntryKind::Event, "Counsel confer in good faith on the deficient responses; no agreement"),
    ours("2025-06-19", EntryKind::Motion, "Motion to Compel Discovery Responses and for Attorney's Fees under NRCP 37"),
    theirs("2025-07-03", EntryKind::Opposition, "Opposition to Motion to Compel"),
    ours("2025-07-10", EntryKind::Reply, "Reply in Support of Motion to Compel"),
    court("2025-07-17", EntryKind::Hearing, "Hearing on the motion to compel"),
    court("2025-07-29", EntryKind::Order, "Order Granting Motion to Compel in Part: retirement plan statements from June 2009 forward due in 14 days; $2,250 in fees to Plaintiff"),
    // Interim fees, the 401(k) loan, and contempt.
    ours("2025-08-07", EntryKind::Motion, "Motion for Interim Attorney's Fees and Costs"),
    theirs("2025-08-12", EntryKind::DiscoveryResponse, "Supplemental production: 401(k) statements show a $38,000 plan loan taken February 3, 2025"),
    theirs("2025-08-21", EntryKind::Opposition, "Opposition to Motion for Interim Fees and Countermotion to Reduce Temporary Spousal Support"),
    ours("2025-08-28", EntryKind::Motion, "Motion for an Order to Show Cause: the $38,000 401(k) loan taken in violation of the Joint Preliminary Injunction, and unpaid temporary support"),
    ours("2025-09-02", EntryKind::Reply, "Reply in Support of Interim Fees and Opposition to Countermotion"),
    court("2025-09-04", EntryKind::Order, "Order to Show Cause issued, returnable October 14, 2025"),
    court("2025-09-11", EntryKind::Hearing, "Hearing on interim fees and the countermotion"),
    court("2025-09-25", EntryKind::Order, "Order awarding $15,000 in interim fees; countermotion to reduce temporary spousal support denied"),
    theirs("2025-10-02", EntryKind::Opposition, "Response to Order to Show Cause"),
    court("2025-10-14", EntryKind::Hearing, "Order to Show Cause hearing; Hollis Tansy testifies about the loan"),
    court("2025-10-28", EntryKind::Order, "Order Finding Defendant in Contempt: the $38,000 loan and its interest charged against his share of the 401(k); $6,300 in support arrears due in 30 days; $3,500 in fees"),
    // Valuation, custody, and the run-up to trial.
    entry("2025-11-06", EntryKind::Stipulation, "Stipulation and Order Appointing a Joint Actuary to value the Driftwood Freight Lines Retirement Plan benefit", None),
    court("2025-11-18", EntryKind::Event, "Mediation at the Family Mediation Center: parenting agreement reached"),
    entry("2025-12-04", EntryKind::Stipulation, "Stipulated Parenting Agreement and Order: joint legal custody, primary physical custody to Plaintiff", None),
    ours("2025-12-16", EntryKind::ExpertDisclosure, "Expert disclosure: the joint actuary's report on the pension's community share"),
    theirs("2025-12-30", EntryKind::ExpertDisclosure, "Rebuttal expert disclosure of a second actuary, served after the December 23 rebuttal deadline"),
    ours("2026-01-08", EntryKind::Motion, "Motion in Limine to Exclude Defendant's Untimely Rebuttal Actuary"),
    theirs("2026-01-22", EntryKind::Opposition, "Opposition to Motion in Limine"),
    ours("2026-01-29", EntryKind::Reply, "Reply in Support of Motion in Limine"),
    theirs("2026-02-05", EntryKind::Motion, "Motion to Continue Trial"),
    court("2026-02-10", EntryKind::Order, "Order Granting Motion in Limine in Part: the rebuttal actuary may critique the joint report but may not offer a new valuation"),
    ours("2026-02-12", EntryKind::Opposition, "Opposition to Motion to Continue Trial"),
    court("2026-02-19", EntryKind::Order, "Order Denying Motion to Continue Trial"),
    ours("2026-02-26", EntryKind::Other, "Pretrial memorandum"),
    theirs("2026-02-26", EntryKind::Other, "Pretrial memorandum"),
    court("2026-03-10", EntryKind::Trial, "Trial, day one"),
    court("2026-03-11", EntryKind::Trial, "Trial, day two; matter submitted"),
    // Decree.
    court("2026-04-21", EntryKind::Order, "Findings of Fact, Conclusions of Law, and Decree of Divorce: 401(k) divided equally as of the decree with the $38,000 loan charged to Defendant and segregated gains and losses; pension divided by the time rule with a pre-retirement survivor annuity to Plaintiff; jurisdiction reserved to enter QDROs; spousal support for 48 months"),
    ours("2026-04-23", EntryKind::Notice, "Notice of Entry of Decree of Divorce"),
    theirs("2026-05-07", EntryKind::Motion, "Motion to Alter or Amend the Decree under NRCP 59(e): gains and losses, and the survivor annuity"),
    ours("2026-05-21", EntryKind::Opposition, "Opposition to Motion to Alter or Amend"),
    theirs("2026-05-28", EntryKind::Reply, "Reply in Support of Motion to Alter or Amend"),
    court("2026-06-11", EntryKind::Order, "Order Denying Motion to Alter or Amend, decided on the papers"),
    ours("2026-06-16", EntryKind::Notice, "Notice of Entry of Order Denying Motion to Alter or Amend"),
    // The QDROs.
    ours("2026-06-23", EntryKind::Event, "Draft QDROs submitted to both plan administrators for pre-approval"),
    court("2026-07-16", EntryKind::Event, "Time to appeal runs with no notice of appeal filed"),
    court("2026-07-21", EntryKind::Event, "The 401(k) plan administrator pre-approves the draft QDRO"),
    court("2026-07-28", EntryKind::Event, "The pension plan administrator rejects the draft QDRO: the survivor annuity must be designated a qualified pre-retirement survivor annuity, and the time-rule fraction needs a fixed numerator"),
    theirs("2026-08-11", EntryKind::Event, "Defendant's counsel declines to approve the revised QDROs as to form"),
    ours("2026-08-20", EntryKind::Motion, "Motion to Enter Qualified Domestic Relations Orders, to Enforce the Decree, and for Attorney's Fees"),
    theirs("2026-09-03", EntryKind::Opposition, "Opposition and Countermotion under NRCP 60(b) to Set Aside the Survivor-Annuity Provision"),
    ours("2026-09-14", EntryKind::Reply, "Reply in Support of Motion to Enter QDROs and Opposition to Countermotion"),
    court("2026-09-24", EntryKind::Hearing, "Hearing on the motion to enter QDROs and the countermotion"),
    court("2026-10-06", EntryKind::Order, "Order After Hearing: 401(k) QDRO to be entered; countermotion denied; evidentiary hearing on the pension QDRO set for December 15, 2026; updated plan statements due October 20"),
    court("2026-10-06", EntryKind::Order, "Qualified Domestic Relations Order: Driftwood Freight Lines 401(k) Savings Plan"),
    ours("2026-10-13", EntryKind::Subpoena, "Subpoena duces tecum to the Driftwood Freight Lines Retirement Plan administrator: plan document, benefit worksheets, and credited service"),
    ours("2026-10-27", EntryKind::Motion, "Motion on Order Shortening Time to Compel Updated Plan Statements and for Sanctions"),
    theirs("2026-11-03", EntryKind::Opposition, "Opposition to Motion to Compel Updated Plan Statements"),
    court("2026-11-05", EntryKind::Hearing, "Hearing on the motion to compel updated plan statements"),
    court("2026-11-10", EntryKind::Order, "Order Granting Motion to Compel: statements due in 7 days; $1,750 in fees; an adverse inference reserved for the hearing"),
    court("2026-11-12", EntryKind::DiscoveryResponse, "The pension plan administrator answers the subpoena with the plan document and benefit worksheets"),
    theirs("2026-11-17", EntryKind::DiscoveryResponse, "Updated plan statements produced"),
    ours("2026-11-24", EntryKind::Other, "Pre-hearing memorandum on the pension QDRO and the gains-and-losses computation"),
    ours("2026-11-25", EntryKind::Notice, "Witness and exhibit list for the evidentiary hearing"),
];

const fn ahead(
    due_at: &'static str,
    calendar_role: &'static str,
    category: &'static str,
    client_lead_days: i64,
    key: &'static str,
    authority: &'static str,
) -> Ahead {
    Ahead {
        due_at,
        authority_kind: "court_order",
        authority,
        calendar_role,
        category,
        client_lead_days,
        key,
    }
}

/// What is still ahead on 1 December 2026, all set by the October 6 order.
pub(super) const DEADLINES: &[Ahead] = &[
    ahead(
        "2026-12-04T17:00:00-08:00",
        "firm",
        "court",
        3,
        "exhibit-exchange",
        "Hearing exhibits exchanged with opposing counsel",
    ),
    ahead(
        "2026-12-08T17:00:00-08:00",
        "opponent",
        "court",
        3,
        "defense-memorandum",
        "Defendant's pre-hearing memorandum due",
    ),
    ahead(
        "2026-12-10T17:00:00-08:00",
        "firm",
        "discovery",
        3,
        "actuary-update",
        "Joint actuary's updated time-rule computation and segregated gains and losses due",
    ),
    ahead(
        "2026-12-15T09:00:00-08:00",
        "hearing",
        "hearing",
        14,
        "qdro-hearing",
        "Evidentiary hearing on the pension Qualified Domestic Relations Order, Department T",
    ),
    ahead(
        "2026-12-29T17:00:00-08:00",
        "firm",
        "court",
        7,
        "proposed-qdro",
        "Proposed findings and pension QDRO due, 14 days after the hearing",
    ),
];

/// Every paper the client filed, as an accepted E-Filing Transaction.
pub(super) const FILINGS: &[(&str, &str, &str)] = &[
    (
        "sample-divorce-complaint",
        "2025-01-14",
        "Complaint for Divorce",
    ),
    (
        "sample-divorce-temporary-orders",
        "2025-01-28",
        "Motion for temporary orders",
    ),
    (
        "sample-divorce-temporary-orders-reply",
        "2025-02-24",
        "Reply and opposition to countermotion",
    ),
    (
        "sample-divorce-reply-to-counterclaim",
        "2025-03-04",
        "Reply to counterclaim",
    ),
    (
        "sample-divorce-compel",
        "2025-06-19",
        "Motion to compel discovery responses",
    ),
    (
        "sample-divorce-compel-reply",
        "2025-07-10",
        "Reply on the motion to compel",
    ),
    (
        "sample-divorce-interim-fees",
        "2025-08-07",
        "Motion for interim attorney's fees",
    ),
    (
        "sample-divorce-order-to-show-cause",
        "2025-08-28",
        "Motion for an order to show cause",
    ),
    (
        "sample-divorce-interim-fees-reply",
        "2025-09-02",
        "Reply on interim fees",
    ),
    ("sample-divorce-limine", "2026-01-08", "Motion in limine"),
    (
        "sample-divorce-limine-reply",
        "2026-01-29",
        "Reply on the motion in limine",
    ),
    (
        "sample-divorce-continuance-opposition",
        "2026-02-12",
        "Opposition to motion to continue trial",
    ),
    (
        "sample-divorce-pretrial-memorandum",
        "2026-02-26",
        "Pretrial memorandum",
    ),
    (
        "sample-divorce-amend-opposition",
        "2026-05-21",
        "Opposition to motion to alter or amend",
    ),
    (
        "sample-divorce-enter-qdros",
        "2026-08-20",
        "Motion to enter QDROs",
    ),
    (
        "sample-divorce-enter-qdros-reply",
        "2026-09-14",
        "Reply and opposition to NRCP 60(b) countermotion",
    ),
    (
        "sample-divorce-compel-statements",
        "2026-10-27",
        "Motion to compel updated plan statements",
    ),
    (
        "sample-divorce-prehearing-memorandum",
        "2026-11-24",
        "Pre-hearing memorandum",
    ),
    (
        "sample-divorce-witness-exhibit-list",
        "2026-11-25",
        "Witness and exhibit list",
    ),
];

/// The law the motions rely on. Each quote was checked against the source.
pub(super) const AUTHORITIES: &[LitAuthority] = &[
    LitAuthority { cite: "Gemma v. Gemma, 105 Nev. 458, 778 P.2d 429 (1989)", year: "1989", position: "ours", quote: "When a district court determines the community interests in a defined benefit pension plan, the 'time rule' should be used to make the calculation and the court should so state in the divorce decree.", application: "The decree applies the time rule, and the pension QDRO must state it as a fraction with a fixed numerator: months of credited service from the June 2009 marriage to the January 2025 filing, over total credited service at retirement. The plan administrator's July 28 rejection is a drafting problem, not a reason to revisit the formula.", url: "https://app.midpage.ai/document/gemma-v-gemma-1298442" },
    LitAuthority { cite: "Fondi v. Fondi, 106 Nev. 856, 802 P.2d 1264 (1990)", year: "1990", position: "ours", quote: "Janice may begin to collect her benefits at the time Michael becomes eligible for full retirement benefits; she need not wait until Michael actually retires.", application: "Juniper's share should be payable at Hollis's earliest full-retirement eligibility, not only when he chooses to stop working. The pension QDRO's commencement paragraph has to say so.", url: "https://app.midpage.ai/document/fondi-v-fondi-1351305" },
    LitAuthority { cite: "Kilgore v. Kilgore, 449 P.3d 843 (Nev. 2019)", year: "2019", position: "adverse", quote: "We therefore hold that while Gemma permits a district court to order pension payments at first eligibility, it does not mandate such an order.", application: "Hollis's best answer to the commencement argument. The decree already orders payment at first eligibility, and the time to argue discretion was before the decree, which is now final.", url: "https://app.midpage.ai/document/kilgore-vs-kilgore--b5f1340f-6793-488e-a4f3-624646906501" },
    LitAuthority { cite: "Henson v. Henson, 130 Nev. 814, 334 P.3d 933 (2014)", year: "2014", position: "ours", quote: "We hold that, unless specifically set forth in the divorce decree, an allocation of a community property interest in the employee spouse's pension plan does not also entitle the nonemployee spouse to survivor benefits.", application: "This is why the decree names the pre-retirement survivor annuity expressly, and why Hollis's countermotion fails. Henson is a public-pension case, so cite it for the decree's wording; for what the ERISA plan must accept, rely on the statute.", url: "https://www.courtlistener.com/opinion/2751976/henson-v-henson/" },
    LitAuthority { cite: "29 U.S.C. § 1056(d)(3)", year: "in force", position: "ours", quote: "(C) A domestic relations order meets the requirements of this subparagraph only if such order clearly specifies— (i) the name and the last known mailing address (if any) of the participant and the name and mailing address of each alternate payee covered by the order, (ii) the amount or percentage of the participant's benefits to be paid by the plan to each such alternate payee, or the manner in which such amount or percentage is to be determined", application: "The checklist both QDROs are drafted against. The pension administrator rejected the first draft under clause (ii): the manner of computing the amount was not fixed. The revised draft states the numerator in months.", url: "https://app.midpage.ai/laws/uscode/t29/ch18/schI/stB/pt2/s1056-cfe861" },
    LitAuthority { cite: "Kramer v. Kramer, 96 Nev. 759, 616 P.2d 395 (1980)", year: "1980", position: "ours", quote: "Absent specific authorization for continuing jurisdiction over property rights, NRCP 60(b) governs motions to modify property rights established by divorce decrees.", application: "The decree reserves jurisdiction only to enter QDROs that carry out its division, not to redivide. Hollis's countermotion to strike the survivor annuity is a modification and has to meet NRCP 60(b).", url: "https://app.midpage.ai/document/kramer-v-kramer-8044550" },
    LitAuthority { cite: "Doan v. Wilkerson, 327 P.3d 498 (Nev. 2014)", year: "2014", position: "ours", quote: "we conclude that an ex-spouse who did not timely pursue a motion for relief from a divorce decree is not entitled to partition absent exceptional circumstances justifying equitable relief.", application: "The survivor annuity was litigated at trial and decided in the decree. Nothing about it is an exceptional circumstance, and Hollis already lost the same point under NRCP 59(e).", url: "https://www.courtlistener.com/opinion/2752009/doan-v-wilkerson/" },
    LitAuthority { cite: "Lofgren v. Lofgren, 112 Nev. 1282, 926 P.2d 296 (1996)", year: "1996", position: "ours", quote: "if community property is lost, expended or destroyed through the intentional misconduct of one spouse, the court may consider such misconduct as a compelling reason for making an unequal disposition of community property and may appropriately augment the other spouse's share of the remaining community property.", application: "Supports charging the $38,000 loan taken in violation of the Joint Preliminary Injunction to Hollis alone. The 401(k) QDRO carries this out by computing Juniper's half before the loan offset.", url: "https://app.midpage.ai/document/lofgren-v-lofgren-1160515" },
    LitAuthority { cite: "Kogod v. Cioffi-Kogod, 439 P.3d 397 (Nev. 2019)", year: "2019", position: "ours", quote: "Dissipation, or waste, can provide a compelling reason for the unequal disposition of community property.", application: "The current statement of the dissipation rule. A plan loan taken after the injunction and never disclosed is the clear case. Kogod's limit on ordinary overspending does not reach it.", url: "https://app.midpage.ai/document/kogod-v-cioffi-kogod-6535970" },
    LitAuthority { cite: "Nev. Rev. Stat. § 125.150", year: "in force", position: "ours", quote: "(b) Shall, to the extent practicable, make an equal disposition of the community property of the parties, … except that the court may make an unequal disposition of the community property in such proportions as it deems just if the court finds a compelling reason to do so and sets forth in writing the reasons for making the unequal disposition", application: "Equal division is the baseline. The written finding of compelling reason is the contempt order's loan finding, carried into the decree.", url: "https://app.midpage.ai/laws/nv-nrs/t11/ch125/s125_150-3b5742" },
    LitAuthority { cite: "Nev. Rev. Stat. § 125.040", year: "in force", position: "ours", quote: "1. In any suit for divorce the court may, in its discretion, upon application by either party and notice to the other party, require either party to pay moneys necessary to assist the other party in accomplishing one or more of the following: (a) To provide temporary maintenance for the other party; (b) To provide temporary support for children of the parties; or (c) To enable the other party to carry on or defend such suit.", application: "The authority for the January 2025 temporary-orders motion and the August 2025 interim fees motion.", url: "https://app.midpage.ai/laws/nv-nrs/t11/ch125/s125_040-f32b2f" },
    LitAuthority { cite: "Sargeant v. Sargeant, 88 Nev. 223, 495 P.2d 618 (1972)", year: "1972", position: "ours", quote: "The wife must be afforded her day in court without destroying her financial position. This would imply that she should be able to meet her adversary in the courtroom on an equal basis.", application: "Interim fees level the field when one spouse controls the income and the retirement accounts. Read with Miller v. Wilfong, which requires the Brunzell factors and the income disparity in a family-court fee award.", url: "https://app.midpage.ai/document/sargeant-v-sargeant-1121315" },
    LitAuthority { cite: "Brunzell v. Golden Gate Nat'l Bank, 85 Nev. 345, 455 P.2d 31 (1969)", year: "1969", position: "ours", quote: "(1) the qualities of the advocate: his ability, his training, education, experience, professional standing and skill; (2) the character of the work to be done: its difficulty, its intricacy, its importance, time and skill required, … (3) the work actually performed by the lawyer: the skill, time and attention given to the work; (4) the result: whether the attorney was successful and what benefits were derived.", application: "Every fee request in this matter is supported by a declaration addressing each of the four factors.", url: "https://app.midpage.ai/document/brunzell-v-golden-gate-national-2619580" },
    LitAuthority { cite: "Nev. Rev. Stat. § 22.010", year: "in force", position: "ours", quote: "3. Disobedience or resistance to any lawful writ, order, rule or process issued by the court or judge at chambers.", application: "The Joint Preliminary Injunction is a lawful order. Taking a plan loan against it, and then withholding temporary support, is disobedience of it.", url: "https://app.midpage.ai/laws/nv-nrs/t2/ch22/s22_010-207d33" },
    LitAuthority { cite: "Bluestein v. Bluestein, 131 Nev. 106, 345 P.3d 1044 (2015)", year: "2015", position: "neutral", quote: "When modifying a joint custody agreement, the court must consider whether such modification is in the child's best interest.", application: "Custody is settled by the December 2025 stipulated parenting agreement. Keep this on hand for any later motion to modify it; it is not before the court at the QDRO hearing.", url: "https://app.midpage.ai/document/bluestein-vs-bluestein-child-custody--29fc8f40-e033-497a-a24d-8c55617c2f7a" },
];

const TANSY: CaseFixture = CaseFixture {
    caption: "Tansy v. Tansy",
    forum: "District Court, Family Division, Clark County, Nevada",
    docket_number: "D-25-701846-D",
    judge: "Hon. Ottoline B. Marsh",
    posture: "Plaintiff",
    docket: DOCKET,
    deadlines: DEADLINES,
    filings: FILINGS,
    adverse: "Hollis Tansy",
    authorities: AUTHORITIES,
};

/// One item of a served set: what was asked, and what came back.
type Item = (&'static str, Option<&'static str>, Option<&'static str>);

/// Plaintiff's First Requests for Production, with the June 2 responses.
const PRODUCTION: &[Item] = &[
    (
        "All statements for the Driftwood Freight Lines 401(k) Savings Plan from June 20, 2009, to the present.",
        Some("Subject to the objection, Defendant will produce statements from January 2023 forward."),
        Some("Overbroad and unduly burdensome: statements before 2023 are not proportional to the needs of the case."),
    ),
    (
        "All documents concerning any loan, withdrawal, or distribution from any retirement plan in which You participate, from January 1, 2024, to the present.",
        Some("None."),
        None,
    ),
    (
        "The plan document, the summary plan description, and Your most recent benefit statement for the Driftwood Freight Lines Retirement Plan.",
        Some("Defendant does not have the plan document or the summary plan description. He will produce his 2024 annual benefit statement."),
        None,
    ),
    (
        "Your W-2 forms and federal income tax returns, with every schedule, for 2021 through 2024.",
        Some("Defendant will produce them."),
        None,
    ),
    (
        "Your pay stubs from January 1, 2025, to the present.",
        Some("Defendant will produce them."),
        None,
    ),
    (
        "All statements for any bank, brokerage, or digital-asset account held in Your name, alone or with another, from January 1, 2023, to the present.",
        Some("Subject to the objection, Defendant will produce the joint checking account statements."),
        Some("Harassing as to a digital-asset account holding less than $200."),
    ),
    (
        "All documents reflecting Your hire date, credited service, and any break in service with Driftwood Freight Lines, Inc.",
        Some("Defendant has none. Plaintiff may ask the employer."),
        Some("Seeks documents in the possession of a third party."),
    ),
    (
        "All communications between You and any person other than Your counsel concerning the division of Your retirement benefits.",
        None,
        Some("Overbroad, and seeks communications protected by the attorney-client privilege."),
    ),
];

/// Plaintiff's First Set of Interrogatories, with the June 2 answers.
const INTERROGATORIES: &[Item] = &[
    (
        "State the date You were hired by Driftwood Freight Lines, Inc., and the date You began participating in each retirement plan it sponsors.",
        Some("I was hired in March 2007. I joined the 401(k) right away and the pension after a year, I think in 2008."),
        None,
    ),
    (
        "Identify every loan, hardship withdrawal, or distribution taken from any retirement plan in which You participate since January 1, 2024, stating the date, amount, and use of the proceeds.",
        Some("None."),
        None,
    ),
    (
        "State Your gross monthly income from all sources for each month from January 2024 to the present.",
        Some("My base pay is $8,450 a month. Overtime and the year-end bonus vary."),
        None,
    ),
    (
        "Identify each account holding community funds and its balance on January 14, 2025.",
        Some("Joint checking, about $4,100. My 401(k), about $212,000. A digital-asset account under $200."),
        None,
    ),
    (
        "State each fact on which You base the contention, in Your counterclaim, that the marital residence must be sold.",
        Some("Neither of us can carry the mortgage on one income, and selling is the only way to divide the equity."),
        None,
    ),
    (
        "Describe the custodial schedule You propose and each fact supporting it.",
        Some("Week on, week off, exchanged at school on Fridays. I have been at every school event and coach R.T.'s soccer team."),
        None,
    ),
    (
        "Identify each person You expect to call as a witness at trial and the subject of each person's testimony.",
        None,
        Some("Premature: Defendant will disclose trial witnesses when the Case Management Order requires."),
    ),
    (
        "State the date, amount, and recipient of each payment of temporary child or spousal support You have made since March 20, 2025.",
        Some("I have paid what I could. My bank statements will show the payments."),
        None,
    ),
];

/// Write *Tansy v. Tansy*'s Case, docket, discovery, Deadlines, filings,
/// adverse party, and Authorities.
pub(super) async fn seed(
    application_store: &ApplicationStore,
    project: &Project,
    jurisdiction_id: Uuid,
) -> anyhow::Result<()> {
    if let Some((case_id, served)) = super::open_docket(application_store, project, &TANSY).await? {
        serve(
            application_store,
            case_id,
            served.first().copied(),
            Device::RequestsForProduction,
            "2025-04-29",
            PRODUCTION,
        )
        .await?;
        serve(
            application_store,
            case_id,
            served.get(1).copied(),
            Device::Interrogatories,
            "2025-04-29",
            INTERROGATORIES,
        )
        .await?;
    }
    super::case_rows(application_store, project, jurisdiction_id, &TANSY).await?;
    Ok(())
}

/// Serve one of Plaintiff's first sets on Defendant and record his responses.
async fn serve(
    application_store: &ApplicationStore,
    case_id: Uuid,
    docket_entry_id: Option<Uuid>,
    device: Device,
    served_on: &str,
    items: &[Item],
) -> anyhow::Result<()> {
    let set = crate::cases::serve_discovery(
        application_store,
        &crate::cases::NewDiscoveryRequest {
            case_id,
            docket_entry_id,
            device,
            set_number: 1,
            propounding_party: PLAINTIFF,
            responding_party: DEFENDANT,
            served_on: Some(served_on),
            responses_due_on: Some("2025-06-02"),
        },
    )
    .await?;
    for (index, (asked, answer, objections)) in items.iter().enumerate() {
        let item =
            crate::cases::add_item(application_store, set.id, i32::try_from(index + 1)?, asked)
                .await?;
        if answer.is_some() || objections.is_some() {
            crate::cases::answer_item(
                application_store,
                item.id,
                answer.unwrap_or_default(),
                *objections,
            )
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{ahead, court, ours, theirs, DEFENDANT, PLAINTIFF};
    use crate::cases::EntryKind;

    /// Each docket helper names the filing party: the client's papers the plaintiff, the other side's the
    /// defendant, the court's none. Every deadline ahead rests on a court order.
    #[test]
    fn the_docket_helpers_attribute_each_paper_to_its_filer() {
        let filed = |entry: super::Entry| (entry.on, entry.title, entry.party);
        assert_eq!(
            filed(ours("2026-01-02", EntryKind::Motion, "Motion")),
            ("2026-01-02", "Motion", Some(PLAINTIFF))
        );
        assert_eq!(
            filed(theirs("2026-01-03", EntryKind::Opposition, "Opposition")),
            ("2026-01-03", "Opposition", Some(DEFENDANT))
        );
        assert_eq!(
            filed(court("2026-01-04", EntryKind::Order, "Order")).2,
            None
        );
        let deadline = ahead(
            "2026-12-04T17:00:00-08:00",
            "firm",
            "court",
            3,
            "key",
            "Order",
        );
        assert_eq!(
            (
                deadline.authority_kind,
                deadline.client_lead_days,
                deadline.key
            ),
            ("court_order", 3, "key")
        );
    }
}
