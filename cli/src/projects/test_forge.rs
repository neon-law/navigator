//! A loopback Forgejo for the delivery lanes: one bare repository served over
//! Git's own smart HTTP backend, with the review, policy, and Actions routes
//! those lanes read. A review merges when its required check is green, as the
//! governed squash merge does.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use model::forgejo_governance::{Policy, REQUIRED_CHECK_CONTEXT};
use serde_json::{json, Value};
use wiremock::{matchers::any, Mock, MockServer, Request, Respond, ResponseTemplate};

use super::lifecycle::git_text;

/// What the forge answers, which a test can change between commands.
pub(crate) struct State {
    pub(crate) pulls: Vec<Value>,
    /// The required check's status on every head.
    pub(crate) check: &'static str,
    /// The `cd` run's status on every merge commit.
    pub(crate) deployment: &'static str,
    /// How many reads of a review still show it open once its merge is
    /// requested. Zero merges it with the request.
    pub(crate) queued_reads: usize,
}

#[derive(Clone)]
struct Forgejo {
    root: PathBuf,
    repository: String,
    state: Arc<Mutex<State>>,
}

pub(crate) struct TestForge {
    pub(crate) server: MockServer,
    pub(crate) state: Arc<Mutex<State>>,
    pub(crate) bare: PathBuf,
    forgejo: Forgejo,
    dir: tempfile::TempDir,
}

impl TestForge {
    /// Serve an empty `owner/name`. Call only inside `run_in_subprocess`: Git
    /// and Forgejo clients of this process then use this forge's credential.
    pub(crate) async fn start(repository: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let config = root.join("gitconfig");
        std::fs::write(
            &config,
            "[credential]\n\thelper = \"!f() { echo username=synthetic; echo password=fixture-only; }; f\"\n",
        )
        .unwrap();
        std::env::set_var("GIT_CONFIG_GLOBAL", &config);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        std::env::set_var("HOME", &root);
        std::env::remove_var("NAVIGATOR_FORGEJO_ROOT_URL");
        let bare = root.join(format!("{repository}.git"));
        std::fs::create_dir_all(&bare).unwrap();
        git_text(&bare, &["init", "--quiet", "--bare", "-b", "main"]).unwrap();
        for (name, value) in [
            ("uploadpack.allowAnySHA1InWant", "true"),
            ("user.name", "Forge"),
            ("user.email", "forge@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            git_text(&bare, &["config", name, value]).unwrap();
        }
        let state = Arc::new(Mutex::new(State {
            pulls: Vec::new(),
            check: "success",
            deployment: "success",
            queued_reads: 0,
        }));
        let server = MockServer::start().await;
        let forgejo = Forgejo {
            root,
            repository: repository.to_owned(),
            state: state.clone(),
        };
        Mock::given(any())
            .respond_with(forgejo.clone())
            .with_priority(200)
            .mount(&server)
            .await;
        Self {
            server,
            state,
            bare,
            forgejo,
            dir,
        }
    }

    pub(crate) fn remote(&self) -> String {
        format!("{}/{}.git", self.server.uri(), self.forgejo.repository)
    }

    pub(crate) fn main(&self) -> String {
        git_text(&self.bare, &["rev-parse", "refs/heads/main"]).unwrap()
    }

    /// A signing checkout of this repository whose main holds `files`.
    pub(crate) fn checkout(&self, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = self.dir.path().canonicalize().unwrap();
        let key = root.join("signing-key");
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .status()
            .unwrap();
        assert!(made.success());
        let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
        let signers = root.join("signers");
        std::fs::write(&signers, format!("agent@example.com {public}")).unwrap();
        let dir = root.join("workspace").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        git_text(&dir, &["init", "--quiet", "-b", "main"]).unwrap();
        for (name, value) in [
            ("gpg.format", "ssh"),
            ("user.signingkey", key.to_str().unwrap()),
            ("gpg.ssh.allowedSignersFile", signers.to_str().unwrap()),
            ("user.name", "Agent"),
            ("user.email", "agent@example.com"),
            ("commit.gpgsign", "true"),
        ] {
            git_text(&dir, &["config", name, value]).unwrap();
        }
        for (path, contents) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        git_text(&dir, &["add", "-A"]).unwrap();
        git_text(&dir, &["commit", "--quiet", "-m", "Base"]).unwrap();
        git_text(&dir, &["remote", "add", "origin", &self.remote()]).unwrap();
        git_text(&dir, &["push", "--quiet", "-u", "origin", "main"]).unwrap();
        dir
    }

    /// Answer a repository route with a fixed body in place of the default.
    pub(crate) async fn answer(&self, route: &str, status: u16, body: Value) {
        let route = format!("/api/v1/repos/{}{route}", self.forgejo.repository);
        super::test_login::answer(&self.server, "GET", &route, status, body).await;
    }

    /// Merge a review of the pushed `branch`, as an earlier run would have.
    pub(crate) fn land(&self, branch: &str, title: &str) -> String {
        let mut state = self.state.lock().unwrap();
        let request = json!({"head": branch, "base": "main", "title": title, "body": ""});
        let mut pull = self.forgejo.open(&request, state.pulls.len() + 1);
        self.forgejo.merge(&mut pull);
        state.pulls.push(pull);
        self.main()
    }

    /// Put a `git` first on `PATH` that answers a cached credential lookup, so
    /// no test reads a platform keychain. Every other command runs Git itself.
    pub(crate) fn cache_credential(&self) {
        use std::os::unix::fs::PermissionsExt as _;
        let path = std::env::var_os("PATH").unwrap();
        let git = std::env::split_paths(&path)
            .map(|dir| dir.join("git"))
            .find(|git| git.is_file())
            .unwrap();
        let bin = self.dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let host = self.server.address();
        let script = format!(
            "#!/bin/sh\ncase \" $* \" in *\" credential fill \"*) cat >/dev/null\n\
             printf 'protocol=http\\nhost={host}\\nusername=synthetic\\npassword=fixture-only\\n'\n\
             exit 0;; esac\nexec {} \"$@\"\n",
            git.display()
        );
        std::fs::write(bin.join("git"), script).unwrap();
        std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = std::iter::once(bin).chain(std::env::split_paths(&path));
        std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
    }

    /// The titles of the reviews opened here, in order.
    pub(crate) fn titles(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        let title = |pull: &Value| pull["title"].as_str().unwrap().to_owned();
        state.pulls.iter().map(title).collect()
    }
}

/// Bind `code` to `origin` on the live `site`, with no Forgejo team.
pub(crate) async fn bind(site: &MockServer, id: uuid::Uuid, code: &str, origin: &str) {
    use super::test_login::answer;
    let record = json!({
        "code": code, "status": "open", "firm_id": null, "brand": views::brand::BrandKey::Neon.as_str(),
        "repository_remotes": {"origin": origin},
    });
    answer(site, "GET", &format!("/app/api/projects/{id}"), 200, record).await;
    let team = format!("/app/api/project-forgejo-team/{id}");
    answer(site, "GET", &team, 404, json!({})).await;
}

/// Serve one live document of `project` whose slug a test can move. An empty
/// slug is a retired chain: its revisions stay, soft-deleted.
pub(crate) async fn document(
    site: &MockServer,
    project: uuid::Uuid,
    asset: uuid::Uuid,
    slug: &str,
    bytes: &[u8],
) -> Arc<Mutex<String>> {
    let live = Arc::new(Mutex::new(slug.to_owned()));
    document_named(site, project, asset, slug, bytes, live.clone()).await;
    live
}

/// The slug handle of a document the site has not received yet.
pub(crate) const UNFILED: &str = "(unfiled)";

/// [`document`] under a slug handle the test already holds.
pub(crate) async fn document_named(
    site: &MockServer,
    project: uuid::Uuid,
    asset: uuid::Uuid,
    filename: &str,
    bytes: &[u8],
    slug: Arc<Mutex<String>>,
) {
    use wiremock::matchers::{method, path};
    let digest = model::documents::sha256_hex(bytes);
    let byte_size = bytes.len();
    let root = format!("/app/api/projects/{project}/documents");
    for route in ["", "/integrity", "/revisions"] {
        let (live, digest) = (slug.clone(), digest.clone());
        let filename = filename.to_owned();
        Mock::given(method("GET"))
            .and(path(format!("{root}{route}")))
            .respond_with(move |_: &Request| {
                let slug = live.lock().unwrap().clone();
                let absent = slug == UNFILED;
                if absent && route == "/revisions" {
                    return ResponseTemplate::new(404);
                }
                let retired = slug.is_empty().then_some("2026-12-02T00:00:00Z");
                let rows = |row: Value| {
                    if absent || slug.is_empty() {
                        json!([])
                    } else {
                        json!([row])
                    }
                };
                ResponseTemplate::new(200).set_body_json(match route {
                    "" => rows(json!({"id": asset, "byte_size": byte_size, "sha256_hex": digest,
                        "filename": filename, "kind": "memo", "visibility": "internal",
                        "slug": slug, "inserted_at": "2026-12-01T00:00:00Z"})),
                    "/integrity" => json!({"assets": rows(json!({"asset_id": asset, "slug": slug,
                        "exists": true, "recorded_size": byte_size, "size_bytes": byte_size}))}),
                    _ => json!({"kind": "memo", "revisions": [{"version": 1, "asset_id": asset,
                        "created_at": "2026-12-01T00:00:00Z", "sha256": digest, "size_bytes": byte_size,
                        "filename": filename, "visibility": "internal", "operative": true,
                        "deleted_at": retired}]}),
                })
            })
            .mount(site)
            .await;
    }
}

impl Respond for Forgejo {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let path = request.url.path().to_owned();
        match path.strip_prefix(&format!("/api/v1/repos/{}", self.repository)) {
            Some(route) => self.api(request, route.trim_matches('/')),
            None if path.ends_with("/actions/runners/jobs") => {
                ResponseTemplate::new(200).set_body_json(json!([]))
            }
            None if path.starts_with("/api/") => ResponseTemplate::new(404),
            None => self.git(request, &path),
        }
    }
}

impl Forgejo {
    fn repository(&self) -> Value {
        let mut repository = Policy::repository();
        repository["full_name"] = json!(self.repository);
        repository["private"] = json!(true);
        repository["archived"] = json!(false);
        repository["has_actions"] = json!(true);
        repository["permissions"] = json!({"push": true});
        repository
    }

    fn bare(&self, args: &[&str]) -> String {
        let bare = self.root.join(format!("{}.git", self.repository));
        git_text(&bare, args).unwrap_or_default()
    }

    fn api(&self, request: &Request, route: &str) -> ResponseTemplate {
        let mut state = self.state.lock().unwrap();
        let query = |name: &str| {
            let mut pairs = request.url.query_pairs();
            pairs
                .find(|(key, _)| key == name)
                .map(|(_, v)| v.into_owned())
        };
        let policy = Policy::new(REQUIRED_CHECK_CONTEXT).unwrap().branch();
        let parts: Vec<_> = route.split('/').collect();
        let body = match (request.method.as_str(), parts.as_slice()) {
            ("GET", [""]) => self.repository(),
            ("GET", ["branches", "main"]) => {
                json!({"name": "main", "commit": {"id": self.bare(&["rev-parse", "main"])}})
            }
            ("GET", ["branch_protections"]) => json!([policy]),
            ("GET", ["branch_protections", "main"]) => policy,
            ("GET", ["pulls"]) => {
                let merged = query("state").as_deref() == Some("closed");
                state
                    .pulls
                    .iter()
                    .filter(|pull| pull["merged"] == merged)
                    .cloned()
                    .collect()
            }
            ("POST", ["pulls"]) => {
                let pull = self.open(&request.body_json().unwrap(), state.pulls.len() + 1);
                state.pulls.push(pull.clone());
                pull
            }
            ("GET", ["pulls", _, "reviews"]) => {
                return ResponseTemplate::new(200)
                    .insert_header("x-total-count", "0")
                    .set_body_json(json!([]))
            }
            ("GET", ["pulls", number]) => {
                let waiting = state.queued_reads;
                let pull = pull_at(&mut state.pulls, number);
                if pull["queued"] == true && waiting == 0 {
                    self.merge(pull);
                }
                let read = pull.clone();
                if read["queued"] == true {
                    state.queued_reads = waiting.saturating_sub(1);
                }
                read
            }
            ("POST", ["pulls", number, "merge"]) => {
                let waiting = state.queued_reads;
                let pull = pull_at(&mut state.pulls, number);
                if waiting == 0 {
                    self.merge(pull);
                } else {
                    pull["queued"] = json!(true);
                }
                json!({})
            }
            ("GET", ["git", "refs", "pull", number, "head"]) => {
                let head = pull_at(&mut state.pulls, number)["head"]["sha"].clone();
                json!([{"ref": format!("refs/pull/{number}/head"), "object": {"sha": head}}])
            }
            ("GET", ["commits", sha, "status"]) => json!({"sha": sha, "statuses": [
                {"id": 1, "context": REQUIRED_CHECK_CONTEXT, "status": state.check}]}),
            ("GET", ["actions", "runs"]) => json!({"workflow_runs": [{
                "id": 7, "index_in_repo": 7, "commit_sha": query("head_sha"),
                "workflow_id": query("workflow_id"), "event": query("event"),
                "html_url": "https://forge.example.test/runs/7", "status": state.deployment,
            }]}),
            ("GET", ["actions", "tasks"]) => self.tasks(&state.pulls),
            _ => Value::Null,
        };
        let status = if body.is_null() { 404 } else { 200 };
        ResponseTemplate::new(status).set_body_json(body)
    }

    fn open(&self, request: &Value, number: usize) -> Value {
        let head = request["head"].as_str().unwrap();
        json!({
            "number": number, "state": "open", "title": request["title"], "body": request["body"],
            "html_url": format!("https://forge.example.test/pulls/{number}"),
            "head": {"sha": self.bare(&["rev-parse", head]), "ref": head,
                     "repo": {"full_name": self.repository}},
            "base": {"sha": self.bare(&["rev-parse", "main"]), "ref": request["base"]},
            "draft": request["title"].as_str().unwrap().starts_with("WIP: "),
            "merged": false, "mergeable": true,
        })
    }

    /// Squash the review onto main, as the forge's governed merge does.
    fn merge(&self, pull: &mut Value) {
        let tree = format!("{}^{{tree}}", pull["head"]["sha"].as_str().unwrap());
        let title = pull["title"].as_str().unwrap();
        let merge = self.bare(&["commit-tree", &tree, "-p", "main", "-m", title]);
        self.bare(&["update-ref", "refs/heads/main", &merge]);
        pull["merged"] = json!(true);
        pull["queued"] = json!(false);
        pull["state"] = json!("closed");
        pull["merge_commit_sha"] = json!(merge);
    }

    /// One successful job for every head's gate and every merge's deployment.
    fn tasks(&self, pulls: &[Value]) -> Value {
        let job = |sha: &Value, workflow: &str| {
            json!({"name": "job", "status": "success", "head_sha": sha,
                   "workflow_id": workflow, "run_number": 7})
        };
        let mut jobs = vec![job(&json!(self.bare(&["rev-parse", "main"])), "cd.yml")];
        jobs.extend(
            pulls
                .iter()
                .map(|pull| job(&pull["head"]["sha"], "gate.yml")),
        );
        json!({"workflow_runs": jobs})
    }

    /// Git's own CGI answers the smart HTTP protocol.
    fn git(&self, request: &Request, path: &str) -> ResponseTemplate {
        let header = |name: &str| {
            let value = request
                .headers
                .get(name)
                .and_then(|value| value.to_str().ok());
            value.unwrap_or_default().to_owned()
        };
        let mut child = Command::new("git")
            .arg("http-backend")
            .env("GIT_PROJECT_ROOT", &self.root)
            .env("GIT_HTTP_EXPORT_ALL", "1")
            .env("REMOTE_USER", "synthetic")
            .env("PATH_INFO", path)
            .env("REQUEST_METHOD", request.method.as_str())
            .env("QUERY_STRING", request.url.query().unwrap_or_default())
            .env("CONTENT_TYPE", header("content-type"))
            .env("HTTP_CONTENT_ENCODING", header("content-encoding"))
            .env("GIT_PROTOCOL", header("git-protocol"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&request.body)
            .unwrap();
        let output = child.wait_with_output().unwrap().stdout;
        let split = output
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .unwrap();
        let mut response = ResponseTemplate::new(200);
        for line in String::from_utf8_lossy(&output[..split]).lines() {
            let (name, value) = line.split_once(": ").unwrap();
            response = if name == "Status" {
                ResponseTemplate::new(value[..3].parse::<u16>().unwrap())
            } else {
                response.insert_header(name, value)
            };
        }
        response.set_body_bytes(&output[split + 4..])
    }
}

fn pull_at<'a>(pulls: &'a mut [Value], number: &str) -> &'a mut Value {
    &mut pulls[number.parse::<usize>().unwrap() - 1]
}

/// Whether `path` is present at `revision` in `repository`.
pub(crate) fn holds(repository: &Path, revision: &str, path: &str) -> bool {
    git_text(
        repository,
        &["cat-file", "-e", &format!("{revision}:{path}")],
    )
    .is_ok()
}

/// A route the forge does not serve is not found, over its API and over Git.
#[tokio::test]
async fn an_unknown_route_is_not_found() {
    if crate::test_paths::run_in_subprocess(concat!(
        module_path!(),
        "::an_unknown_route_is_not_found"
    )) {
        return;
    }
    let forge = TestForge::start("firm/sample").await;
    for route in ["/api/v1/repos/firm/sample/hooks", "/firm/absent.git/HEAD"] {
        let url = format!("{}{route}", forge.server.uri());
        assert_eq!(reqwest::get(url).await.unwrap().status(), 404, "{route}");
    }
}
