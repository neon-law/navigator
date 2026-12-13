---
name: california-court-filing
description: >
  California superior-court filing agent for all 58 counties: the clerk, whether the court offers electronic filing, and
  the civil remote-appearance rule. Use when the lawyer asks where to file in a California county.
metadata:
  kind: filing-guide
---

# File in a California superior court

This is the California superior-court filing agent. It covers all 58 counties: which clerk files the paper, whether that
court offers electronic filing, and the civil remote-appearance rule. Unlimited civil in Los Angeles, civil in San Luis
Obispo, and family in Kern also have procedure skills named on those cards.

An approved electronic filing service provider is the usual front door where the court offers e-filing. The court
publishes its own provider list. Pick a provider from that list. The lawyer holds the account.

Electronic service follows Code of Civil Procedure section 1010.6 and California Rules of Court, rule 2.251, when that
statute and the court's order apply. Confirm the provider served each required person. Serve anyone it did not.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

File the stamped copy from the matter repository:

```bash
navigator site document upload --host <host> --project <code> --kind filing --folder "Docket Filings" \
  --slug "YYYY.MM.DD_<name>.pdf" --file <stamped.pdf>
```

Complete or move the Deadline the filing satisfied with `navigator project deadline complete`. Record a date the order
or notice actually sets with the `deadline` skill.

## Substitute counsel with MC-050

Use [MC-050][mc050] in a civil or family case when the party and the applicable lawyers consent to change counsel. For a
motion to withdraw by court order, follow [rule 3.1362][crc31362] and forms MC-051, MC-052, and MC-053. For completion
of a limited-scope family appearance, check [rule 5.425][crc5425] for the FL-955 procedure.

1. From the Project checkout, run `navigator form fill mc-050 --project <code> --out <private-pdf-path>`. Check
   the case, county, party, former representation, incoming counsel, and signature and date fields on the printable
   first page. Resolve missing fields against the case record before sending the form.
2. Obtain the client's signature and those of former and incoming counsel where applicable. Use
   `navigator project envelope prepare-pdf <code> <private-pdf-path> --open` and repeat `--anchor <role>=<person-email>`
   for each applicable signer. The roles are `client`, `former_attorney` when present, and `firm`. The lawyer reviews
   the form, recipients, and fields before sending. Verify completion with `navigator project envelope status`, the
   Project code, and `--envelope-id <id>`.
3. Follow the Judicial Council's [service and filing instructions][mc050-help]. An eligible nonparty adult who lives
   or works in the county of mailing mails a copy to every other party, through their counsel when represented. Include
   the unsigned proof of service. After mailing, follow the [certified mail skill](../certified-mail/SKILL.md) to verify
   the mailing and request the actual server's signature on page two. Attach the signed proof to the signed first page.
   Use certified mail if the lawyer elects that method.
4. Use the county card's filing route for both pages and follow the
   [signed proof workflow](../efile-and-serve-sync/SKILL.md#file-a-signed-proof-of-service-by-mail) through acceptance.
   Verify counsel on the court docket, update counsel in the Project's `navigator.yaml`, and review every affected
   Deadline with the `deadline` skill.

[mc050]: <https://www.selfhelp.courts.ca.gov/jcc-form/MC-050>
[crc31362]: <https://courts.ca.gov/cms/rules/index/three/rule3_1362>
[crc5425]: <https://courts.ca.gov/cms/rules/index/five/rule5_425>
[mc050-help]: <https://selfhelp.courts.ca.gov/substitution-attorney>

## Registration

Start at the county card's court link. The lawyer opens an account with a provider from the court's approved list, or
registers with the court if it accepts direct filing. Confirm the account is active and supports the court and case
type. Check the provider's fees and accepted payment methods and the court's filing fees before filing. For approval
times or an account awaiting activation, check with the provider or clerk. Read the local rule and [rule 2.253][crc2253]
for paper options or an exemption where electronic filing is mandatory. See `efiling-systems` for the shared steps.

[crc2253]: <https://courts.ca.gov/cms/rules/index/two/rule2_253>

## County cards

### Alameda County

- Court: Superior Court of California, County of Alameda.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies and Tyler. The same report records public electronic filing and
  electronic service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read
  that rule before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Alpine County

- Court: Superior Court of California, County of Alpine.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler case management; no public electronic filing. The Judicial Council
  accessibility report, data as of 2026-06-30, records no public electronic filing. File at the clerk's counter or by
  the mail route that court publishes.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Amador County

- Court: Superior Court of California, County of Amador.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies; no public electronic filing. The Judicial Council accessibility
  report, data as of 2026-06-30, records no public electronic filing. File at the clerk's counter or by the mail route
  that court publishes.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Butte County

- Court: Superior Court of California, County of Butte.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Calaveras County

- Court: Superior Court of California, County of Calaveras.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Colusa County

- Court: Superior Court of California, County of Colusa.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Contra Costa County

- Court: Superior Court of California, County of Contra Costa.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Del Norte County

- Court: Superior Court of California, County of Del Norte.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies; no public electronic filing. The Judicial Council accessibility
  report, data as of 2026-06-30, records no public electronic filing. File at the clerk's counter or by the mail route
  that court publishes.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### El Dorado County

- Court: Superior Court of California, County of El Dorado.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Fresno County

- Court: Superior Court of California, County of Fresno.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Glenn County

- Court: Superior Court of California, County of Glenn.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Humboldt County

- Court: Superior Court of California, County of Humboldt.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies; no public electronic filing. The Judicial Council accessibility
  report, data as of 2026-06-30, records no public electronic filing. File at the clerk's counter or by the mail route
  that court publishes.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Imperial County

- Court: Superior Court of California, County of Imperial.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Inyo County

- Court: Superior Court of California, County of Inyo.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Kern County

- Court: Superior Court of California, County of Kern.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Family filings follow `kern-county-family-efiling`.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Kings County

- Court: Superior Court of California, County of Kings.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Lake County

- Court: Superior Court of California, County of Lake.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Lassen County

- Court: Superior Court of California, County of Lassen.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Justice Systems; no public electronic filing. The Judicial Council accessibility
  report, data as of 2026-06-30, records no public electronic filing. File at the clerk's counter or by the mail route
  that court publishes.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Los Angeles County

- Court: Superior Court of California, County of Los Angeles.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler and Journal Technologies. The same report records public electronic filing and
  electronic service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read
  that rule before filing.
- Unlimited civil filings follow `los-angeles-superior-efiling`.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Madera County

- Court: Superior Court of California, County of Madera.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Marin County

- Court: Superior Court of California, County of Marin.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Mariposa County

- Court: Superior Court of California, County of Mariposa.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Mendocino County

- Court: Superior Court of California, County of Mendocino.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Merced County

- Court: Superior Court of California, County of Merced.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Modoc County

- Court: Superior Court of California, County of Modoc.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies; no public electronic filing. The Judicial Council accessibility
  report, data as of 2026-06-30, records no public electronic filing. File at the clerk's counter or by the mail route
  that court publishes.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Mono County

- Court: Superior Court of California, County of Mono.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Monterey County

- Court: Superior Court of California, County of Monterey.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Napa County

- Court: Superior Court of California, County of Napa.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Nevada County

- Court: Superior Court of California, County of Nevada.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Orange County

- Court: Superior Court of California, County of Orange.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler, plus court-managed Voyager for civil and Vision for criminal and traffic. The
  same report records public electronic filing and electronic service. Whether attorneys must e-file is a local rule
  under California Rules of Court, rule 2.253. Read that rule before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Placer County

- Court: Superior Court of California, County of Placer.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Plumas County

- Court: Superior Court of California, County of Plumas.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies; no public electronic filing. The Judicial Council accessibility
  report, data as of 2026-06-30, records no public electronic filing. File at the clerk's counter or by the mail route
  that court publishes.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Riverside County

- Court: Superior Court of California, County of Riverside.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Sacramento County

- Court: Superior Court of California, County of Sacramento.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### San Benito County

- Court: Superior Court of California, County of San Benito.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### San Bernardino County

- Court: Superior Court of California, County of San Bernardino.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### San Diego County

- Court: Superior Court of California, County of San Diego.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### San Francisco County

- Court: Superior Court of California, County of San Francisco.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: court-managed, with three electronic filing service providers for public use. The
  same report records public electronic filing and electronic service. Whether attorneys must e-file is a local rule
  under California Rules of Court, rule 2.253. Read that rule before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### San Joaquin County

- Court: Superior Court of California, County of San Joaquin.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: a court portal for electronic filing. The same report records a court portal. It
  marks compliance unknown. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### San Luis Obispo County

- Court: Superior Court of California, County of San Luis Obispo.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Civil filings follow `san-luis-obispo-civil-efiling`.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### San Mateo County

- Court: Superior Court of California, County of San Mateo.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Santa Barbara County

- Court: Superior Court of California, County of Santa Barbara.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Santa Clara County

- Court: Superior Court of California, County of Santa Clara.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Santa Cruz County

- Court: Superior Court of California, County of Santa Cruz.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Shasta County

- Court: Superior Court of California, County of Shasta.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler; no public electronic filing. The Judicial Council accessibility report, data
  as of 2026-06-30, records no public electronic filing. File at the clerk's counter or by the mail route that court
  publishes.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Sierra County

- Court: Superior Court of California, County of Sierra.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies; no public electronic filing. The Judicial Council accessibility
  report, data as of 2026-06-30, records no public electronic filing. File at the clerk's counter or by the mail route
  that court publishes.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Siskiyou County

- Court: Superior Court of California, County of Siskiyou.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Solano County

- Court: Superior Court of California, County of Solano.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Sonoma County

- Court: Superior Court of California, County of Sonoma.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Stanislaus County

- Court: Superior Court of California, County of Stanislaus.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Sutter County

- Court: Superior Court of California, County of Sutter.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Tehama County

- Court: Superior Court of California, County of Tehama.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Trinity County

- Court: Superior Court of California, County of Trinity.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies; no public electronic filing. The Judicial Council accessibility
  report, data as of 2026-06-30, records no public electronic filing. File at the clerk's counter or by the mail route
  that court publishes.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Tulare County

- Court: Superior Court of California, County of Tulare.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Tuolumne County

- Court: Superior Court of California, County of Tuolumne.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies; no public electronic filing. The Judicial Council accessibility
  report, data as of 2026-06-30, records no public electronic filing. File at the clerk's counter or by the mail route
  that court publishes.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Ventura County

- Court: Superior Court of California, County of Ventura.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Journal Technologies. The same report records public electronic filing and electronic
  service. Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule
  before filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Yolo County

- Court: Superior Court of California, County of Yolo.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.

### Yuba County

- Court: Superior Court of California, County of Yuba.
- Clerk: the Clerk of the Superior Court. Open the court's filing page from the Judicial Council
  list and read the counter, hours, phone, and email there.
- Case system: Tyler. The same report records public electronic filing and electronic service.
  Whether attorneys must e-file is a local rule under California Rules of Court, rule 2.253. Read that rule before
  filing.
- Shared filing steps: `california-court-filing`. Docket reading: `california-court-records`.

Civil remote appearances follow California Rules of Court, rule 3.672, and Code of Civil Procedure section 367.75. The
court publishes the platform and the notice it requires. An evidentiary hearing or a trial can be opposed. This card
does not cover criminal cases or juvenile dependency. Read the court's remote-appearance page before relying on a video
link.

The lawyer signs in, submits, and pays. Keep passwords, card numbers, and CAPTCHA solving with the lawyer. Show the
lawyer the case, the document, the fee, and the service list, then stop on the review screen.
