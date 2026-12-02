ALTER TABLE matter_invoice ADD COLUMN invoice_document_id UUID UNIQUE REFERENCES asset(id) ON DELETE SET NULL;
ALTER TABLE matter_invoice ADD COLUMN invoice_number TEXT CHECK (invoice_number IS NULL OR length(btrim(invoice_number)) BETWEEN 1 AND 200);
ALTER TABLE matter_invoice ADD CONSTRAINT matter_invoice_document_kind CHECK (invoice_document_id IS NULL OR (source <> 'stripe' AND invoice_number IS NOT NULL AND invoice_document_id IS DISTINCT FROM receipt_document_id));
