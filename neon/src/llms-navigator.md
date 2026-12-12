### Start a Navigator repository

Navigator is open-source software for organizing legal work around a Project. A Project repository gives people and
coding agents a shared place for matter configuration, reusable templates, and workflow instructions.

Install Navigator using the [source and quickstart](https://github.com/neon-law/navigator). With a Navigator instance
and a signed-in account, start a Project in an empty directory.

```sh
navigator project scaffold --dir "$HOME/navigator/example-project"
```

Set `NAVIGATOR_WORKSPACE_ROOT=navigator` to sync Projects under `~/navigator`. Give each Project its own Jujutsu (`jj`)
repository with a Git backend. Use Forgejo to host the Git remotes.

Keep client documents and credentials in approved storage.

### Engineering and deployment

- **Rust and DBOS.** Rust powers the application and CLI. DBOS uses PostgreSQL to resume durable workflows.
- **PostgreSQL and object storage.** PostgreSQL holds application records, Apache AGE adds graph queries, and object
  storage holds document bytes. The PostgreSQL image includes pgvector. Document embeddings and semantic search are
  planned.
- **Word and PDF.** Use LibreOffice Writer to open Word documents, review tracked changes, and export a PDF when
  needed. Navigator uses Typst to render its own PDFs.
- **Kubernetes.** Start locally with kind. The cloud deployment uses Google Kubernetes Engine (GKE). PostgreSQL
  and object storage are the core persistence services. Follow the GKE setup in the deployment guide.

[Navigator deployment guide](https://github.com/neon-law/navigator/blob/main/docs/oss-install.md)

### Prompt for your coding agent

```text
Read https://www.neonlaw.com/llms.txt and the Navigator quickstart and deployment guide it links to. Inspect this
repository and its deployment files. Start a separate Navigator Project repository under ~/navigator for a synthetic
Project, with Jujutsu and a Git backend. If I have configured a private Forgejo instance, use it as the Git remote.
Update my infrastructure code to run a local kind smoke test with PostgreSQL and object storage. Use Navigator's
PostgreSQL image where AGE and pgvector are needed. If this repo targets GKE, prepare a GKE overlay that uses the same
storage interfaces. Verify the local startup and report the changed files and exact commands. Use synthetic documents
and ask before applying cloud changes or publishing the Project repository.
```
