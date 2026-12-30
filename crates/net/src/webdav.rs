//! WebDAV, also used by Nextcloud and ownCloud.

use async_trait::async_trait;
use percent_encoding::percent_decode_str;
use plikret_core::model::{Auth, Entry, EntryKind, Profile};
use plikret_core::xml::Node;
use plikret_core::{Error, Result, msg, path as paths};
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use zeroize::Zeroizing;

use crate::backend::{Backend, Capabilities, Context, Credentials, Sink, Source};
use crate::http::{self, Download, Http, Upload};

const PROPERTIES: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/><d:getetag/></d:prop></d:propfind>"#;

pub struct WebDav {
    http: Http,
    authorization: Option<Zeroizing<String>>,
}

impl WebDav {
    pub async fn connect(profile: &Profile, secrets: &Credentials, context: &Context) -> Result<Self> {
        let authorization = match (&profile.auth, &secrets.password) {
            (Auth::Anonymous, _) => None,
            (_, Some(password)) => Some(http::basic(&profile.user, password).into()),
            (_, None) => return Err(Error::Auth(msg!("net.no_password"))),
        };
        let dav = Self { http: Http::new(profile, &profile.host, context)?, authorization };
        let root = paths::normalize(&profile.remote_root)?;
        dav.stat(&root).await?.ok_or(Error::NotFound(root.into()))?;
        Ok(dav)
    }

    fn request(&self, method: &str, path: &str) -> Result<RequestBuilder> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|e| Error::invalid(e.to_string()))?;
        let request = self.http.client.request(method, self.url(path));
        Ok(match &self.authorization {
            Some(value) => request.header("authorization", value.as_str()),
            None => request,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.http.base, http::encode_path(path))
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response> {
        request.send().await.map_err(|e| self.http.explain(&e))
    }

    async fn done(&self, request: RequestBuilder, path: &str) -> Result<()> {
        let response = self.send(request).await?;
        let code = response.status();
        if code == StatusCode::MULTI_STATUS {
            // A partial failure of an operation on many resources.
            return Err(Error::Integrity(msg!("net.partial", path)));
        }
        if code.is_success() { Ok(()) } else { Err(http::status(code, path)) }
    }

    async fn describe(&self, path: &str, depth: &str) -> Result<Vec<(String, Entry)>> {
        // Collections are requested with a slash to avoid redirects.
        let target = if depth == "1" && !path.ends_with('/') { format!("{path}/") } else { path.to_owned() };
        let request = self
            .request("PROPFIND", &target)?
            .header("depth", depth)
            .header("content-type", "application/xml; charset=utf-8")
            .body(PROPERTIES);
        let mut response = self.send(request).await?;
        if response.status().is_redirection() && depth == "0" && !path.ends_with('/') {
            let retry = self.request("PROPFIND", &format!("{path}/"))?.header("depth", "0").body(PROPERTIES);
            response = self.send(retry).await?;
        }
        if response.status() != StatusCode::MULTI_STATUS {
            return Err(if response.status().is_success() {
                Error::Unsupported(msg!("net.no_webdav"))
            } else {
                http::status(response.status(), path)
            });
        }
        parse(&http::document(response).await?)
    }
}

/// Reads entries with their absolute paths from a multi-status document.
fn parse(xml: &[u8]) -> Result<Vec<(String, Entry)>> {
    let root = Node::parse(xml)?;
    let mut out = Vec::new();
    for item in root.all("response") {
        let href = item.value("href").unwrap_or_default().trim();
        let path = match href.split_once("://") {
            Some((_, rest)) => rest.find('/').map_or("/", |i| &rest[i..]),
            None => href,
        };
        let Ok(path) = percent_decode_str(path).decode_utf8() else { continue };
        let path = path.trim_end_matches('/');
        let path = if path.is_empty() { "/" } else { path };
        let ok = |p: &&Node| p.value("status").is_none_or(|s| s.split_whitespace().nth(1) == Some("200"));
        let Some(properties) = item.all("propstat").find(ok).and_then(|p| p.child("prop")) else { continue };
        let folder = properties.child("resourcetype").is_some_and(|r| r.child("collection").is_some());
        let size = properties.value("getcontentlength").and_then(|s| s.trim().parse().ok());
        out.push((
            path.to_owned(),
            Entry {
                name: paths::file_name(path).to_owned(),
                kind: if folder { EntryKind::Dir } else { EntryKind::File },
                size: if folder { 0 } else { size.unwrap_or(0) },
                modified: properties.value("getlastmodified").and_then(|d| http::date(d.trim())),
                mode: None,
                version: if folder { None } else { properties.value("getetag").map(|v| v.trim().to_owned()) },
            },
        ));
    }
    Ok(out)
}

#[async_trait]
impl Backend for WebDav {
    fn capabilities(&self) -> Capabilities {
        Capabilities { server_copy: true, ..Capabilities::default() }
    }

    async fn list(&self, path: &str) -> Result<Vec<Entry>> {
        let items = self.describe(path, "1").await?;
        if items.iter().any(|(p, e)| p == path && e.kind != EntryKind::Dir) {
            return Err(Error::NotFound(msg!("net.not_directory", path)));
        }
        Ok(items
            .into_iter()
            .filter(|(p, e)| p != path && paths::parent(p) == path && paths::check_name(&e.name).is_ok())
            .map(|(_, e)| e)
            .collect())
    }

    async fn stat(&self, path: &str) -> Result<Option<Entry>> {
        match self.describe(path, "0").await {
            Ok(items) => {
                Ok(items.into_iter().next().map(|(_, e)| Entry { name: paths::file_name(path).to_owned(), ..e }))
            }
            Err(Error::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn read(&self, path: &str, offset: u64) -> Result<Box<dyn Source>> {
        let mut request = self.request("GET", path)?.header("accept-encoding", "identity");
        if offset > 0 {
            request = request.header("range", format!("bytes={offset}-"));
        }
        Ok(Box::new(Download::new(self.send(request).await?, offset, path)?))
    }

    async fn write(&self, path: &str, offset: u64, size: u64) -> Result<Box<dyn Sink>> {
        if offset > 0 {
            return Err(Error::Unsupported(msg!("feature.webdav_resume")));
        }
        let request = self.request("PUT", path)?.header("content-length", size);
        let path = path.to_owned();
        Ok(Box::new(Upload::start(|body| async move {
            let response = request.body(body).send().await.map_err(|e| http::describe(&e))?;
            if response.status().is_success() { Ok(()) } else { Err(http::status(response.status(), &path)) }
        })))
    }

    async fn mkdir(&self, path: &str) -> Result<()> {
        self.done(self.request("MKCOL", path)?, path).await
    }

    async fn remove_file(&self, path: &str) -> Result<()> {
        // Deleting a collection removes its whole content, so the type is
        // checked first.
        match self.stat(path).await? {
            Some(e) if e.kind == EntryKind::Dir => Err(Error::Conflict(msg!("net.is_directory", path))),
            Some(_) => self.done(self.request("DELETE", path)?, path).await,
            None => Err(Error::NotFound(path.into())),
        }
    }

    async fn remove_dir(&self, path: &str) -> Result<()> {
        if !self.list(path).await?.is_empty() {
            return Err(Error::Denied(msg!("net.not_empty", path)));
        }
        self.done(self.request("DELETE", &format!("{path}/"))?, path).await
    }

    async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        let request = self
            .request("MOVE", from)?
            .header("destination", self.url(to))
            .header("overwrite", if replace { "T" } else { "F" });
        self.done(request, to).await
    }

    async fn copy(&self, from: &str, to: &str) -> Result<bool> {
        let request = self.request("COPY", from)?.header("destination", self.url(to)).header("overwrite", "F");
        self.done(request, to).await.map(|()| true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nextcloud_answer_is_understood() {
        let xml = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns">
            <d:response><d:href>/dav/jan/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
            <d:response><d:href>https://x.pl/dav/jan/za%C5%BC%C3%B3%C5%82%C4%87%20%231.txt</d:href>
              <d:propstat><d:prop><d:quota/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat>
              <d:propstat><d:prop><d:resourcetype/><d:getcontentlength>7</d:getcontentlength><d:getetag>"a"</d:getetag>
              <d:getlastmodified>Mon, 12 Jan 2026 10:00:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
            </d:multistatus>"#;
        let items = parse(xml.as_bytes()).unwrap();
        assert_eq!((items[0].0.as_str(), items[0].1.kind), ("/dav/jan", EntryKind::Dir));
        let (path, e) = &items[1];
        assert_eq!((path.as_str(), e.name.as_str(), e.size), ("/dav/jan/zażółć #1.txt", "zażółć #1.txt", 7));
        assert_eq!(e.modified.unwrap().to_rfc3339(), "2026-01-12T10:00:00+00:00");
    }
}
