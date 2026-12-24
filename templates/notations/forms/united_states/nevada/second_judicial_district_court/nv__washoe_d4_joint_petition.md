---
kind: filing
title: Joint Petition for Divorce with Minor Children (D-4)
description: Prepare a private counsel-review copy of the Washoe County joint petition and its worksheets.
respondent_type: person
jurisdiction: NV
origin_url: https://www.washoecourts.com/Main/FormsAndPackets/divorce1
confidential: true
public_preview: false
output: form
form: nv__washoe_d4_joint_petition
questionnaire:
  BEGIN:
    _: END
  END: {}
workflow:
  BEGIN:
    _: lawyer_review
  lawyer_review:
    _: END
  END: {}
---

Download the D-4 blank from the court's forms page. Run this command from the Project checkout:

```sh
navigator form fill washoe-d4 --project <code> --source <blank.pdf> \
  --answers-file <private-answers.yaml> --out <review.pdf>
```

The reviewer supplies each child's residence history and the verified worksheet answers. The review PDF keeps the
original petitioners' initials and signature lines, with any continued residence history before Appendix A. Prepare the
Family Court Information Sheet and the Declaration of Resident Witness separately.
