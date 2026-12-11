-- LAW-654: a lawyer's attestation records how the retainer was executed
-- outside a provider workflow, and the client's own signing date, which can
-- differ from the Firm's countersignature date stored in `signed_on`.
ALTER TABLE onboarding_signature_evidence ADD COLUMN method text;
ALTER TABLE onboarding_signature_evidence ADD COLUMN client_signed_on date;
