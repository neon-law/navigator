---
name: new-york-court-filing
description: >
  New York filing agent for Supreme Court in all 62 counties: the County Clerk, NYSCEF or paper filing, and whether a
  remote appearance is allowed. Use when the lawyer asks where to file in a New York county.
metadata:
  kind: filing-guide
---

# File in a New York court

This is the New York filing agent. It covers Supreme Court in all 62 counties: the County Clerk, whether NYSCEF takes
the paper, and how a remote appearance is set. Allegany is the county without an e-filing program in the March 2026
report.

Treat an unexpected NYSCEF message as suspicious. Follow the fraudulent-email instructions on the NYSCEF home page, and
open NYSCEF by typing the court's address.

In an e-filed case, NYSCEF serves participating users. Confirm each required party is on that list. Serve anyone who is
not, under the CPLR, and keep proof.

Surrogate's Court e-filing runs in all 62 counties. It is mandatory outside New York City and consensual in the five New
York City Surrogate's Courts, per the March 2026 report. Family Court e-filing in that report covered 24 counties and
was consensual, limited to custody, visitation, guardianship, parentage, and support. The NYSCEF home page, read
2026-12-06, announces further Family Court starts in the Sixth Judicial District. Confirm the court menu.

City, district, and town and village courts appear on the NYSCEF login page. Town and village access is described there
as document viewing in limited courts. Confirm the specific court is on the menu before filing.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

File the stamped copy from the matter repository:

```bash
navigator site document upload --host <host> --project <code> --kind filing --folder "Docket Filings" \
  --slug "YYYY.MM.DD_<name>.pdf" --file <stamped.pdf>
```

Complete or move the Deadline the filing satisfied with `navigator project deadline complete`. Record a date the order
or notice actually sets with the `deadline` skill.

## Registration

On the [NYSCEF home page][nyscef-home], the New York attorney creates their filer account using their attorney
registration details. Confirm approval and access in NYSCEF. Use the court's Authorized Courts and Case Types list to
confirm coverage, and its instructions to check the case filing fee and payment method. In a consensual program, record
consent where appropriate. In a mandatory Supreme Court program, follow [22 NYCRR 202.5-bb][ny-rule] for the limited
paper-filing routes, including an applicable exemption or emergency.

[nyscef-home]: <https://iapps.courts.state.ny.us/nyscef/HomePage>
[ny-rule]: <https://www.nycourts.gov/rules/rule/section-2025-bb-electronic-filing-supreme-court-mandatory-program>

## County cards

### Albany

- Court: Supreme Court, Albany County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Allegany

- Court: Supreme Court, Allegany County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- The 2026 e-file annual report, status as of March 2026, states Allegany County has no e-filing
  program. File Supreme Court papers with the Allegany County Clerk on paper, by the route that office publishes.
  Re-check the NYSCEF court menu in case the program has started.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Bronx

- Court: Supreme Court, the Bronx, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Broome

- Court: Supreme Court, Broome County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Family Court: the NYSCEF home page, read 2026-12-06, announced e-filing here starting December
  2026. Confirm the court menu lists this Family Court before filing.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Cattaraugus

- Court: Supreme Court, Cattaraugus County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Cayuga

- Court: Supreme Court, Cayuga County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Chautauqua

- Court: Supreme Court, Chautauqua County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Chemung

- Court: Supreme Court, Chemung County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Chenango

- Court: Supreme Court, Chenango County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Family Court: the NYSCEF home page, read 2026-12-06, announced e-filing here starting December
  2026. Confirm the court menu lists this Family Court before filing.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Clinton

- Court: Supreme Court, Clinton County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Columbia

- Court: Supreme Court, Columbia County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Cortland

- Court: Supreme Court, Cortland County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Family Court: the NYSCEF home page, read 2026-12-06, announced e-filing here starting December
  2026. Confirm the court menu lists this Family Court before filing.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Delaware

- Court: Supreme Court, Delaware County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Family Court: the NYSCEF home page, read 2026-12-06, announced e-filing here starting November
  2026. Confirm the court menu lists this Family Court before filing.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Dutchess

- Court: Supreme Court, Dutchess County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Erie

- Court: Supreme Court, Erie County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Essex

- Court: Supreme Court, Essex County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Franklin

- Court: Supreme Court, Franklin County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Fulton

- Court: Supreme Court, Fulton County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Genesee

- Court: Supreme Court, Genesee County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Greene

- Court: Supreme Court, Greene County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Hamilton

- Court: Supreme Court, Hamilton County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Herkimer

- Court: Supreme Court, Herkimer County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Jefferson

- Court: Supreme Court, Jefferson County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Kings

- Court: Supreme Court, Brooklyn, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Lewis

- Court: Supreme Court, Lewis County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Livingston

- Court: Supreme Court, Livingston County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Madison

- Court: Supreme Court, Madison County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Family Court: the NYSCEF home page, read 2026-12-06, announced e-filing here starting January
  2027. Confirm the court menu lists this Family Court before filing.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Monroe

- Court: Supreme Court, Monroe County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Montgomery

- Court: Supreme Court, Montgomery County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Nassau

- Court: Supreme Court, Nassau County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### New York

- Court: Supreme Court, Manhattan, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Supreme Court, Criminal Term, in this county: the NYSCEF home page says e-filing begins
  2026-12-14. Confirm the menu on that date.
- Shared filing steps: `new-york-court-filing`.

New York County Supreme Court, Civil Term, publishes Microsoft Teams and telephone conferencing. The part sends the
invitation. Use the court's judicial-assignment page when the part is unclear.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Niagara

- Court: Supreme Court, Niagara County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Oneida

- Court: Supreme Court, Oneida County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Onondaga

- Court: Supreme Court, Onondaga County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Ontario

- Court: Supreme Court, Ontario County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Orange

- Court: Supreme Court, Orange County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Orleans

- Court: Supreme Court, Orleans County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Oswego

- Court: Supreme Court, Oswego County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Otsego

- Court: Supreme Court, Otsego County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Putnam

- Court: Supreme Court, Putnam County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Queens

- Court: Supreme Court, Queens, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Rensselaer

- Court: Supreme Court, Rensselaer County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Richmond

- Court: Supreme Court, Staten Island, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Rockland

- Court: Supreme Court, Rockland County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### St. Lawrence

- Court: Supreme Court, St. Lawrence County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Saratoga

- Court: Supreme Court, Saratoga County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Schenectady

- Court: Supreme Court, Schenectady County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Schoharie

- Court: Supreme Court, Schoharie County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Schuyler

- Court: Supreme Court, Schuyler County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Seneca

- Court: Supreme Court, Seneca County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Steuben

- Court: Supreme Court, Steuben County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Suffolk

- Court: Supreme Court, Suffolk County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Sullivan

- Court: Supreme Court, Sullivan County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Tioga

- Court: Supreme Court, Tioga County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Family Court: the NYSCEF home page, read 2026-12-06, announced e-filing here starting November
  2026. Confirm the court menu lists this Family Court before filing.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Tompkins

- Court: Supreme Court, Tompkins County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Family Court: the NYSCEF home page, read 2026-12-06, announced e-filing here starting November
  2026. Confirm the court menu lists this Family Court before filing.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Ulster

- Court: Supreme Court, Ulster County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Warren

- Court: Supreme Court, Warren County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Washington

- Court: Supreme Court, Washington County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Wayne

- Court: Supreme Court, Wayne County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Westchester

- Court: Supreme Court, Westchester County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

Westchester's civil case-management rules, effective 2025-09-02, conduct a scheduled virtual appearance on Microsoft
Teams. The link goes to the NYSCEF service email. When the link has not arrived, ask the part clerk on notice to the
other parties, at least two business days ahead.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Wyoming

- Court: Supreme Court, Wyoming County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Yates

- Court: Supreme Court, Yates County, New York.
- Clerk: the County Clerk, as clerk of the Supreme Court and the County Court. The assigned part
  answers calendar and appearance questions. The NYSCEF home page lists the Resource Center for system questions. Read
  phone numbers and emails on those pages the day you file.
- Supreme Court, Civil Term, uses mandatory NYSCEF e-filing for all case types in this county, as of
  the March 2026 e-file annual report. Erie County joined on 2026-01-01. The other covered counties expanded on
  2025-07-07. File at <https://iapps.courts.state.ny.us/nyscef/HomePage>. Confirm the case type on the authorized list
  the day you file.
- Shared filing steps: `new-york-court-filing`.

A virtual appearance is held when the assigned justice or an administrative order sets one. Read the part rules and the
appearance notice for the platform.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.
