---
kind: filing
title: H-1B Petition (Form I-129) — Intake Summary
description: "Prepare and file an H-1B petition for a specialty-occupation worker."
respondent_type: person_and_entity
jurisdiction: US
origin_url: https://www.uscis.gov/i-129
confidential: false
questionnaire:
  BEGIN:
    _: entity__employer
  entity__employer:
    _: person__client
  person__client:
    _: person__beneficiary
  person__beneficiary:
    _: country__of_citizenship
  country__of_citizenship:
    _: custom_single_choice__petition_type
  custom_single_choice__petition_type:
    _: custom_single_choice__beneficiary_location
  custom_single_choice__beneficiary_location:
    _: custom_text__h1b_job_title
  custom_text__h1b_job_title:
    _: custom_text__h1b_job_duties
  custom_text__h1b_job_duties:
    _: custom_text__h1b_degree
  custom_text__h1b_degree:
    _: address__worksite
  address__worksite:
    _: custom_usd__offered_wage
  custom_usd__offered_wage:
    _: custom_single_choice__employer_size
  custom_single_choice__employer_size:
    _: custom_yes_no__majority_h_l_workforce
  custom_yes_no__majority_h_l_workforce:
    _: custom_datetime__requested_start_date
  custom_datetime__requested_start_date:
    _: custom_text__h1b_status_history
  custom_text__h1b_status_history:
    _: END
  END: {}
prompts:
  entity_name: What is the employer's full legal name?
  client_name: Who at the employer signs for the company?
  beneficiary: Who is the employee the company is sponsoring?
  of_citizenship: Of what country is the employee a citizen?
  petition_type: What kind of H-1B petition is this?
  beneficiary_location: Where is the employee now?
  h1b_job_title: What is the job title for the offered position?
  h1b_job_duties: What will the employee do day to day, and what share of the week goes to each duty?
  h1b_degree: What is the employee's highest degree, its field of study, and the school that granted it?
  worksite: Where will the employee mainly work?
  offered_wage: What annual salary will the company pay for the position?
  employer_size: How many full-time employees does the company have in the United States, counting affiliates?
  majority_h_l_workforce: Are more than half of the company's U.S. employees in H-1B or L-1 status?
  requested_start_date: On what date should the employee start in H-1B status?
  h1b_status_history: >-
    What is the employee's current immigration status, and how much time has the employee already spent in H-1B or L-1
    status?
choices:
  petition_type:
    cap_selected: New employment, selected in the H-1B lottery
    cap_exempt: New employment with a cap-exempt employer
    change_of_employer: Moving from another H-1B employer
    extension: Extension with the same employer
    amendment: Change to the job or worksite with the same employer
  beneficiary_location:
    in_us: In the United States
    abroad: Outside the United States
  employer_size:
    up_to_25: 25 or fewer
    from_26_to_49: 26 to 49
    fifty_or_more: 50 or more
workflow:
  BEGIN:
    intake_submitted: intake_persisted__petition
  intake_persisted__petition:
    petition_rendered: lawyer_review
  lawyer_review:
    approved: generate_pdf__h1b_summary
    changes_requested: reask__client
    rejected: END
  reask__client:
    intake_resubmitted: lawyer_review
  generate_pdf__h1b_summary:
    pdf_persisted: sent_for_signature__pending
  sent_for_signature__pending:
    signature_received: e_filing__dol_lca
    signature_declined: END
  e_filing__dol_lca:
    filed: document_intake__certified_lca
  document_intake__certified_lca:
    lca_certified: e_filing__uscis
  e_filing__uscis:
    filed: mailroom_receive__receipt_notice
  mailroom_receive__receipt_notice:
    received: mailroom_receive__decision
  mailroom_receive__decision:
    approved: document_intake__approval_notice
    rfe_issued: lawyer_review__rfe_response
    denied: END
  lawyer_review__rfe_response:
    approved: e_filing__uscis_rfe_response
    rejected: END
  e_filing__uscis_rfe_response:
    filed: mailroom_receive__decision
  document_intake__approval_notice:
    approval_filed: END
  END: {}
---

This petition engagement (the "Engagement") prepares and files Form I-129, Petition for a Nonimmigrant Worker, with the
H Classification Supplement, asking U.S. Citizenship and Immigration Services ("USCIS") to classify
`{{person__beneficiary.name}}` (the "Employee") as an H-1B specialty-occupation worker for `{{entity__employer.name}}`
(the "Employer"). `{{person__client.name}}` acts for the Employer.

The petition is a `{{custom_single_choice__petition_type}}` petition. The Employee is a citizen of
`{{country__of_citizenship.name}}` and is now `{{custom_single_choice__beneficiary_location}}`. The Employee's current
status and time already spent in H-1B or L-1 status: `{{custom_text__h1b_status_history}}`.

The Employer offers the position of `{{custom_text__h1b_job_title}}` at `{{address__worksite}}`, at an annual wage of
`{{custom_usd__offered_wage}}`, starting `{{custom_datetime__requested_start_date}}`. The Employer describes the duties
as: `{{custom_text__h1b_job_duties}}`. The Employee reports this degree: `{{custom_text__h1b_degree}}`.

The Employer reports `{{custom_single_choice__employer_size}}` full-time employees in the United States. Asked whether
more than half of them hold H-1B or L-1 status, the Employer answered `{{custom_yes_no__majority_h_l_workforce}}`. These
answers set the filing fees the Employer owes.

This summary records what the Employer told the firm at intake so a licensed attorney can review it before anything is
filed. It is not the petition itself and is not legal advice. Before filing, the firm obtains a certified Labor
Condition Application from the U.S. Department of Labor for the position and worksite, and the attorney confirms the
role qualifies as a specialty occupation and the wage meets the required wage. The Employer posts the notice of the
Labor Condition Application at the worksite and keeps the public access file the regulations require.

After the Employer signs, the firm files the petition with USCIS and stays with the Employer through the receipt notice,
any Request for Evidence, and the decision. USCIS alone decides the petition, and the firm does not promise any
particular outcome. The Engagement concludes when the firm files the approval notice in the matter, or when USCIS denies
the petition.

The Employer signs below to confirm these intake answers are true and complete to the best of the Employer's knowledge,
and the firm countersigns to open the matter.

{{client.signature}}

{{client.date}}

{{firm.signature}}

{{firm.date}}
