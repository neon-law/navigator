# Document index and semantic search

Navigator keeps one [Document Index](glossary/document-index.md) row for every live document and Communication on a
Project, and cuts each one's text into [Document Passages](glossary/document-passage.md) that a question can find by
meaning. Read the index first, search second, and open a file last.

## Read the index

```bash
navigator project index --json
navigator project index --kind communication --since 2026-01-01 --until 2026-03-31
navigator project index --query 'lease garage'
```

`--json` prints one compact object per document: slug, version, kind, date, page count, and a summary of at most 160
characters. Ten documents take less than 4 KB. A field with nothing to report is left out, and `visibility` appears only
on a client-visible row. `--full` prints whole summaries, key fields, digests, and ids. `--query` keeps rows holding
every word; the words are matched on your machine.

A row marked stale waits for the background job. Ask for a reading, or preview one:

```bash
navigator project index refresh --dry-run
navigator project index refresh
navigator project index refresh --all
```

## Search by meaning

```bash
navigator project search --semantic 'When may the tenant use the parking space?'
navigator project search 'garage' --semantic 'When may the tenant use the parking space?'
```

Each result names the slug, version, page, and a short excerpt. Treat it as a lead and quote from the document itself. A
pattern without `--semantic` searches the local checkout as a regular expression and reports what it could not read.

With both, the search is hybrid and the pattern is read as plain words. Each passage is ranked twice, by meaning and by
words, over at most 50 passages each. Its score is:

```text
1 / (60 + rank by meaning) + 1 / (60 + rank by words)
```

A passage missing from one ranking scores only in the other.

## Choose the models

Every model is off until the Firm turns it on through its [Firm Assumptions](glossary/firm-assumption.md):

| Key | Meaning |
| --- | --- |
| `documents.model_location` | The Vertex AI location that may process document text. Blank turns every model off. |
| `documents.summary_model` | The Gemini model that writes summaries. Blank summarizes by rule on the server. |
| `documents.embedding_model` | The model behind semantic search. Blank turns semantic search off. |
| `documents.embedding_dimensions` | The size of each vector, from 1 to 3,072. |

Calls run in the deployment's own Google Cloud project. OCR and rule-based summaries run inside the web process, and
page images never leave it. Each summary records its summarizer and version. Each vector records its model, version, and
dimensions, and a search reads only the vectors that match the Firm's current choice. After a change of model, rows read
as stale until a refresh.

## How a document is read

A database trigger adds or marks the row stale whenever a document, transcript, or Communication changes, and drops the
passages cut from the old text. The DBOS workflow `DocumentIndexSweep` runs every minute and starts one
`DocumentIndexRead` per requested row. A read takes these steps, each retried up to three times:

1. A PDF with no text layer, or an image, that arrived by email is transcribed with Poppler and Tesseract. The text is
   filed as an internal `transcript` revision. One scan is read at a time, up to 200 pages and 64 MB. A page is read at
   300 dots per inch, or at the resolution that keeps it to 20 megapixels.
2. The text is cut into passages of at most 1,200 characters that overlap by 200 and never cross a page. A
   Communication's quoted history is removed first. The summary, key fields, passages, and vectors are written together.
3. A file that cannot be read keeps its row with the reason and waits for the next refresh.

No step stores document text in the workflow journal. Deleting or retiring a document or Communication removes its row
and vectors in the same transaction.

Reads follow the caller's lens on the Project. A client receives only client-visible rows, and neither a summary nor a
passage drawn from an internal transcript of a shared scan.

## Exact search, not HNSW

Every search is limited to one Project and one lens, so Navigator compares the question with every passage the caller
may read. An HNSW index covers the whole table and applies that limit afterward.

The measurement below uses pgvector 1.0.0 with 20,000 synthetic 768-dimension vectors in 40 Projects, 40 questions, ten
results each, on the pinned PostgreSQL image on an Apple silicon laptop. Recall is the share of the exact ten that the
index also returned. "Iterative" is `hnsw.iterative_scan = strict_order`, which keeps scanning until ten passages pass
the filter.

| Passages the caller may read | Exact p95 | HNSW p95 | HNSW recall | HNSW iterative p95 | HNSW iterative recall |
| --- | --- | --- | --- | --- | --- |
| 5,000 (firm) | 17.6 ms | 2.1 ms | 0.94 | 1.3 ms | 1.00 |
| 1,000 (firm) | 5.5 ms | 1.0 ms | 0.19 | 7.2 ms | 0.85 |
| 500 (client) | 3.9 ms | 1.1 ms | 0.10 | 18.4 ms | 0.82 |
| 369 (firm) | 3.7 ms | 1.0 ms | 0.07 | 17.3 ms | 0.70 |
| 74 (client) | 1.5 ms | 1.4 ms | 0.02 | 58.9 ms | 0.81 |

Exact search never misses a passage and answers within 18 ms at 5,000 passages. HNSW misses support that is in the
record, most of all for the smaller client view, and its index took 19 seconds to build and 78 MB to hold. Exact time
grows with the size of one Project, not the table. Measure again when a Project passes 50,000 passages.
