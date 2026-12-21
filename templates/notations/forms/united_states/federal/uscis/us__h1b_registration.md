---
kind: filing
title: H-1B Cap Registration — Intake Summary
description: "Register an employee for the annual H-1B cap selection with USCIS."
respondent_type: person_and_entity
jurisdiction: US
origin_url: https://www.uscis.gov/working-in-the-united-states/h-1b-specialty-occupations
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
    _: custom_text__h1b_job_title
  custom_text__h1b_job_title:
    _: custom_text__h1b_degree
  custom_text__h1b_degree:
    _: custom_usd__offered_wage
  custom_usd__offered_wage:
    _: address__worksite
  address__worksite:
    _: custom_single_choice__beneficiary_location
  custom_single_choice__beneficiary_location:
    _: END
  END: {}
prompts:
  entity_name: What is the employer's full legal name?
  client_name: Who at the employer signs for the company?
  beneficiary: Who is the employee the company wants to register?
  of_citizenship: Of what country is the employee a citizen?
  h1b_job_title: What is the job title for the offered position?
  h1b_degree: What is the employee's highest degree, its field of study, and the school that granted it?
  offered_wage: What annual salary will the company pay for the position?
  worksite: Where will the employee mainly work?
  beneficiary_location: Where is the employee now?
choices:
  beneficiary_location:
    in_us: In the United States
    abroad: Outside the United States
workflow:
  BEGIN:
    intake_submitted: intake_persisted__registration
  intake_persisted__registration:
    registration_rendered: lawyer_review
  lawyer_review:
    approved: e_filing__uscis_registration
    changes_requested: reask__client
    rejected: END
  reask__client:
    intake_resubmitted: lawyer_review
  e_filing__uscis_registration:
    filed: mailroom_receive__selection_result
  mailroom_receive__selection_result:
    selected: END
    not_selected: END
  END: {}
---

This registration engagement (the "Engagement") submits an electronic H-1B cap registration to U.S. Citizenship and
Immigration Services ("USCIS") for `{{entity__employer.name}}` (the "Employer"), naming `{{person__beneficiary.name}}`
(the "Employee") as the worker the Employer intends to sponsor. `{{person__client.name}}` acts for the Employer.

The Employer intends to employ the Employee as `{{custom_text__h1b_job_title}}` at `{{address__worksite}}`, at an annual
wage of `{{custom_usd__offered_wage}}`. The Employee is a citizen of `{{country__of_citizenship.name}}`, reports this
degree: `{{custom_text__h1b_degree}}`, and is now `{{custom_single_choice__beneficiary_location}}`.

This summary records what the Employer told the firm at intake so a licensed attorney can review it before anything is
submitted. It is not legal advice. A registration is a statement to USCIS that the Employer intends in good faith to
file an H-1B petition for the Employee if the registration is selected. The attorney confirms the job, the degree, and
the wage before submitting, and the Employer pays the registration fee through its USCIS organizational account.

Registration is a lottery entry, not a petition. USCIS alone decides which registrations it selects, and the firm does
not promise any outcome. If the registration is selected, the Employer and the firm open the H-1B petition engagement
and file within the window USCIS sets. If it is not selected, this Engagement ends.
