//! The store rows each sample matter's declared [Matter
//! Pages](../../../docs/glossary/matter-page.md) read.
//!
//! The sample repositories declare their pages in `navigator.yaml` and
//! carry no Portal, so every fact a page shows is a row here: each court
//! matter's Case, Docket Entries, Deadlines, discovery sets, E-Filing
//! Transactions, adverse party, and Authorities — *Cruller v. Prine* here,
//! *Tansy v. Tansy* in [`divorce`] — and the estate matter's Authorities.
//!
//! Every write is idempotent: a re-seed finds the rows it wrote and leaves
//! them alone, so a boot never doubles a docket.
//!
//! When `navigator dev sample-project` has staged a repository's source
//! ([`crate::sample_project::STAGE_ENV`]), the same pass stores the
//! manifest's `pages:` and persists each Draft under `drafts/`, opening a
//! Notation on the matter's engagement and instruments, each pinned to its
//! Draft's commit and body digest.
//!
//! **Everything here is invented.** No person, court paper, or date names a
//! real matter.

use std::sync::Arc;

use anyhow::Context as _;
use chrono::NaiveDate;
use rules::citation::{AuthorityClass, Disposition};
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::cases::{Device, EntryKind};
use crate::projects::Project;

use super::{
    SAMPLE_DIVORCE_CODE, SAMPLE_ESTATE_CODE, SAMPLE_LITIGATION_CODE, SAMPLE_TRANSACTIONAL_CODE,
};

mod divorce;

/// One Docket Entry of a sample case, in date order.
struct Entry {
    on: &'static str,
    kind: EntryKind,
    title: &'static str,
    party: Option<&'static str>,
}

const PLAINTIFF: &str = "Plaintiff Dermot A. Cruller";
const DEFENDANT: &str = "Defendant Wendell Prine";

/// The docket, mirroring every filed entry of the sample's case timeline.
/// The court's date of each comes from the document or proceeding that
/// owns it; the dates still ahead are [`DEADLINES`].
const DOCKET: &[Entry] = &[
    Entry {
        on: "2026-02-06",
        kind: EntryKind::Pleading,
        title: "Complaint — trespass to land",
        party: Some(PLAINTIFF),
    },
    Entry {
        on: "2026-02-06",
        kind: EntryKind::Other,
        title: "Summons issued and served on Wendell Prine",
        party: None,
    },
    Entry {
        on: "2026-04-14",
        kind: EntryKind::Event,
        title: "The rest of the doughnut is eaten",
        party: Some(PLAINTIFF),
    },
    Entry {
        on: "2026-04-15",
        kind: EntryKind::Event,
        title: "Dermot learns of the soul term",
        party: Some(PLAINTIFF),
    },
    Entry {
        on: "2026-04-20",
        kind: EntryKind::Event,
        title: "Engagement letter signed with Neon Law",
        party: Some(PLAINTIFF),
    },
    Entry {
        on: "2026-05-02",
        kind: EntryKind::Event,
        title: "Notice of rescission served",
        party: Some(PLAINTIFF),
    },
    Entry {
        on: "2026-06-11",
        kind: EntryKind::Event,
        title: "Affidavit of Odile Cruller drafted",
        party: Some("Plaintiff witness Odile Cruller"),
    },
    Entry {
        on: "2026-06-25",
        kind: EntryKind::DiscoveryRequest,
        title: "Plaintiff's First Set of Interrogatories served",
        party: Some(PLAINTIFF),
    },
    Entry {
        on: "2026-07-27",
        kind: EntryKind::DiscoveryResponse,
        title: "Responses and objections to Plaintiff's First Set of Interrogatories",
        party: Some(DEFENDANT),
    },
    Entry {
        on: "2026-08-03",
        kind: EntryKind::Pleading,
        title: "Amended complaint adds Count II — rescission of the doughnut instrument",
        party: Some(PLAINTIFF),
    },
    Entry {
        on: "2026-08-10",
        kind: EntryKind::Pleading,
        title: "Answer to Count II and counterclaim",
        party: Some(DEFENDANT),
    },
    Entry {
        on: "2026-08-12",
        kind: EntryKind::Event,
        title: "Counsel meet and confer about the deficient responses",
        party: None,
    },
    Entry {
        on: "2026-08-14",
        kind: EntryKind::DiscoveryRequest,
        title: "Defendant's First Set of Interrogatories served",
        party: Some(DEFENDANT),
    },
    Entry {
        on: "2026-08-18",
        kind: EntryKind::Motion,
        title: "Motion for partial summary judgment on the limitations defense",
        party: Some(PLAINTIFF),
    },
    Entry {
        on: "2026-08-31",
        kind: EntryKind::Pleading,
        title: "Answer to counterclaim",
        party: Some(PLAINTIFF),
    },
];

/// A date still ahead on the sample's case timeline.
struct Ahead {
    due_at: &'static str,
    authority_kind: &'static str,
    authority: &'static str,
    calendar_role: &'static str,
    category: &'static str,
    client_lead_days: i64,
    key: &'static str,
}

const DEADLINES: &[Ahead] = &[
    Ahead {
        due_at: "2026-09-14T00:00:00-07:00",
        authority_kind: "court_rule",
        authority: "Answers to Defendant's First Set of Interrogatories due (NRCP 33(b)(2))",
        calendar_role: "firm",
        category: "discovery",
        client_lead_days: 7,
        key: "interrogatory-answers",
    },
    Ahead {
        due_at: "2026-09-22T00:00:00-07:00",
        authority_kind: "court_order",
        authority: "Hearing on the motion for partial summary judgment, Department XVII",
        calendar_role: "hearing",
        category: "hearing",
        client_lead_days: 7,
        key: "msj-hearing",
    },
    Ahead {
        due_at: "2026-10-06T00:00:00-07:00",
        authority_kind: "court_rule",
        authority: "Deposition of Dermot A. Cruller, noticed by the defense",
        calendar_role: "opponent",
        category: "discovery",
        client_lead_days: 14,
        key: "deposition",
    },
    Ahead {
        due_at: "2027-03-08T00:00:00-08:00",
        authority_kind: "court_order",
        authority: "Trial setting",
        calendar_role: "hearing",
        category: "hearing",
        client_lead_days: 30,
        key: "trial",
    },
];

/// The court papers the sample filed, as E-Filing Transactions.
const FILINGS: &[(&str, &str, &str)] = &[
    (
        "sample-litigation-amended-complaint",
        "2026-08-03",
        "Amended complaint (Count II)",
    ),
    (
        "sample-litigation-msj",
        "2026-08-18",
        "Motion for partial summary judgment",
    ),
    (
        "sample-litigation-answer-to-counterclaim",
        "2026-08-31",
        "Answer to counterclaim",
    ),
];

struct Interrogatory {
    number: i32,
    asked: &'static str,
    answer: Option<&'static str>,
    objections: Option<&'static str>,
}

struct LitAuthority {
    cite: &'static str,
    year: &'static str,
    /// The Authority Use's position: `ours`, `adverse`, or `neutral`.
    position: &'static str,
    quote: &'static str,
    application: &'static str,
    url: &'static str,
}

struct EstateAuthority {
    caption: &'static str,
    citation: &'static str,
    year: u16,
    court: &'static str,
    holding: &'static str,
}

const LITIGATION_AUTHORITIES: &[LitAuthority] = &[
    LitAuthority { cite: "Sharp Elecs. Corp. v. Deutsche Fin. Servs. Corp., 216 F.3d 388 (4th Cir. 2000)", year: "2000", position: "neutral", quote: "When an offeree, who has performed partly, continues performance requested by the offer after learning of the offer, it accepts the offer by completing the requested performance, even if it did not know of the offer when it first began to perform.", application: "The closest authority to the two bites, and it cuts both ways. Acceptance lands on completion — the second bite, not the first. But the rule it states is about an offeree who completes *after learning*, and Dermot completed before he learned anything. Cite it for the timing; distinguish it on knowledge.", url: "https://app.midpage.ai/document/sharp-electronics-corporation-v-deutsche-769164" },
    LitAuthority { cite: "Knight v. Seattle-First Nat’l Bank, 589 P.2d 1279 (Wash. Ct. App. 1979)", year: "1979", position: "ours", quote: "If an offer for a unilateral contract is made, and part of the consideration requested in the offer is given or tendered by the offeree in response thereto, the offeror is bound by a contract, the duty of immediate performance of which is conditional on the full consideration being given or tendered within the time stated in the offer, or, if no time is stated therein, within a reasonable time.", application: "The formation argument in one sentence. A first bite is the beginning of a performance, not its completion — so nothing closed on 1 April 2025. Note the sting in the tail: § 45 conditions the deal on full consideration within a *reasonable time*, and Prine will argue a year in a refrigerator is not one.", url: "https://app.midpage.ai/document/knight-v-seattle-first-national-1418102" },
    LitAuthority { cite: "D.R. Horton, Inc. v. Green, 120 Nev. 549, 96 P.3d 1159 (2004)", year: "2004", position: "ours", quote: "Generally, both procedural and substantive unconscionability must be present in order for a court to exercise its discretion to refuse to enforce a . . . clause as unconscionable. . . . A clause is procedurally unconscionable when a party lacks a meaningful opportunity to agree to the clause terms either because of unequal bargaining power, as in an adhesion contract, or because the clause and its effects are not readily ascertainable upon a review of the contract.", application: "The unconscionability ground in the rescission notice needs this rather than instinct. A term for one doughnut placed where the offeree cannot read it before accepting is a textbook case for the procedural half — not ascertainable on review — and the sliding scale means the one-sidedness that follows from trading a soul for a doughnut does the rest.", url: "https://www.courtlistener.com/opinion/2623589/dr-horton-inc-v-green/" },
    LitAuthority { cite: "Friendly Irishman, Inc. v. Ronnow, 330 P.2d 497 (Nev. 1958)", year: "1958", position: "ours", quote: "Since rescission is sought upon the ground of fraud, knowledge of the material facts constituting the fraud must appear if the payments are to be held to constitute waiver or election.", application: "The case the count is built on, and it is binding Nevada authority. The buyer kept paying for the car and still rescinded, because she did not yet know the car was used. Dermot kept eating and still rescinds, because he did not yet know about the soul.", url: "https://app.midpage.ai/document/friendly-irishman-inc-v-ronnow-1127259" },
    LitAuthority { cite: "Continental Ins. Co. v. Kingston, 114 P.3d 1158 (Utah Ct. App. 2005)", year: "2005", position: "adverse", quote: "if the party[ ]defrauded continues to receive benefits under the contract after he had become aware of the fraud, or if he otherwise conducts himself with respect to it as though it were a subsisting and binding engagement, he will be deemed to have affirmed the contract and waived his right to rescind", application: "The best statement of the defense — and it carries its own answer. Every formulation of the rule is conditioned on awareness. Prine has to put knowledge in Dermot’s hands before 14 April 2026, and on the pleaded facts he cannot.", url: "https://app.midpage.ai/document/continental-insurance-co-v-kingston-2590758" },
    LitAuthority { cite: "Nev. Rev. Stat. § 11.190(3)(d)", year: "in force", position: "ours", quote: "an action for relief on the ground of fraud or mistake, but the cause of action in such a case shall be deemed to accrue upon the discovery by the aggrieved party of the facts constituting the fraud or mistake.", application: "Disposes of the limitations defense outright. Measured from the first bite the claim is a year and four months old; measured from discovery, four months. Either way it is inside three years — the gap is a ratification problem wearing a limitations costume.", url: "https://app.midpage.ai/laws/nv-nrs/t2/ch11/s11_190-a4d843" },
];

const OUTBOUND_INTERROGATORIES: &[Interrogatory] = &[
    Interrogatory { number: 1, asked: "State verbatim each word You spoke to Cruller at the hedge between the Cruller and Prine properties on 1 April 2025.", answer: Some("I said hello, and I said the doughnut was neat. I offered it to him the way I would offer anybody a doughnut. After a year and some months I cannot swear to every other word, but nothing I said was about a soul, because I would not say that to a neighbor."), objections: None },
    Interrogatory { number: 2, asked: "State whether, at the time of the offer described in Paragraph 6 of the Amended Complaint, You appeared to Cruller in a horned aspect.", answer: Some("Subject to and without waiving that objection: no. I have never appeared to Cruller, or to anyone, in a horned aspect. I was wearing a sweater."), objections: Some("Vague and ambiguous: The phrase ") },
    Interrogatory { number: 3, asked: "Identify each term of the agreement alleged in the Amended Complaint that was not spoken aloud on 1 April 2025, including any writing borne by or contained within the doughnut.", answer: None, objections: Some("Calls for a legal conclusion: The interrogatory asks Defendant to characterize ; Overbroad: To the extent the interrogatory seeks every unspoken term of an agreement Defendant denies exists, it is not proportional to the needs of the case.") },
    Interrogatory { number: 4, asked: "State the date on which You first contended that the soul of Cruller had been conveyed to You, and identify each person to whom You stated that contention.", answer: Some("Subject to that objection, and excluding anything I discussed with my lawyer: 14 April 2026, in my own kitchen, to my wife Verity. I did not say it to Cruller, and I have not said it to anybody else."), objections: Some("Attorney–client privilege and work product: Defendant objects to the extent the interrogatory seeks the date or content of communications with counsel, or materials prepared in anticipation of litigation.") },
    Interrogatory { number: 5, asked: "Identify each person present at the hedge on 1 April 2025, and each person present when Cruller consumed the remainder of the doughnut on 14 April 2026.", answer: Some("On 1 April 2025: myself, Cruller, my wife Verity, and my boys Ambrose and Errol, who were in the yard. On 14 April 2026 I was not present and I do not know who was."), objections: None },
    Interrogatory { number: 6, asked: "Describe each communication between You and Cruller between 1 April 2025 and 14 April 2026 concerning the doughnut, the alleged agreement, or the soul of Cruller.", answer: Some("There were none. We talked over that hedge maybe forty times in the year — about the leaf blower, about a casserole, about his rain gutters twice. The doughnut never came up. I assumed he had eaten it."), objections: None },
    Interrogatory { number: 7, asked: "Identify each document in Your possession, custody, or control that reflects, refers to, or evidences the alleged agreement.", answer: Some("I do not have a contract. There is a box in the seaweedfs with papers from around then and anyone is welcome to look through it."), objections: Some("Answer by production of records: Pursuant to NRCP 33(d), Defendant will make available for inspection the contents of a box in his seaweedfs in which he retains correspondence, receipts, and church bulletins from the relevant period.") },
    Interrogatory { number: 8, asked: "State each fact upon which You base the contention that describing the doughnut as \"neat\" conveyed every term of the alleged agreement.", answer: None, objections: Some("Premature contention interrogatory: The interrogatory seeks Defendant’s contentions before the close of discovery and before any deposition has been taken. Defendant will respond at the time the court directs.") },
];

const INBOUND_INTERROGATORIES: &[&str] = &[
    "State each fact upon which You contend that consuming the remainder of the doughnut on 14 April 2026 did not affirm the agreement alleged in the Amended Complaint.",
    "State the date, time, and manner in which You first learned of the term alleged in Paragraph 8 of the Amended Complaint, and identify each person who communicated it to You.",
    "Itemize each element of damage You claim in this action, stating the amount claimed and the method by which each amount was computed.",
    "Identify each document in Your possession, custody, or control concerning the doughnut or the alleged agreement, including any notebook, diary, or journal.",
    "State whether You consumed any portion of the doughnut with knowledge that Prine expected anything in return, and if so, identify what You understood was expected.",
    "State each fact upon which You base the allegation that a writing was contained within the doughnut, and identify each person who observed that writing.",
    "Identify each person to whom You have stated that Your soul had been conveyed to Prine, and state what You said to each.",
    "State the substance of each communication between You and Neon Law concerning the alleged agreement, including the date of each communication and the advice given.",
];

const ESTATE_AUTHORITIES: &[EstateAuthority] = &[
    EstateAuthority { caption: "In re Estate of Borghi", citation: "167 Wash. 2d 480", year: 2009, court: "Supreme Court", holding: "Whether property is separate or community is fixed at acquisition, and an intestate death distributes it as it stands." },
    EstateAuthority { caption: "Olver v. Fowler", citation: "161 Wash. 2d 655", year: 2007, court: "Supreme Court", holding: "A committed intimate partner may take an equitable share of what the couple built, but never a spouse’s intestate share." },
    EstateAuthority { caption: "In re Estate of Little", citation: "106 Wash. 2d 269", year: 1986, court: "Supreme Court", holding: "RCW 11.04.035 limits half-blood kindred among collateral heirs only — the statute the residue would fall to here." },
    EstateAuthority { caption: "Gonzales v. Cowen", citation: "76 Wash. App. 277", year: 1994, court: "Court of Appeals", holding: "An intestate with no issue passes to surviving parents, and a parent may prove the relationship after the death." },
    EstateAuthority { caption: "Bentzen v. Demmons", citation: "68 Wash. App. 339", year: 1993, court: "Court of Appeals", holding: "A nephew took as sole heir by intestate succession, and an unmarried partner had to sue the estate for her share." },
    EstateAuthority { caption: "In re Binge's Estate", citation: "5 Wash. 2d 446", year: 1940, court: "Supreme Court", holding: "An intestate without issue: the widow’s community half, the separate residue, and the homestead award ahead of the heirs." },
    EstateAuthority { caption: "France v. Freeze", citation: "4 Wash. 2d 120", year: 1940, court: "Supreme Court", holding: "Title vests in the heirs at the moment of death, and a decree of distribution binds nobody who was not before the court." },
    EstateAuthority { caption: "In re Graley's Estate", citation: "183 Wash. 268", year: 1935, court: "Supreme Court", holding: "“Leaving no heirs” means none has appeared and claimed; the State carries the burden before an estate escheats." },
    EstateAuthority { caption: "In re Lyons' Estate", citation: "175 Wash. 115", year: 1933, court: "Supreme Court", holding: "Escheat follows the situs of the property, but the law of the decedent’s domicil distributes the personalty." },
    EstateAuthority { caption: "State ex rel. Cowley v. Superior Court", citation: "158 Wash. 546", year: 1930, court: "Supreme Court", holding: "“Next of kin” entitled to administer means those who would inherit — the right to administer follows the property." },
    EstateAuthority { caption: "In re Estate of Fields", citation: "141 Wash. 526", year: 1927, court: "Supreme Court", holding: "No issue, no parents, no surviving siblings: what nieces and nephews take by representation, and what they do not." },
];

/// The general reference shelf: real law that answers nothing the case
/// turns on.
const LIBRARY: LitAuthority = LitAuthority {
    cite: "State v. Morros, 104 Nev. 709, 766 P.2d 263 (1988)",
    year: "1988",
    position: "neutral",
    quote: "Accordingly, we conclude that no absolute diversion requirement precludes the \
            granting of an in situ water right to the water of Blue Lake.",
    application: "Nevada water law, not contract or rescission. A general reference, not an \
                  authority for this matter.",
    url: "https://www.courtlistener.com/opinion/1349617/state-v-morros/",
};

/// Write the rows `project`'s declared pages read, then, when a source is
/// staged for it, its pages and Drafts.
pub(super) async fn seed(
    application_store: &ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    project: &Project,
    lawyer_id: Uuid,
    jurisdiction_id: Uuid,
    get: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<()> {
    match project.code.as_str() {
        SAMPLE_LITIGATION_CODE => litigation(application_store, project, jurisdiction_id).await?,
        SAMPLE_ESTATE_CODE => estate(application_store, project).await?,
        SAMPLE_DIVORCE_CODE => divorce::seed(application_store, project, jurisdiction_id).await?,
        _ => {}
    }
    if let Some(root) = crate::sample_project::staged_source_dir(&project.code, get) {
        let source = crate::sample_project::read_staged_source(&root, &project.code)
            .with_context(|| format!("staged source for `{}`", project.code))?;
        staged(application_store, storage, project, lawyer_id, &source).await?;
    }
    Ok(())
}

/// A court matter's Case and the rows around it, as one value so each
/// sample case is data rather than another pass through the same writes.
struct CaseFixture {
    caption: &'static str,
    forum: &'static str,
    docket_number: &'static str,
    judge: &'static str,
    posture: &'static str,
    docket: &'static [Entry],
    deadlines: &'static [Ahead],
    /// The court papers the client filed, as `(transaction id, filed on, note)`.
    filings: &'static [(&'static str, &'static str, &'static str)],
    /// The person the client is adverse to.
    adverse: &'static str,
    authorities: &'static [LitAuthority],
}

const CRULLER: CaseFixture = CaseFixture {
    caption: "Cruller v. Prine",
    forum: "District Court, Clark County, Nevada",
    docket_number: "A-26-874219-C",
    judge: "Hon. Marisol T. Quell",
    posture: "Plaintiff",
    docket: DOCKET,
    deadlines: DEADLINES,
    filings: FILINGS,
    adverse: "Wendell Prine",
    authorities: LITIGATION_AUTHORITIES,
};

async fn litigation(
    application_store: &ApplicationStore,
    project: &Project,
    jurisdiction_id: Uuid,
) -> anyhow::Result<()> {
    if let Some((case_id, served)) = open_docket(application_store, project, &CRULLER).await? {
        discovery(application_store, case_id, &served).await?;
    }
    case_rows(application_store, project, jurisdiction_id, &CRULLER).await?;
    lit_authority(
        application_store,
        project,
        &LIBRARY,
        Disposition::ReviewedNotUsed,
    )
    .await
}

/// Open the fixture's Case and record its docket, once. Returns the Case
/// and the served discovery entries, in docket order, when this pass opened
/// it; `None` when an earlier pass already had.
async fn open_docket(
    application_store: &ApplicationStore,
    project: &Project,
    fixture: &CaseFixture,
) -> anyhow::Result<Option<(Uuid, Vec<Uuid>)>> {
    if !crate::cases::for_project(application_store, project.id)
        .await?
        .is_empty()
    {
        return Ok(None);
    }
    let case = crate::cases::open_case(
        application_store,
        &crate::cases::NewCase {
            project_id: project.id,
            caption: fixture.caption,
            forum: Some(fixture.forum),
            jurisdiction: Some("Nevada"),
            docket_number: Some(fixture.docket_number),
            judge: Some(fixture.judge),
            posture: fixture.posture,
        },
    )
    .await?;
    let mut served = Vec::new();
    // The court numbers only what is on its docket; the matter's own entries number E1, E2, ... beside them.
    let (mut filed, mut own) = (0, 0);
    for entry in fixture.docket {
        let number = if entry.kind.on_court_docket() {
            filed += 1;
            filed.to_string()
        } else {
            own += 1;
            format!("E{own}")
        };
        // A hearing or a trial day is scheduled, not filed or served.
        // The fixture calls each one at 9:00 a.m. Pacific, recorded in UTC.
        let scheduled = matches!(entry.kind, EntryKind::Hearing | EntryKind::Trial);
        let scheduled_on = if scheduled {
            Some(
                NaiveDate::parse_from_str(entry.on, "%Y-%m-%d")?
                    .and_hms_opt(17, 0, 0)
                    .context("9 a.m. Pacific")?
                    .and_utc(),
            )
        } else {
            None
        };
        let recorded = crate::cases::record_entry(
            application_store,
            &crate::cases::NewDocketEntry {
                case_id: case.id,
                entry_number: Some(&number),
                kind: entry.kind,
                title: entry.title,
                party: entry.party,
                filed_or_served_on: (!scheduled).then_some(entry.on),
                scheduled_on,
                supersedes: None,
                document_asset_id: None,
                notation_id: None,
            },
        )
        .await?;
        if entry.kind == EntryKind::DiscoveryRequest {
            served.push(recorded.id);
        }
    }
    Ok(Some((case.id, served)))
}

/// The fixture's Deadlines, E-Filing Transactions, adverse party, and relied-on
/// Authorities. Each write is idempotent on its own natural key.
async fn case_rows(
    application_store: &ApplicationStore,
    project: &Project,
    jurisdiction_id: Uuid,
    fixture: &CaseFixture,
) -> anyhow::Result<()> {
    for ahead in fixture.deadlines {
        // The fixture only adds a sample Deadline. Once it exists, a lawyer may move or retitle it on the calendar,
        // and the next boot must neither undo that nor stop on the court-date guard.
        let replay_key = format!("{}:{}", project.code, ahead.key);
        if crate::project_deadlines::find_replay(application_store, project.id, &replay_key)
            .await?
            .is_some()
        {
            continue;
        }
        crate::project_deadlines::create(
            application_store,
            &crate::project_deadlines::NewDeadline {
                project_id: project.id,
                title: None,
                description: None,
                hearing: None,
                effort_minutes: None,
                due_on: None,
                due_at: ahead.due_at.to_string(),
                authority_kind: ahead.authority_kind.to_string(),
                authority: ahead.authority.to_string(),
                source: "lawyer".to_string(),
                source_document_id: None,
                owner_person_id: None,
                calendar_role: ahead.calendar_role.to_string(),
                category: Some(ahead.category.to_string()),
                internal_lead_days: Some(ahead.client_lead_days + 7),
                client_lead_days: Some(ahead.client_lead_days),
                replay_key: Some(replay_key),
                filing: None,
            },
        )
        .await?;
    }
    for (transaction_id, filed_on, note) in fixture.filings {
        let filed_on = NaiveDate::parse_from_str(filed_on, "%Y-%m-%d")?.to_string();
        crate::efiling_transactions::record(
            application_store,
            &crate::efiling_transactions::EfilingReport {
                project_id: project.id,
                transaction_id: (*transaction_id).to_string(),
                status: crate::efiling_transactions::STATUS_ACCEPTED.to_string(),
                efsp: None,
                court: Some(fixture.forum.to_string()),
                case_number: Some(fixture.docket_number.to_string()),
                submitted_document_id: None,
                filed_on: Some(filed_on.clone()),
                accepted_on: Some(filed_on),
                conformed_document_id: None,
                needs_entered_order: None,
                note: Some((*note).to_string()),
                ..Default::default()
            },
        )
        .await?;
    }
    adverse_party(application_store, project, jurisdiction_id, fixture.adverse).await?;
    for authority in fixture.authorities {
        lit_authority(application_store, project, authority, Disposition::ReliedOn).await?;
    }
    Ok(())
}

/// The two interrogatory sets: ours with the defendant's responses, and
/// theirs with our answers still due.
async fn discovery(
    application_store: &ApplicationStore,
    case_id: Uuid,
    served: &[Uuid],
) -> anyhow::Result<()> {
    let outbound = crate::cases::serve_discovery(
        application_store,
        &crate::cases::NewDiscoveryRequest {
            case_id,
            docket_entry_id: served.first().copied(),
            device: Device::Interrogatories,
            set_number: 1,
            propounding_party: PLAINTIFF,
            responding_party: DEFENDANT,
            served_on: Some("2026-06-25"),
            responses_due_on: Some("2026-07-27"),
        },
    )
    .await?;
    for rog in OUTBOUND_INTERROGATORIES {
        let item =
            crate::cases::add_item(application_store, outbound.id, rog.number, rog.asked).await?;
        crate::cases::answer_item(
            application_store,
            item.id,
            rog.answer.unwrap_or_default(),
            rog.objections,
        )
        .await?;
    }
    let inbound = crate::cases::serve_discovery(
        application_store,
        &crate::cases::NewDiscoveryRequest {
            case_id,
            docket_entry_id: served.get(1).copied(),
            device: Device::Interrogatories,
            // A case numbers its interrogatory sets once across both sides,
            // so the defendant's first set is the case's second.
            set_number: 2,
            propounding_party: DEFENDANT,
            responding_party: PLAINTIFF,
            served_on: Some("2026-08-14"),
            responses_due_on: Some("2026-09-14"),
        },
    )
    .await?;
    for (index, asked) in INBOUND_INTERROGATORIES.iter().enumerate() {
        let number = i32::try_from(index + 1)?;
        crate::cases::add_item(application_store, inbound.id, number, asked).await?;
    }
    Ok(())
}

/// The party the client is adverse to: the edge the party roster and the
/// relationship graph read.
async fn adverse_party(
    application_store: &ApplicationStore,
    project: &Project,
    jurisdiction_id: Uuid,
    name: &str,
) -> anyhow::Result<()> {
    let human = crate::entity_types::find_by_name(application_store, "Human")
        .await?
        .context("seed: entity_type `Human` must be seeded first")?;
    let mut report = super::SeedReport::default();
    let adverse = super::ensure_dev_entity(
        application_store,
        &mut report,
        name,
        human.id,
        jurisdiction_id,
    )
    .await?;
    crate::project_references::reference(
        application_store,
        project.id,
        crate::project_references::Party::entity(adverse),
        crate::project_references::REASON_ADVERSE_PARTY,
    )
    .await?;
    Ok(())
}

/// Record one Authority, its use on the matter, and its verbatim quote.
async fn lit_authority(
    application_store: &ApplicationStore,
    project: &Project,
    authority: &LitAuthority,
    disposition: Disposition,
) -> anyhow::Result<()> {
    let class =
        if authority.cite.starts_with("Nev. Rev. Stat.") || authority.cite.contains("U.S.C.") {
            AuthorityClass::Statute
        } else {
            AuthorityClass::CaseLaw
        };
    let issued_on = authority.year.parse::<u16>().ok().map(|y| y.to_string());
    let row = crate::authorities::record(
        application_store,
        &crate::authorities::NewAuthority {
            class,
            citation: authority.cite,
            short_cite: None,
            title: authority.cite,
            publisher: None,
            issued_on: issued_on.as_deref(),
            canonical_url: Some(authority.url),
            checked_on: None,
            archived_asset_id: None,
        },
    )
    .await?;
    let authority_use = crate::authorities::cite_in_matter(
        application_store,
        project.id,
        row.id,
        authority.position,
        disposition,
        None,
    )
    .await?;
    if crate::authorities::citations_for_use(application_store, authority_use.id)
        .await?
        .is_empty()
    {
        crate::authorities::cite(
            application_store,
            &crate::authorities::NewCitation {
                authority_use_id: authority_use.id,
                quote: authority.quote,
                why: authority.application,
                source_pin: None,
                draft_pin: None,
            },
        )
        .await?;
    }
    Ok(())
}

/// The estate plan's research: the intestacy cases the plan exists to
/// avoid. No treatment has been verified, so each use is open for review.
async fn estate(application_store: &ApplicationStore, project: &Project) -> anyhow::Result<()> {
    for authority in ESTATE_AUTHORITIES {
        let citation = format!(
            "{}, {} ({})",
            authority.caption, authority.citation, authority.year
        );
        let publisher = format!("Washington {}", authority.court);
        let year = authority.year.to_string();
        let row = crate::authorities::record(
            application_store,
            &crate::authorities::NewAuthority {
                class: AuthorityClass::CaseLaw,
                citation: &citation,
                short_cite: Some(authority.caption),
                title: authority.caption,
                publisher: Some(&publisher),
                issued_on: Some(&year),
                canonical_url: None,
                checked_on: None,
                archived_asset_id: None,
            },
        )
        .await?;
        crate::authorities::cite_in_matter(
            application_store,
            project.id,
            row.id,
            "neutral",
            Disposition::OpenReview,
            Some(authority.holding),
        )
        .await?;
    }
    Ok(())
}

/// The Drafts each sample matter has opened a Notation on: its engagement,
/// and the instruments its former Portal listed. Every staged Draft is
/// persisted; only these are activated, except on the divorce matter, where
/// every Draft is a paper already filed and each is a Notation.
const NOTATION_DRAFTS: &[(&str, &str)] = &[
    (SAMPLE_LITIGATION_CODE, "sample_litigation__engagement"),
    (
        SAMPLE_LITIGATION_CODE,
        "motion_partial_summary_judgment__nevada",
    ),
    (SAMPLE_ESTATE_CODE, "sample_estate__engagement"),
    (SAMPLE_ESTATE_CODE, "last_will_and_testament"),
    (SAMPLE_ESTATE_CODE, "revocable_living_trust"),
    (SAMPLE_ESTATE_CODE, "health_care_proxy"),
    (SAMPLE_ESTATE_CODE, "statutory_financial_power_of_attorney"),
    (
        SAMPLE_TRANSACTIONAL_CODE,
        "sample_transactional__engagement",
    ),
];

/// The Drafts whose Notations are signed, with the date each was signed:
/// the litigation and divorce engagement letters.
const SIGNED_DRAFTS: &[(&str, &str, &str)] = &[
    (
        SAMPLE_LITIGATION_CODE,
        "sample_litigation__engagement",
        "2026-04-20T00:00:00Z",
    ),
    (
        SAMPLE_DIVORCE_CODE,
        "sample_divorce__engagement",
        "2025-01-06T00:00:00Z",
    ),
];

/// Store a staged source's pages, persist its Drafts, and open a Notation
/// on each of [`NOTATION_DRAFTS`].
async fn staged(
    application_store: &ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    project: &Project,
    lawyer_id: Uuid,
    source: &crate::sample_project::StagedSource,
) -> anyhow::Result<()> {
    crate::matter_pages::replace_for_project(application_store, project.id, &source.pages)
        .await
        .with_context(|| format!("store the pages `{}` declares", project.code))?;
    let commit = source
        .commit
        .clone()
        .unwrap_or_else(|| "unrecorded".to_string());
    for (code, contents) in &source.drafts {
        let persisted = match crate::template_source::persist_contents(
            application_store,
            storage,
            project.id,
            code,
            contents.clone(),
            commit.clone(),
        )
        .await
        {
            Ok(persisted) => persisted,
            Err(error) => {
                tracing::warn!(project = %project.code, draft = %code, %error, "seed: staged Draft refused");
                continue;
            }
        };
        let activated = project.code == SAMPLE_DIVORCE_CODE
            || NOTATION_DRAFTS
                .iter()
                .any(|(matter, draft)| *matter == project.code && draft == code);
        if !activated {
            continue;
        }
        let notation = match crate::notations::find_by_project_template_person(
            application_store,
            project.id,
            persisted.template.id,
            lawyer_id,
        )
        .await?
        {
            Some(notation) => notation,
            None => {
                crate::notations::create(
                    application_store,
                    &crate::notations::NewNotation::new(
                        persisted.template.id,
                        lawyer_id,
                        project.id,
                        "BEGIN",
                    ),
                )
                .await?
            }
        };
        if let Some((_, _, signed_at)) = SIGNED_DRAFTS
            .iter()
            .find(|(matter, draft, _)| *matter == project.code && draft == code)
        {
            sign(
                application_store,
                notation.id,
                &format!("{}-{code}", project.code),
                signed_at,
            )
            .await?;
        }
    }
    Ok(())
}

/// Record a completed signature on `notation_id` and close the Notation.
async fn sign(
    application_store: &ApplicationStore,
    notation_id: Uuid,
    envelope: &str,
    signed_at: &str,
) -> anyhow::Result<()> {
    use crate::signatures::SignatureProvider;
    crate::signatures::record_request(
        application_store,
        notation_id,
        SignatureProvider::DocuSign,
        envelope,
    )
    .await?;
    crate::signatures::stamp_signed(
        application_store,
        SignatureProvider::DocuSign,
        envelope,
        signed_at,
    )
    .await?;
    crate::notations::update_state(application_store, notation_id, "END").await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::seed_entity;

    /// A Draft the default rules accept, under the sample engagement's code.
    const ENGAGEMENT: &str =
        include_str!("../../../templates/notations/neon_law/onboarding__letter.md");

    async fn project(application_store: &ApplicationStore, code: &str) -> Project {
        crate::test_support::seed_compiled_brands_postgres(application_store).await;
        let firm_id = crate::firms::firm_id_for_brand_key(application_store, "neon")
            .await
            .expect("brand firm");
        crate::projects::create(
            application_store,
            &crate::projects::NewProject {
                code: code.into(),
                name: code.into(),
                status: "open".into(),
                firm_id,
                entity_id: seed_entity(application_store).await,
                ..Default::default()
            },
        )
        .await
        .expect("project")
    }

    fn write(root: &std::path::Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, contents).expect("write");
    }

    /// The canonical seed, then two passes of [`seed`] over the litigation
    /// and estate matters with a litigation source staged.
    async fn seeded() -> (
        ApplicationStore,
        Project,
        Project,
        Project,
        tempfile::TempDir,
    ) {
        let application_store = ApplicationStore::uninitialized();
        let blobs = tempfile::tempdir().expect("tempdir");
        let storage: Arc<dyn cloud::StorageService> = Arc::new(
            cloud::FsStorage::new(blobs.path().to_path_buf())
                .await
                .expect("storage"),
        );
        super::super::seed_canonical(&application_store, &storage)
            .await
            .expect("canonical seed");
        let nevada = crate::jurisdictions::find_by_name(&application_store, "Nevada")
            .await
            .expect("lookup")
            .expect("Nevada");
        let lawyer = crate::persons::create(
            &application_store,
            &crate::persons::NewPerson::with_role(
                "Sample Lawyer",
                "sample-records-lawyer@example.com",
                crate::persons::Role::Lawyer,
            ),
        )
        .await
        .expect("lawyer")
        .id;
        let litigation = project(&application_store, SAMPLE_LITIGATION_CODE).await;
        let estate = project(&application_store, SAMPLE_ESTATE_CODE).await;
        let divorce = project(&application_store, SAMPLE_DIVORCE_CODE).await;

        let stage = tempfile::tempdir().expect("tempdir");
        let root = stage.path().join(SAMPLE_LITIGATION_CODE);
        write(
            &root,
            "navigator.yaml",
            "project:\n  host: h.example\n  name: sample-litigation\npages:\n  - slug: timeline\n    \
             kind: docket_deadline_board\n    title: Case timeline\n    lenses:\n      lawyer: \
             [docket_timeline, deadline_board, boundary_note, provenance_statement]\n      client: \
             [docket_timeline, deadline_board, boundary_note, provenance_statement]\n",
        );
        write(&root, "drafts/sample_litigation__engagement.md", ENGAGEMENT);
        write(&root, "drafts/unlisted_memo.md", ENGAGEMENT);
        write(&root, "source-commit", "abc123\n");
        let divorce_root = stage.path().join(SAMPLE_DIVORCE_CODE);
        write(
            &divorce_root,
            "navigator.yaml",
            "project:\n  host: h.example\n  name: sample-divorce\n",
        );
        write(
            &divorce_root,
            "drafts/sample_divorce__engagement.md",
            ENGAGEMENT,
        );
        write(
            &divorce_root,
            "drafts/motion_to_compel__nevada.md",
            ENGAGEMENT,
        );
        let staged_root = stage.path().display().to_string();
        let get =
            |key: &str| (key == crate::sample_project::STAGE_ENV).then(|| staged_root.clone());

        for _ in 0..2 {
            for matter in [&litigation, &estate, &divorce] {
                seed(&application_store, &storage, matter, lawyer, nevada.id, get)
                    .await
                    .expect("seed");
            }
        }

        (application_store, litigation, estate, divorce, blobs)
    }

    /// A stage that carries another matter's source stops the seed and names the matter.
    #[tokio::test]
    async fn a_stage_holding_another_matters_source_is_refused() {
        crate::test_support::with_postgres(async {
            let store = ApplicationStore::uninitialized();
            let (firm, _) =
                crate::test_support::seed_firm_with_new_brand(&store, "sample-brand").await;
            let project =
                crate::test_support::seed_project_on_firm(&store, Some(firm), "Sample matter")
                    .await;
            let stage = tempfile::tempdir().unwrap();
            let root = stage.path().join(&project.code);
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join("navigator.yaml"), "project: another-matter\n").unwrap();
            let storage: Arc<dyn cloud::StorageService> =
                Arc::new(crate::test_support::MemoryStorage::default());
            let id = Uuid::nil();
            let get = |_: &str| Some(stage.path().display().to_string());
            let error = seed(&store, &storage, &project, id, id, get)
                .await
                .unwrap_err();
            let error = format!("{error:#}");
            assert!(
                error.contains(&format!("staged source for `{}`", project.code)),
                "{error}"
            );
            assert!(error.contains("another-matter"), "{error}");
        })
        .await;
    }

    /// Two passes over the sample matters write each row once: the litigation
    /// docket mirrors the case timeline, both interrogatory sets carry their
    /// items, the Deadlines and filings and Authorities are there, and the
    /// staged source's page and signed engagement Notation are stored.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One fixture verifies the complete set of persisted records.
    async fn the_sample_records_seed_once_and_carry_the_staged_source() {
        crate::test_support::with_postgres(async {
            let (application_store, litigation, estate, divorce, _blobs) = seeded().await;
            let docket = crate::cases::docket_for_project(&application_store, litigation.id)
                .await
                .expect("docket");
            assert_eq!(docket.len(), DOCKET.len());
            assert_eq!(
                docket.len() + DEADLINES.len(),
                19,
                "the timeline's 19 entries"
            );
            let case = &crate::cases::for_project(&application_store, litigation.id)
                .await
                .expect("cases")[0];
            let sets = crate::cases::discovery_requests(&application_store, case.id)
                .await
                .expect("sets");
            assert_eq!(sets.len(), 2);
            for set in &sets {
                let items = crate::cases::items(&application_store, set.id)
                    .await
                    .expect("items");
                assert_eq!(items.len(), 8);
            }
            assert_eq!(
                crate::project_deadlines::list(&application_store, litigation.id)
                    .await
                    .expect("deadlines")
                    .len(),
                DEADLINES.len()
            );
            assert_eq!(
                crate::efiling_transactions::list(&application_store, litigation.id)
                    .await
                    .expect("filings")
                    .len(),
                FILINGS.len()
            );
            assert_eq!(
                crate::authorities::uses_for_project(&application_store, litigation.id)
                    .await
                    .expect("uses")
                    .len(),
                LITIGATION_AUTHORITIES.len() + 1
            );
            assert_eq!(
                crate::authorities::uses_for_project(&application_store, estate.id)
                    .await
                    .expect("uses")
                    .len(),
                ESTATE_AUTHORITIES.len()
            );
            assert_eq!(
                crate::project_references::for_project(&application_store, litigation.id)
                    .await
                    .expect("references")
                    .len(),
                1
            );

            let pages = crate::matter_pages::list_for_project(&application_store, litigation.id)
                .await
                .expect("pages");
            assert_eq!(pages.len(), 1);
            assert_eq!(pages[0].entry.slug, "timeline");
            let notations = crate::notations::list_by_project(&application_store, litigation.id)
                .await
                .expect("notations");
            assert_eq!(notations.len(), 1, "the staged engagement is activated");
            assert_eq!(notations[0].state, "END");
            assert!(
                crate::templates::resolve_exact(
                    &application_store,
                    Some(litigation.id),
                    "unlisted_memo"
                )
                .await
                .expect("lookup")
                .is_some(),
                "every staged Draft is persisted, activated or not"
            );
            assert_eq!(
                notations[0].template_source_commit_sha.as_deref(),
                Some("abc123"),
                "the Notation pins the staged commit"
            );
            let signature =
                crate::signatures::latest_for_notation(&application_store, notations[0].id)
                    .await
                    .expect("signature")
                    .expect("a signature");
            assert_eq!(
                signature.state,
                crate::signatures::SignatureState::Completed
            );
            assert_divorce(&application_store, &divorce).await;
            assert!(
                crate::matter_pages::list_for_project(&application_store, estate.id)
                    .await
                    .expect("pages")
                    .is_empty()
            );
        })
        .await;
    }

    /// A lawyer moves a sample court date on the calendar. The next boot keeps the move and does not stop on the
    /// court-date guard.
    #[tokio::test]
    async fn a_sample_deadline_a_lawyer_moved_stays_moved_on_the_next_boot() {
        crate::test_support::with_postgres(async {
            let (application_store, litigation, _estate, _divorce, _blobs) = seeded().await;
            let rows = crate::project_deadlines::list(&application_store, litigation.id)
                .await
                .expect("deadlines");
            let court = rows
                .iter()
                .find(|row| {
                    row.replay_key
                        .as_deref()
                        .is_some_and(|key| key.starts_with(SAMPLE_LITIGATION_CODE))
                })
                .expect("a sample deadline");
            let moved = crate::project_deadlines::update_by_lawyer(
                &application_store,
                litigation.id,
                court.id,
                &crate::project_deadlines::DeadlinePatch {
                    due_at: Some("2026-12-30T17:00:00+00:00".into()),
                    due_on: None,
                    ..Default::default()
                },
            )
            .await
            .expect("the lawyer moves it");
            let nevada = crate::jurisdictions::find_by_name(&application_store, "Nevada")
                .await
                .expect("lookup")
                .expect("Nevada");
            case_rows(&application_store, &litigation, nevada.id, &CRULLER)
                .await
                .expect("the next boot seeds");
            let after = crate::project_deadlines::list(&application_store, litigation.id)
                .await
                .expect("deadlines");
            assert_eq!(after.len(), rows.len());
            let kept = after.iter().find(|row| row.id == court.id).expect("kept");
            assert_eq!(kept.due_at, moved.due_at);
            assert_eq!(kept.due_on, moved.due_on);
        })
        .await;
    }

    /// *Tansy v. Tansy* carries its whole case history once: every docket
    /// entry, both of Plaintiff's first sets with their responses, the
    /// hearing still ahead, every filing, the spouse, and the relied-on law.
    async fn assert_divorce(application_store: &ApplicationStore, divorce: &Project) {
        let docket = crate::cases::docket_for_project(application_store, divorce.id)
            .await
            .expect("docket");
        assert_eq!(docket.len(), divorce::DOCKET.len());
        // Only what is on the court's docket carries a D.I. number, and those run 1, 2, 3 without gaps; the rest
        // (discovery served, the engagement letter, mediation) is the matter's own, numbered E1, E2, ...
        let mut court: Vec<u32> = Vec::new();
        let mut ours: Vec<u32> = Vec::new();
        for entry in &docket {
            let number = entry
                .entry_number
                .as_deref()
                .expect("numbered sample entry");
            if crate::cases::is_on_court_docket(entry) {
                court.push(number.parse().expect("a court number"));
            } else {
                let n = number.strip_prefix('E').expect("an E number");
                ours.push(n.parse().expect("an E number"));
            }
        }
        court.sort_unstable();
        ours.sort_unstable();
        assert_eq!(
            court,
            (1..=u32::try_from(court.len()).unwrap()).collect::<Vec<_>>()
        );
        assert_eq!(
            ours,
            (1..=u32::try_from(ours.len()).unwrap()).collect::<Vec<_>>()
        );
        let engagement = docket
            .iter()
            .find(|e| e.title.starts_with("Engagement letter"))
            .expect("the engagement letter");
        assert!(
            !crate::cases::is_on_court_docket(engagement),
            "{engagement:?}"
        );
        for kind in [
            EntryKind::Motion,
            EntryKind::Opposition,
            EntryKind::Reply,
            EntryKind::Order,
            EntryKind::Hearing,
            EntryKind::Trial,
            EntryKind::Subpoena,
        ] {
            let kind = kind.as_str();
            assert!(docket.iter().any(|e| e.kind == kind), "no {kind} on record");
        }
        let case = &crate::cases::for_project(application_store, divorce.id)
            .await
            .expect("cases")[0];
        let sets = crate::cases::discovery_requests(application_store, case.id)
            .await
            .expect("sets");
        assert_eq!(sets.len(), 2);
        for set in &sets {
            let items = crate::cases::items(application_store, set.id)
                .await
                .expect("items");
            assert_eq!(items.len(), 8);
        }
        let deadlines = crate::project_deadlines::list(application_store, divorce.id)
            .await
            .expect("deadlines");
        assert_eq!(deadlines.len(), divorce::DEADLINES.len());
        let notations = crate::notations::list_by_project(application_store, divorce.id)
            .await
            .expect("notations");
        assert_eq!(
            notations.len(),
            2,
            "every staged divorce Draft is a Notation"
        );
        assert_eq!(
            notations.iter().filter(|n| n.state == "END").count(),
            1,
            "only the engagement is signed"
        );
        assert!(deadlines
            .iter()
            .any(|d| d.authority.contains("Qualified Domestic Relations Order")));
        assert_eq!(
            crate::efiling_transactions::list(application_store, divorce.id)
                .await
                .expect("filings")
                .len(),
            divorce::FILINGS.len()
        );
        assert_eq!(
            crate::authorities::uses_for_project(application_store, divorce.id)
                .await
                .expect("uses")
                .len(),
            divorce::AUTHORITIES.len()
        );
    }

    /// A Draft the rules refuse is logged and skipped; pages that cannot be stored stop the seed.
    #[tokio::test]
    async fn a_refused_draft_is_skipped_and_unstorable_pages_stop_the_seed() {
        crate::test_support::with_postgres(async {
            let store = ApplicationStore::uninitialized();
            let project = project(&store, "sample-refused-draft").await;
            let root = tempfile::tempdir().unwrap();
            let storage: Arc<dyn cloud::StorageService> =
                Arc::new(cloud::FsStorage::new(root.path()).await.unwrap());
            let source = crate::sample_project::StagedSource {
                manifest: String::new(),
                pages: Vec::new(),
                drafts: vec![("sample__refused".into(), "no frontmatter".into())],
                commit: None,
            };
            let run = || staged(&store, &storage, &project, Uuid::now_v7(), &source);
            run().await.unwrap();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let templates: i64 = sqlx::query_scalar("SELECT count(*) FROM template")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(templates, 0);
            crate::test_support::hide_table(&pg, "matter_page").await;
            let refused = run().await.unwrap_err().to_string();
            assert!(refused.contains("store the pages"), "{refused}");
        })
        .await;
    }
}
