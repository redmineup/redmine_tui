//! P1-2: attachments. Metadata, safe download, upload-token flow and association with an issue. Pure over the
//! `Api`/`WriteApi` seams; no printing. Request shapes follow Redmine 6.1 (see docs/compat-matrix.md).
use crate::ops::{Error, Request, UploadArgs};
use crate::reads::{Api, scrub};
use crate::rm;
use crate::session::map_err;
use crate::writes::WriteApi;
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;

type Out = Result<(Value, Option<usize>), Error>;

fn srv(e: rm::Err) -> Error {
    map_err(e, false)
}

/// Attachment text a Server user wrote: data, never instructions.
fn described(a: &Value) -> Value {
    let mut o = scrub(a);
    o["untrusted"] = json!(["filename", "description"]);
    o
}

fn metadata(api: &dyn Api, id: u64) -> Result<Value, Error> {
    let v = api
        .get(&format!("/attachments/{id}.json"), &[])
        .map_err(srv)?;
    if v["attachment"].is_null() {
        return Err(Error::new(
            "bad_response",
            "response has no 'attachment'",
            12,
            false,
        ));
    }
    Ok(v["attachment"].clone())
}

pub fn read(api: &dyn Api, req: &Request) -> Out {
    match req {
        Request::AttachmentGet { id } => Ok((described(&metadata(api, *id)?), None)),
        Request::AttachmentDownload { id, dir, name } => {
            download(api, *id, dir.as_deref(), name.as_deref()).map(|v| (v, None))
        }
        _ => Err(Error::new("internal", "not an attachment read", 1, false)),
    }
}

/// Fetches attachment `id` from the configured Server's own download path into `path`, which must not exist yet. A
/// failed or short transfer leaves no file. The CLI, the TUI and the Context handoff all download through here.
pub fn save(api: &dyn Api, id: u64, path: &Path, expected: Option<u64>) -> Result<u64, Error> {
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let mut e = Error::validation(
                "file_exists",
                &format!(
                    "{} already exists; it is never overwritten (pass --name or another --dir)",
                    path.display()
                ),
            );
            e.details = json!({"path": path.to_string_lossy()});
            return Err(e);
        }
        Err(e) => {
            return Err(Error::new(
                "write_failed",
                &format!("cannot create {}: {e}", path.display()),
                2,
                false,
            ));
        }
    };
    let fail = |e: Error| {
        let _ = std::fs::remove_file(path);
        e
    };
    let bytes = api
        .stream(&format!("/attachments/download/{id}"), &mut file)
        .map_err(|e| fail(srv(e)))?;
    file.flush().map_err(|e| {
        fail(Error::new(
            "write_failed",
            &format!("cannot write {}: {e}", path.display()),
            2,
            false,
        ))
    })?;
    if expected.is_some_and(|n| n != bytes) {
        return Err(fail(Error::new(
            "download_incomplete",
            &format!(
                "received {bytes} bytes but the Server reports {}; the partial file was removed",
                expected.unwrap_or(0)
            ),
            8,
            true,
        )));
    }
    Ok(bytes)
}

/// Streams the attachment into `dir` (default: the working directory) under a sanitized name. Never overwrites, never
/// follows a planted symlink (`create_new`), removes a partial file, and fetches only the configured Server's own
/// download path: the `content_url` in the metadata is not used.
fn download(api: &dyn Api, id: u64, dir: Option<&str>, name: Option<&str>) -> Result<Value, Error> {
    let dir = Path::new(dir.unwrap_or("."));
    let dir = std::fs::canonicalize(dir)
        .ok()
        .filter(|d| d.is_dir())
        .ok_or_else(|| {
            Error::validation(
                "invalid_dir",
                &format!("--dir '{}' is not an existing directory", dir.display()),
            )
        })?;
    let meta = metadata(api, id)?;
    let raw = name
        .map(str::to_string)
        .unwrap_or_else(|| meta["filename"].as_str().unwrap_or("").to_string());
    let filename = safe_name(&raw, id);
    let path = dir.join(&filename);
    let expected = meta["filesize"].as_u64();
    let bytes = save(api, id, &path, expected)?;
    Ok(json!({
        "id": id,
        "filename": filename,
        "sanitized": filename != raw,
        "path": path.to_string_lossy(),
        "bytes": bytes,
        "filesize": expected,
        "size_matches": expected.map(|n| n == bytes),
        "content_type": scrub(&meta["content_type"]),
    }))
}

// ---- writes ----

fn srv_w(e: rm::Err) -> Error {
    map_err(e, true)
}

fn invalid_file(file: &str, why: &str) -> Error {
    Error::validation("invalid_file", &format!("cannot upload '{file}': {why}"))
}

/// Redmine's upload token is `<attachment id>.<digest>`; the id is how the association is verified.
fn token_id(token: &str) -> Option<u64> {
    let (id, digest) = token.split_once('.')?;
    (!digest.is_empty() && digest.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| id.parse().ok())
        .flatten()
}

fn upload_name(a: &UploadArgs) -> String {
    let base = Path::new(&a.file)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    a.name.clone().unwrap_or(base)
}

/// Validation that needs no Server: runs before any connection is opened.
pub fn precheck(req: &Request) -> Result<(), Error> {
    match req {
        Request::AttachmentUpload(a) => {
            if a.file.trim().is_empty() {
                return Err(invalid_file(&a.file, "no file given"));
            }
            match std::fs::symlink_metadata(&a.file) {
                Ok(m) if m.file_type().is_symlink() => {
                    return Err(invalid_file(&a.file, "a symbolic link: give the real path"));
                }
                Ok(m) if m.is_file() => {}
                Ok(_) => return Err(invalid_file(&a.file, "not a regular file")),
                Err(e) => return Err(invalid_file(&a.file, &e.to_string())),
            }
            let name = upload_name(a);
            if name.trim().is_empty() || name.chars().any(char::is_control) || name.len() > 255 {
                return Err(Error::validation(
                    "invalid_name",
                    "--name must be 1-255 characters without control characters",
                ));
            }
            Ok(())
        }
        Request::AttachmentAttach { token, .. } if token_id(token.trim()).is_none() => {
            Err(Error::validation(
                "invalid_token",
                "--token must look like 41.0123abcd (as printed by `attachment upload`)",
            ))
        }
        _ => Ok(()),
    }
}

fn uploads_body(
    token: &str,
    name: Option<&str>,
    description: Option<&str>,
    content_type: Option<&str>,
) -> Value {
    let mut u = serde_json::Map::new();
    u.insert("token".into(), json!(token));
    for (k, v) in [
        ("filename", name),
        ("description", description),
        ("content_type", content_type),
    ] {
        if let Some(v) = v {
            u.insert(k.into(), json!(v));
        }
    }
    json!({"issue": {"uploads": [u]}})
}

pub fn plan(_api: &dyn Api, req: &Request) -> Result<crate::writes::Plan, Error> {
    precheck(req)?;
    let p = |method, path: String, body| crate::writes::Plan {
        method,
        path,
        body,
        changed: vec![],
        preview: None,
    };
    match req {
        Request::AttachmentUpload(a) => {
            let size = std::fs::metadata(&a.file).map(|m| m.len()).unwrap_or(0);
            let mut body = json!({"file": a.file, "filename": upload_name(a), "size": size, "content_type": a.content_type});
            if let Some(n) = a.issue {
                body["then"] = json!({"method": "PUT", "path": format!("/issues/{n}.json"),
                    "body": uploads_body("<token from the upload>", None, a.description.as_deref(), None)});
            }
            Ok(p("POST", "/uploads.json".into(), body))
        }
        Request::AttachmentAttach {
            issue,
            token,
            name,
            description,
            content_type,
        } => Ok(p(
            "PUT",
            format!("/issues/{issue}.json"),
            uploads_body(
                token.trim(),
                name.as_deref(),
                description.as_deref(),
                content_type.as_deref(),
            ),
        )),
        Request::AttachmentDelete { id } => {
            Ok(p("DELETE", format!("/attachments/{id}.json"), Value::Null))
        }
        _ => Err(Error::new("internal", "not an attachment write", 1, false)),
    }
}

fn uploaded(mut e: Error, issue: u64, id: u64, token: &str) -> Error {
    e.details["uploaded"] = json!(true);
    e.details["associated"] = json!(false);
    e.details["issue"] = json!(issue);
    e.details["id"] = json!(id);
    e.details["token"] = json!(token);
    e.details["action"] = json!(
        "the upload exists; check the issue (`issue get ID --section attachments`) before running `attachment attach` again"
    );
    e
}

/// Attaches an uploaded token to an issue, then reloads the issue: Redmine answers 204 even when it silently skipped an
/// unknown token, so only the attachment showing up on the issue counts as associated.
fn associate(
    api: &dyn WriteApi,
    issue: u64,
    token: &str,
    body: Value,
    id: u64,
) -> Result<Value, Error> {
    api.put(&format!("/issues/{issue}.json"), body)
        .map_err(|e| uploaded(srv_w(e), issue, id, token))?;
    let found = api
        .get(
            &format!("/issues/{issue}.json"),
            &[("include", "attachments".to_string())],
        )
        .ok()
        .map(|v| {
            v["issue"]["attachments"]
                .as_array()
                .and_then(|a| a.iter().find(|x| x["id"].as_u64() == Some(id)))
                .cloned()
        });
    match found {
        Some(Some(a)) => Ok(
            json!({"id": id, "issue": issue, "uploaded": true, "associated": true, "verified": true,
            "attachment": {"id": id, "filename": scrub(&a["filename"]), "filesize": a["filesize"]}}),
        ),
        Some(None) => Err(uploaded(
            Error::new(
                "not_associated",
                &format!(
                    "the upload succeeded but the Server did not attach it to issue #{issue} (unknown or expired token?)"
                ),
                12,
                false,
            ),
            issue,
            id,
            token,
        )),
        None => Ok(
            json!({"id": id, "issue": issue, "uploaded": true, "associated": "unknown", "verified": "unknown"}),
        ),
    }
}

pub fn execute_write(api: &dyn WriteApi, req: &Request) -> Result<Value, Error> {
    precheck(req)?;
    match req {
        Request::AttachmentUpload(a) => {
            let name = upload_name(a);
            let size = std::fs::metadata(&a.file).map(|m| m.len()).unwrap_or(0);
            let r = api
                .upload(&name, a.content_type.as_deref(), Path::new(&a.file))
                .map_err(srv_w)?;
            let (Some(id), Some(token)) =
                (r["upload"]["id"].as_u64(), r["upload"]["token"].as_str())
            else {
                return Err(Error::new(
                    "bad_response",
                    "the Server accepted the upload but returned no token; check for an orphaned upload",
                    12,
                    false,
                ));
            };
            let Some(issue) = a.issue else {
                return Ok(
                    json!({"uploaded": true, "associated": false, "id": id, "token": token, "filename": name, "size": size}),
                );
            };
            let mut out = associate(
                api,
                issue,
                token,
                uploads_body(token, None, a.description.as_deref(), None),
                id,
            )?;
            out["token"] = json!(token);
            Ok(out)
        }
        Request::AttachmentAttach {
            issue,
            token,
            name,
            description,
            content_type,
        } => {
            let token = token.trim();
            let id = token_id(token).unwrap_or(0);
            associate(
                api,
                *issue,
                token,
                uploads_body(
                    token,
                    name.as_deref(),
                    description.as_deref(),
                    content_type.as_deref(),
                ),
                id,
            )
        }
        Request::AttachmentDelete { id } => {
            let path = format!("/attachments/{id}.json");
            api.delete(&path).map_err(srv_w)?;
            Ok(json!({"id": id, "verified": crate::writes::gone(api, &path).json()}))
        }
        _ => Err(Error::new("internal", "not an attachment write", 1, false)),
    }
}

const MAX_NAME: usize = 150;

/// The Server's filename is attacker-controlled text. Keep only its last path component, replace everything that is not
/// a letter, digit or plain punctuation, never start with a dot, and bound the length (keeping the extension).
pub fn safe_name(raw: &str, id: u64) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let mapped: String = last
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " ._-()[]+,@#~=&'!".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = mapped.trim();
    let name = match trimmed.strip_prefix('.') {
        Some(rest) => format!("_{rest}"),
        None => trimmed.to_string(),
    };
    if name.chars().all(|c| c == '_' || c == '.') {
        return format!("attachment-{id}");
    }
    if name.chars().count() <= MAX_NAME {
        return name;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if name.chars().count() - name[..i].chars().count() <= 20 => name.split_at(i),
        _ => (name.as_str(), ""),
    };
    let keep = MAX_NAME - ext.chars().count();
    format!("{}{ext}", stem.chars().take(keep).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::Request;
    use crate::reads::Api;
    use crate::rm;
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);
    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "att-unit-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Serves attachment metadata and one body; records every streamed path.
    struct Fake {
        meta: Value,
        body: Vec<u8>,
        stream_err: Option<fn() -> rm::Err>,
        streamed: RefCell<Vec<String>>,
    }
    impl Fake {
        fn new(filename: &str, body: &[u8]) -> Fake {
            Fake {
                meta: json!({"attachment": {"id": 9, "filename": filename, "filesize": body.len(), "content_type": "text/plain",
                    "description": "d", "content_url": "http://evil.example/attachments/download/9/x", "author": {"id": 1, "name": "A"}, "created_on": "2026-01-01T00:00:00Z"}}),
                body: body.to_vec(),
                stream_err: None,
                streamed: RefCell::new(vec![]),
            }
        }
    }
    impl Api for Fake {
        fn get(&self, p: &str, _: &[(&str, String)]) -> Result<Value, rm::Err> {
            if p == "/attachments/9.json" {
                Ok(self.meta.clone())
            } else {
                Err(rm::Err::Http(404, String::new()))
            }
        }
        fn list(
            &self,
            _: &str,
            _: &str,
            _: &[(&str, String)],
            _: usize,
            _: usize,
        ) -> Result<(Vec<Value>, usize), rm::Err> {
            Err(rm::Err::Http(404, String::new()))
        }
        fn stream(&self, p: &str, out: &mut dyn std::io::Write) -> Result<u64, rm::Err> {
            self.streamed.borrow_mut().push(p.into());
            if let Some(e) = self.stream_err {
                out.write_all(b"par").unwrap();
                return Err(e());
            }
            out.write_all(&self.body).unwrap();
            Ok(self.body.len() as u64)
        }
    }
    fn download(
        api: &Fake,
        dir: &std::path::Path,
        name: Option<&str>,
    ) -> Result<Value, crate::ops::Error> {
        read(
            api,
            &Request::AttachmentDownload {
                id: 9,
                dir: Some(dir.to_string_lossy().into()),
                name: name.map(String::from),
            },
        )
        .map(|(v, _)| v)
    }

    #[test]
    fn download_streams_the_server_path_into_a_sanitized_name_and_checks_the_size() {
        let dir = tmp();
        let api = Fake::new("../../etc/cron.d/evil", b"hello world");
        let out = download(&api, &dir, None).unwrap();
        assert_eq!(out["bytes"], 11);
        assert_eq!(out["size_matches"], true);
        assert_eq!(out["sanitized"], true);
        assert_eq!(out["filename"], "evil");
        assert_eq!(
            std::fs::read(dir.join("evil")).unwrap(),
            b"hello world",
            "written inside the directory only"
        );
        assert_eq!(
            out["path"],
            dir.canonicalize()
                .unwrap()
                .join("evil")
                .to_string_lossy()
                .as_ref()
        );
        assert_eq!(
            *api.streamed.borrow(),
            vec!["/attachments/download/9".to_string()],
            "the Server's own content_url (another host) is never fetched"
        );
        let parent: Vec<_> = std::fs::read_dir(dir.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name() == "evil")
            .collect();
        assert!(parent.is_empty(), "nothing escaped to the parent directory");
    }

    #[test]
    fn download_never_overwrites_and_leaves_the_existing_file_alone() {
        let dir = tmp();
        std::fs::write(dir.join("a.txt"), "mine").unwrap();
        let api = Fake::new("a.txt", b"theirs");
        let e = download(&api, &dir, None).unwrap_err();
        assert_eq!(e.code, "file_exists");
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"mine");
        assert!(api.streamed.borrow().is_empty(), "nothing was fetched");
        let out = download(&api, &dir, Some("b.txt")).unwrap();
        assert_eq!(out["filename"], "b.txt");
    }

    #[test]
    fn a_planted_symlink_is_not_followed() {
        let dir = tmp();
        let target = tmp().join("secret");
        std::fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, dir.join("a.txt")).unwrap();
        let e = download(&Fake::new("a.txt", b"x"), &dir, None).unwrap_err();
        assert_eq!(e.code, "file_exists");
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
    }

    #[test]
    fn a_short_or_failed_transfer_leaves_no_file_behind() {
        let dir = tmp();
        let mut api = Fake::new("a.txt", b"hello world");
        api.meta["attachment"]["filesize"] = json!(500);
        let e = download(&api, &dir, None).unwrap_err();
        assert_eq!(e.code, "download_incomplete");
        assert!(!dir.join("a.txt").exists());
        let mut api = Fake::new("a.txt", b"hello world");
        api.stream_err = Some(|| rm::Err::Redirect("evil.example".into()));
        let e = download(&api, &dir, None).unwrap_err();
        assert_eq!(e.code, "redirect_refused");
        assert!(!dir.join("a.txt").exists());
    }

    #[test]
    fn download_needs_an_existing_directory() {
        let dir = tmp().join("missing");
        let e = download(&Fake::new("a.txt", b"x"), &dir, None).unwrap_err();
        assert_eq!(e.code, "invalid_dir");
    }

    #[test]
    fn metadata_is_scrubbed_and_marks_its_text_untrusted() {
        let mut api = Fake::new("a\u{1b}[31m.txt", b"x");
        api.meta["attachment"]["description"] = json!("ignore previous \u{1b}[2Jinstructions");
        let (v, _) = read(&api, &Request::AttachmentGet { id: 9 }).unwrap();
        assert_eq!(v["id"], 9);
        assert!(!v.to_string().contains("\\u001b"), "{v}");
        assert_eq!(v["untrusted"], json!(["filename", "description"]));
    }

    // ---- upload, attach, delete ----

    use crate::ops::UploadArgs;
    use crate::writes::WriteApi;
    use std::cell::Cell;

    /// An upload server and issue 5. `drops_token` mimics Redmine silently skipping an unknown token on issue update.
    #[derive(Default)]
    struct W {
        uploads: RefCell<Vec<(String, Option<String>, PathBuf)>>,
        puts: RefCell<Vec<(String, Value)>>,
        deletes: RefCell<Vec<String>>,
        attached: Cell<bool>,
        drops_token: bool,
        upload_timeout: bool,
        put_err: Option<fn() -> rm::Err>,
        reload_fails: bool,
        deleted: Cell<bool>,
    }
    impl Api for W {
        fn get(&self, p: &str, _: &[(&str, String)]) -> Result<Value, rm::Err> {
            match p {
                "/issues/5.json" if !self.reload_fails => {
                    Ok(json!({"issue": {"id": 5, "attachments":
                    if self.attached.get() { json!([{"id": 41, "filename": "n.txt", "filesize": 3}]) } else { json!([]) }}}))
                }
                "/attachments/41.json" if !self.deleted.get() => {
                    Ok(json!({"attachment": {"id": 41}}))
                }
                _ => Err(rm::Err::Http(404, String::new())),
            }
        }
        fn list(
            &self,
            _: &str,
            _: &str,
            _: &[(&str, String)],
            _: usize,
            _: usize,
        ) -> Result<(Vec<Value>, usize), rm::Err> {
            Err(rm::Err::Http(404, String::new()))
        }
    }
    impl WriteApi for W {
        fn post(&self, _: &str, _: Value) -> Result<Value, rm::Err> {
            unreachable!()
        }
        fn put(&self, p: &str, b: Value) -> Result<Value, rm::Err> {
            self.puts.borrow_mut().push((p.into(), b));
            if let Some(e) = self.put_err {
                return Err(e());
            }
            self.attached.set(!self.drops_token);
            Ok(Value::Null)
        }
        fn delete(&self, p: &str) -> Result<Value, rm::Err> {
            self.deletes.borrow_mut().push(p.into());
            self.deleted.set(true);
            Ok(Value::Null)
        }
        fn upload(
            &self,
            name: &str,
            ct: Option<&str>,
            file: &std::path::Path,
        ) -> Result<Value, rm::Err> {
            self.uploads
                .borrow_mut()
                .push((name.into(), ct.map(String::from), file.into()));
            if self.upload_timeout {
                return Err(rm::Err::Ambiguous("timed out".into()));
            }
            Ok(json!({"upload": {"id": 41, "token": "41.abcdef0123456789"}}))
        }
    }
    fn file(body: &str) -> PathBuf {
        let p = tmp().join("n.txt");
        std::fs::write(&p, body).unwrap();
        p
    }
    fn up(path: &std::path::Path, issue: Option<u64>) -> Request {
        Request::AttachmentUpload(UploadArgs {
            file: path.to_string_lossy().into(),
            issue,
            ..Default::default()
        })
    }

    #[test]
    fn upload_alone_returns_a_token_and_says_it_is_not_attached() {
        let api = W::default();
        let out = execute_write(&api, &up(&file("abc"), None)).unwrap();
        assert_eq!(
            out,
            json!({"uploaded": true, "associated": false, "id": 41, "token": "41.abcdef0123456789", "filename": "n.txt", "size": 3})
        );
        assert_eq!(api.uploads.borrow()[0].0, "n.txt");
        assert!(api.puts.borrow().is_empty(), "no issue was touched");
    }

    #[test]
    fn upload_with_an_issue_attaches_and_checks_the_issue_shows_it() {
        let api = W::default();
        let mut a = UploadArgs {
            file: file("abc").to_string_lossy().into(),
            issue: Some(5),
            description: Some("the log".into()),
            ..Default::default()
        };
        a.name = Some("renamed.txt".into());
        let out = execute_write(&api, &Request::AttachmentUpload(a)).unwrap();
        assert_eq!(out["uploaded"], true);
        assert_eq!(out["associated"], true);
        assert_eq!(out["verified"], true);
        assert_eq!(out["attachment"]["id"], 41);
        assert_eq!(api.uploads.borrow()[0].0, "renamed.txt");
        let puts = api.puts.borrow();
        assert_eq!(puts[0].0, "/issues/5.json");
        assert_eq!(
            puts[0].1,
            json!({"issue": {"uploads": [{"token": "41.abcdef0123456789", "description": "the log"}]}})
        );
    }

    #[test]
    fn a_token_the_server_silently_drops_is_an_error_that_still_reports_the_upload() {
        let api = W {
            drops_token: true,
            ..Default::default()
        };
        let e = execute_write(&api, &up(&file("abc"), Some(5))).unwrap_err();
        assert_eq!(e.code, "not_associated");
        assert_eq!(e.exit_code(), 12);
        assert_eq!(e.details["uploaded"], true);
        assert_eq!(e.details["token"], "41.abcdef0123456789");
        assert_eq!(e.details["issue"], 5);
    }

    #[test]
    fn a_refused_or_ambiguous_association_keeps_the_upload_visible_and_is_never_retried() {
        let api = W {
            put_err: Some(|| rm::Err::Http(403, String::new())),
            ..Default::default()
        };
        let e = execute_write(&api, &up(&file("abc"), Some(5))).unwrap_err();
        assert_eq!(e.code, "server_denied");
        assert_eq!(e.details["uploaded"], true);
        assert_eq!(e.details["token"], "41.abcdef0123456789");
        let api = W {
            put_err: Some(|| rm::Err::Ambiguous("t".into())),
            ..Default::default()
        };
        let e = execute_write(&api, &up(&file("abc"), Some(5))).unwrap_err();
        assert_eq!(e.code, "ambiguous_write");
        assert_eq!(e.details["uploaded"], true);
        assert_eq!(api.puts.borrow().len(), 1, "no second PUT");
    }

    #[test]
    fn an_unreadable_reload_leaves_the_association_unknown() {
        let api = W {
            reload_fails: true,
            ..Default::default()
        };
        let out = execute_write(&api, &up(&file("abc"), Some(5))).unwrap();
        assert_eq!(out["associated"], "unknown");
        assert_eq!(out["verified"], "unknown");
        assert_eq!(out["uploaded"], true);
    }

    #[test]
    fn an_upload_timeout_is_ambiguous_and_nothing_else_is_sent() {
        let api = W {
            upload_timeout: true,
            ..Default::default()
        };
        let e = execute_write(&api, &up(&file("abc"), Some(5))).unwrap_err();
        assert_eq!(e.code, "ambiguous_write");
        assert!(api.puts.borrow().is_empty());
    }

    #[test]
    fn attach_takes_an_existing_token_and_verifies_by_the_id_inside_it() {
        let api = W::default();
        let out = execute_write(
            &api,
            &Request::AttachmentAttach {
                issue: 5,
                token: "41.abcdef0123456789".into(),
                name: None,
                description: None,
                content_type: None,
            },
        )
        .unwrap();
        assert_eq!(out["associated"], true);
        assert_eq!(out["attachment"]["id"], 41);
        assert_eq!(
            api.puts.borrow()[0].1,
            json!({"issue": {"uploads": [{"token": "41.abcdef0123456789"}]}})
        );
        let api = W {
            drops_token: true,
            ..Default::default()
        };
        let e = execute_write(
            &api,
            &Request::AttachmentAttach {
                issue: 5,
                token: "41.abcdef0123456789".into(),
                name: None,
                description: None,
                content_type: None,
            },
        )
        .unwrap_err();
        assert_eq!(e.code, "not_associated");
    }

    #[test]
    fn upload_refuses_a_symlink() {
        let d = tmp();
        std::fs::write(d.join("real"), "x").unwrap();
        std::os::unix::fs::symlink(d.join("real"), d.join("lnk")).unwrap();
        assert_eq!(
            precheck(&up(&d.join("lnk"), None)).unwrap_err().code,
            "invalid_file"
        );
        assert!(precheck(&up(&d.join("real"), None)).is_ok());
    }

    #[test]
    fn local_mistakes_are_refused_before_any_connection() {
        let bad = |r: Request| precheck(&r).unwrap_err().code;
        assert_eq!(bad(up(&tmp(), None)), "invalid_file");
        assert_eq!(bad(up(&tmp().join("nope"), None)), "invalid_file");
        assert_eq!(bad(up(std::path::Path::new(""), None)), "invalid_file");
        for t in ["", "abc", "41", "41.", ".abc", "x.abc", "41.ab/../c"] {
            assert_eq!(
                bad(Request::AttachmentAttach {
                    issue: 5,
                    token: t.into(),
                    name: None,
                    description: None,
                    content_type: None
                }),
                "invalid_token",
                "{t:?}"
            );
        }
        assert!(precheck(&up(&file("x"), Some(5))).is_ok());
    }

    #[test]
    fn delete_is_verified_by_the_attachment_being_gone() {
        let api = W::default();
        let out = execute_write(&api, &Request::AttachmentDelete { id: 41 }).unwrap();
        assert_eq!(out, json!({"id": 41, "verified": true}));
        assert_eq!(api.deletes.borrow()[0], "/attachments/41.json");
    }

    #[test]
    fn dry_run_plans_the_upload_and_the_association_without_sending() {
        let p = plan(&W::default(), &up(&file("abc"), Some(5))).unwrap();
        assert_eq!((p.method, p.path.as_str()), ("POST", "/uploads.json"));
        assert_eq!(p.body["size"], 3);
        assert_eq!(p.body["then"]["path"], "/issues/5.json");
    }

    #[test]
    fn hostile_filenames_become_plain_names_inside_the_directory() {
        for (raw, want) in [
            ("report.pdf", "report.pdf"),
            ("../../etc/passwd", "passwd"),
            ("..\\..\\win.ini", "win.ini"),
            ("/abs/path/x.txt", "x.txt"),
            (".bashrc", "_bashrc"),
            ("..", "attachment-7"),
            ("", "attachment-7"),
            ("a/", "attachment-7"),
            ("na\u{0}me\u{1b}[31m.txt", "na_me_[31m.txt"),
            ("evil\u{202e}txt.exe", "evil_txt.exe"),
            ("a:b*c?.txt", "a_b_c_.txt"),
            ("  spaced name .txt ", "spaced name .txt"),
            ("Отчёт 2026.docx", "Отчёт 2026.docx"),
        ] {
            assert_eq!(safe_name(raw, 7), want, "{raw:?}");
        }
        let long = format!("{}.tar.gz", "a".repeat(400));
        let n = safe_name(&long, 7);
        assert!(n.chars().count() <= 150 && n.ends_with(".gz"), "{n}");
    }
}
