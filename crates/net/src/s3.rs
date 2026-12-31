//! Object storage compatible with Amazon S3.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use plikret_core::model::{Entry, EntryKind, Profile};
use plikret_core::xml::{Node, escape};
use plikret_core::{Error, Result, msg, path as paths};
use reqwest::{Method, Response, StatusCode};
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;
use zeroize::Zeroizing;

use crate::backend::{Backend, Capabilities, Context, Credentials, Part, Sink, Source};
use crate::http::{self, Download, Http, encode, encode_path};

const PART: u64 = 8 * 1024 * 1024;
const MAX_PARTS: u64 = 10_000;
/// Parts of one file sent at the same time; bounds memory of a transfer.
const PARALLEL_PARTS: usize = 3;
/// Largest object copied by a single request.
const MAX_COPY: u64 = 5 * 1024 * 1024 * 1024;

/// Length of all parts but the last one. It depends only on the size of the
/// file, so an interrupted upload continues with the same division.
fn part_length(size: u64) -> u64 {
    PART.max(size.div_ceil(MAX_PARTS))
}

struct Client {
    http: Http,
    /// Path placed before every key, empty for host-style addresses.
    prefix: String,
    bucket: String,
    region: String,
    key: String,
    secret: Zeroizing<String>,
}

pub struct S3(Arc<Client>);

type Query<'a> = &'a [(&'a str, &'a str)];
type Headers<'a> = &'a [(&'a str, String)];

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    // HMAC accepts keys of any length.
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key) else { return Vec::new() };
    mac.update(data.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn canonical_query(query: &[(String, String)]) -> String {
    let mut pairs: Vec<_> = query.iter().map(|(k, v)| (encode(k), encode(v))).collect();
    pairs.sort();
    pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
}

/// Values needed to sign one request.
struct Signer<'a> {
    region: &'a str,
    secret: &'a str,
    time: DateTime<Utc>,
}

impl Signer<'_> {
    fn stamp(&self) -> String {
        self.time.format("%Y%m%dT%H%M%SZ").to_string()
    }

    fn scope(&self) -> String {
        format!("{}/{}/s3/aws4_request", self.time.format("%Y%m%d"), self.region)
    }

    /// Returns names of signed headers and the signature.
    fn sign(
        &self,
        method: &str,
        path: &str,
        query: &str,
        headers: &[(String, String)],
        payload: &str,
    ) -> (String, String) {
        let mut headers = headers.to_vec();
        headers.sort();
        let names = headers.iter().map(|h| h.0.as_str()).collect::<Vec<_>>().join(";");
        let lines: String = headers.iter().map(|(k, v)| format!("{k}:{}\n", v.trim())).collect();
        let request = format!("{method}\n{path}\n{query}\n{lines}\n{names}\n{payload}");
        let text = format!(
            "AWS4-HMAC-SHA256\n{}\n{}\n{}",
            self.stamp(),
            self.scope(),
            hex::encode(Sha256::digest(request.as_bytes()))
        );
        let date = hmac(format!("AWS4{}", self.secret).as_bytes(), &self.time.format("%Y%m%d").to_string());
        let key = hmac(&hmac(&hmac(&date, self.region), "s3"), "aws4_request");
        (names, hex::encode(hmac(&key, &text)))
    }
}

impl Client {
    fn path(&self, key: &str) -> String {
        format!("{}/{}", self.prefix, encode_path(key))
    }

    async fn send(
        &self,
        method: Method,
        key: &str,
        query: Query<'_>,
        extra: Headers<'_>,
        body: Bytes,
    ) -> Result<Response> {
        let signer = Signer { region: &self.region, secret: &self.secret, time: Utc::now() };
        let payload = if body.len() > 1024 * 1024 {
            // Hashing a large part would block other transfers.
            let data = body.clone();
            tokio::task::spawn_blocking(move || hex::encode(Sha256::digest(&data)))
                .await
                .map_err(|_| Error::Cancelled)?
        } else {
            hex::encode(Sha256::digest(&body))
        };
        let path = self.path(key);
        let query: Vec<_> = query.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        let query = canonical_query(&query);
        let mut headers = vec![
            ("host".to_owned(), self.http.authority().to_owned()),
            ("x-amz-content-sha256".to_owned(), payload.clone()),
            ("x-amz-date".to_owned(), signer.stamp()),
        ];
        headers.extend(extra.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
        let (names, signature) = signer.sign(method.as_str(), &path, &query, &headers, &payload);
        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={names}, Signature={signature}",
            self.key,
            signer.scope()
        );
        let url = format!("{}{path}{}{query}", self.http.base, if query.is_empty() { "" } else { "?" });
        let mut request = self.http.client.request(method, url).header("authorization", authorization);
        for (name, value) in headers.iter().filter(|h| h.0 != "host") {
            request = request.header(name, value);
        }
        request.body(body).send().await.map_err(|e| self.http.explain(&e))
    }

    async fn checked(
        &self,
        method: Method,
        key: &str,
        query: Query<'_>,
        extra: Headers<'_>,
        body: Bytes,
    ) -> Result<Response> {
        let response = self.send(method, key, query, extra, body).await?;
        if response.status().is_success() {
            return Ok(response);
        }
        let code = response.status();
        let text = http::document(response).await.unwrap_or_default();
        Err(explain(code, &text, key))
    }

    /// Sends a request whose failure may be reported in a successful answer.
    async fn xml(&self, method: Method, key: &str, query: Query<'_>, extra: Headers<'_>, body: Bytes) -> Result<Node> {
        let text = http::document(self.checked(method, key, query, extra, body).await?).await?;
        let node = Node::parse(&text)?;
        if node.name == "Error" {
            return Err(explain(StatusCode::INTERNAL_SERVER_ERROR, &text, key));
        }
        Ok(node)
    }

    async fn head(&self, key: &str) -> Result<Option<Entry>> {
        let response = self.send(Method::HEAD, key, &[], &[], Bytes::new()).await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(http::status(response.status(), key));
        }
        let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok());
        Ok(Some(Entry {
            name: paths::file_name(key).to_owned(),
            kind: EntryKind::File,
            size: header("content-length").and_then(|s| s.parse().ok()).unwrap_or(0),
            modified: header("last-modified").and_then(http::date),
            mode: None,
            version: header("etag").map(str::to_owned),
        }))
    }

    async fn page(&self, prefix: &str, delimiter: &str, limit: &str, token: Option<&str>) -> Result<Node> {
        let mut query = vec![("list-type", "2"), ("prefix", prefix), ("max-keys", limit), ("encoding-type", "url")];
        if !delimiter.is_empty() {
            query.push(("delimiter", delimiter));
        }
        if let Some(token) = token {
            query.push(("continuation-token", token));
        }
        self.xml(Method::GET, "", &query, &[], Bytes::new()).await
    }

    /// Starts an upload in parts and returns its identifier.
    async fn begin(&self, key: &str) -> Result<String> {
        let node = self.xml(Method::POST, key, &[("uploads", "")], &[], Bytes::new()).await?;
        node.value("UploadId").map(str::to_owned).ok_or_else(|| Error::Integrity(msg!("net.no_upload_id")))
    }

    async fn delete(&self, key: &str) -> Result<()> {
        self.checked(Method::DELETE, key, &[], &[], Bytes::new()).await.map(|_| ())
    }

    async fn copy(&self, from: &str, to: &str) -> Result<()> {
        let source = format!("/{}/{}", encode(&self.bucket), encode_path(from));
        self.xml(Method::PUT, to, &[], &[("x-amz-copy-source", source)], Bytes::new()).await.map(|_| ())
    }
}

fn explain(code: StatusCode, xml: &[u8], key: &str) -> Error {
    let node = Node::parse(xml).ok();
    let value = |name: &str| node.as_ref().and_then(|n| n.value(name)).unwrap_or_default().to_owned();
    match value("Code").as_str() {
        "" => http::status(code, key),
        "InvalidAccessKeyId" | "SignatureDoesNotMatch" | "ExpiredToken" => Error::Auth(value("Message").into()),
        "NoSuchKey" | "NoSuchBucket" | "NoSuchUpload" => Error::NotFound(format!("{key}: {}", value("Message")).into()),
        "AccessDenied" => Error::Denied(key.into()),
        "PermanentRedirect" | "AuthorizationHeaderMalformed" => {
            Error::invalid(msg!("net.region", text = value("Message")))
        }
        _ if code.is_server_error() || code == StatusCode::TOO_MANY_REQUESTS => {
            Error::Connection(value("Message").into())
        }
        _ => Error::Denied(format!("{key}: {}", value("Message")).into()),
    }
}

/// Object keys do not start with a slash.
fn key(path: &str) -> &str {
    path.trim_start_matches('/')
}

fn folder(name: String) -> Entry {
    Entry { name, kind: EntryKind::Dir, size: 0, modified: None, mode: None, version: None }
}

impl S3 {
    pub async fn connect(profile: &Profile, secrets: &Credentials, context: &Context) -> Result<Self> {
        let bucket = profile.s3.bucket.clone();
        let secret = secrets.password.clone().ok_or_else(|| Error::Auth(msg!("net.no_secret")))?;
        let host = if profile.s3.path_style { profile.host.clone() } else { format!("{bucket}.{}", profile.host) };
        let region = if profile.s3.region.is_empty() { "us-east-1".into() } else { profile.s3.region.clone() };
        let client = Client {
            http: Http::new(profile, &host, context)?,
            prefix: if profile.s3.path_style { format!("/{}", encode(&bucket)) } else { String::new() },
            bucket,
            region,
            key: profile.user.clone(),
            secret,
        };
        client.page("", "/", "1", None).await?;
        Ok(Self(Arc::new(client)))
    }
}

#[async_trait]
impl Backend for S3 {
    fn capabilities(&self) -> Capabilities {
        Capabilities { atomic_upload: true, resume_parts: true, server_copy: true, ..Capabilities::default() }
    }

    async fn list(&self, path: &str) -> Result<Vec<Entry>> {
        let prefix = if path == "/" { String::new() } else { format!("{}/", key(path)) };
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        let mut exists = path == "/";
        loop {
            let page = self.0.page(&prefix, "/", "1000", token.as_deref()).await?;
            let decode = |text: &str| {
                percent_encoding::percent_decode_str(&text.replace('+', " "))
                    .decode_utf8()
                    .ok()
                    .map(std::borrow::Cow::into_owned)
            };
            for item in page.all("Contents") {
                exists = true;
                let Some(name) = item.value("Key").and_then(decode) else { continue };
                let Some(name) = name.strip_prefix(&prefix).filter(|n| !n.is_empty()) else { continue };
                out.push(Entry {
                    kind: if paths::check_name(name).is_ok() { EntryKind::File } else { EntryKind::Other },
                    name: name.to_owned(),
                    size: item.value("Size").and_then(|s| s.parse().ok()).unwrap_or(0),
                    modified: item.value("LastModified").and_then(http::date),
                    mode: None,
                    version: item.value("ETag").map(str::to_owned),
                });
            }
            for item in page.all("CommonPrefixes") {
                exists = true;
                let Some(name) = item.value("Prefix").and_then(decode) else { continue };
                let Some(name) = name.strip_prefix(&prefix) else { continue };
                let name = name.trim_end_matches('/');
                if paths::check_name(name).is_ok() {
                    out.push(folder(name.to_owned()));
                }
            }
            token = page.value("NextContinuationToken").map(str::to_owned);
            if token.is_none() || page.value("IsTruncated") != Some("true") {
                break;
            }
        }
        if exists { Ok(out) } else { Err(Error::NotFound(path.into())) }
    }

    async fn stat(&self, path: &str) -> Result<Option<Entry>> {
        let name = paths::file_name(path).to_owned();
        if path == "/" {
            return Ok(Some(folder(name)));
        }
        if let Some(entry) = self.0.head(key(path)).await? {
            return Ok(Some(entry));
        }
        let page = self.0.page(&format!("{}/", key(path)), "", "1", None).await?;
        Ok(page.child("Contents").is_some().then(|| folder(name)))
    }

    async fn read(&self, path: &str, offset: u64) -> Result<Box<dyn Source>> {
        let range = [("range", format!("bytes={offset}-"))];
        let response =
            self.0.checked(Method::GET, key(path), &[], &range[..usize::from(offset > 0)], Bytes::new()).await?;
        Ok(Box::new(Download::new(response, offset, path)?))
    }

    async fn write(&self, path: &str, offset: u64, size: u64) -> Result<Box<dyn Sink>> {
        if offset > 0 {
            return Err(Error::Unsupported(msg!("feature.s3_resume")));
        }
        Ok(Box::new(ObjectSink::new(self.0.clone(), key(path), size)))
    }

    async fn begin_parts(&self, path: &str, size: u64) -> Result<Option<String>> {
        if size <= part_length(size) { Ok(None) } else { self.0.begin(key(path)).await.map(Some) }
    }

    async fn parts(&self, path: &str, upload: &str, size: u64) -> Result<Vec<Part>> {
        let (length, mut marker, mut found) = (part_length(size), String::new(), Vec::new());
        loop {
            let mut query = vec![("uploadId", upload)];
            if !marker.is_empty() {
                query.push(("part-number-marker", &marker));
            }
            let page = self.0.xml(Method::GET, key(path), &query, &[], Bytes::new()).await?;
            for part in page.all("Part") {
                let number = |name: &str| part.value(name).and_then(|v| v.parse::<u64>().ok());
                if let (Some(n), Some(length), Some(tag)) = (number("PartNumber"), number("Size"), part.value("ETag")) {
                    found.push(Part { number: n as u32, length, tag: tag.to_owned() });
                }
            }
            match page.value("NextPartNumberMarker") {
                Some(next) if page.value("IsTruncated") == Some("true") && next != marker => {
                    next.clone_into(&mut marker)
                }
                _ => break,
            }
        }
        found.sort_by_key(|p| p.number);
        // Parts are sent in parallel, so one of the last ones may be missing.
        let last = size.div_ceil(length);
        let fits = |(i, p): &(usize, Part)| {
            let number = *i as u64 + 1;
            let expected = if number == last { size - (last - 1) * length } else { length };
            u64::from(p.number) == number && p.length == expected
        };
        Ok(found.into_iter().enumerate().take_while(fits).map(|(_, p)| p).collect())
    }

    async fn write_parts(&self, path: &str, upload: &str, done: Vec<Part>, size: u64) -> Result<Box<dyn Sink>> {
        let mut sink = ObjectSink::new(self.0.clone(), key(path), size);
        (sink.upload, sink.kept) = (Some(upload.to_owned()), true);
        sink.next = done.len() as u32 + 1;
        sink.done = done.into_iter().map(|p| (p.number, p.tag)).collect();
        Ok(Box::new(sink))
    }

    async fn abort_parts(&self, path: &str, upload: &str) -> Result<()> {
        match self.0.checked(Method::DELETE, key(path), &[("uploadId", upload)], &[], Bytes::new()).await {
            Err(Error::NotFound(_)) => Ok(()),
            other => other.map(|_| ()),
        }
    }

    async fn mkdir(&self, path: &str) -> Result<()> {
        self.0.checked(Method::PUT, &format!("{}/", key(path)), &[], &[], Bytes::new()).await.map(|_| ())
    }

    async fn remove_file(&self, path: &str) -> Result<()> {
        self.0.delete(key(path)).await
    }

    async fn remove_dir(&self, path: &str) -> Result<()> {
        if !self.list(path).await?.is_empty() {
            return Err(Error::Denied(msg!("net.not_empty", path)));
        }
        self.0.delete(&format!("{}/", key(path))).await
    }

    async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        let Some(source) = self.0.head(key(from)).await? else {
            return Err(match self.stat(from).await? {
                Some(_) => Error::Unsupported(msg!("feature.s3_rename")),
                None => Error::NotFound(from.into()),
            });
        };
        if !replace && self.stat(to).await?.is_some() {
            return Err(Error::Conflict(msg!("transfer.exists", path = to)));
        }
        if source.size > MAX_COPY {
            return Err(Error::Unsupported(msg!("feature.s3_large_rename")));
        }
        self.0.copy(key(from), key(to)).await?;
        self.0.delete(key(from)).await
    }

    async fn copy(&self, from: &str, to: &str) -> Result<bool> {
        match self.0.head(key(from)).await? {
            Some(e) if e.size <= MAX_COPY => self.0.copy(key(from), key(to)).await.map(|()| true),
            Some(_) => Ok(false),
            None => Err(Error::NotFound(from.into())),
        }
    }

    async fn presign(&self, path: &str, valid: Duration) -> Result<String> {
        let c = &self.0;
        if valid.is_zero() || valid > Duration::from_secs(7 * 24 * 3600) {
            return Err(Error::invalid(msg!("net.link_limit")));
        }
        let signer = Signer { region: &c.region, secret: &c.secret, time: Utc::now() };
        let object = c.path(key(path));
        let query = canonical_query(&[
            ("X-Amz-Algorithm".into(), "AWS4-HMAC-SHA256".into()),
            ("X-Amz-Credential".into(), format!("{}/{}", c.key, signer.scope())),
            ("X-Amz-Date".into(), signer.stamp()),
            ("X-Amz-Expires".into(), valid.as_secs().to_string()),
            ("X-Amz-SignedHeaders".into(), "host".into()),
        ]);
        let host = [("host".to_owned(), c.http.authority().to_owned())];
        let (_, signature) = signer.sign("GET", &object, &query, &host, "UNSIGNED-PAYLOAD");
        Ok(format!("{}{object}?{query}&X-Amz-Signature={signature}", c.http.base))
    }
}

/// Small objects use one request, larger ones are sent in parts. The object
/// becomes visible only after the last request.
struct ObjectSink {
    client: Arc<Client>,
    key: String,
    part: usize,
    buffer: BytesMut,
    upload: Option<String>,
    /// Confirmed parts stay on the server when the upload is interrupted.
    kept: bool,
    tasks: JoinSet<Result<(u32, String)>>,
    done: Vec<(u32, String)>,
    next: u32,
}

impl ObjectSink {
    fn new(client: Arc<Client>, key: &str, size: u64) -> Self {
        let part = part_length(size) as usize;
        Self {
            client,
            key: key.to_owned(),
            part,
            buffer: BytesMut::with_capacity(part.min(size as usize)),
            upload: None,
            kept: false,
            tasks: JoinSet::new(),
            done: Vec::new(),
            next: 1,
        }
    }

    async fn collect(&mut self) -> Result<()> {
        if let Some(result) = self.tasks.join_next().await {
            self.done.push(result.map_err(|_| Error::Cancelled)??);
        }
        Ok(())
    }

    async fn send_part(&mut self, data: Bytes) -> Result<()> {
        let id = match &self.upload {
            Some(id) => id.clone(),
            None => self.upload.insert(self.client.begin(&self.key).await?).clone(),
        };
        while self.tasks.len() >= PARALLEL_PARTS {
            self.collect().await?;
        }
        let (client, key, number) = (self.client.clone(), self.key.clone(), self.next);
        self.next += 1;
        self.tasks.spawn(async move {
            let text = number.to_string();
            let query = [("partNumber", text.as_str()), ("uploadId", id.as_str())];
            let mut attempt = 0;
            let response = loop {
                match client.checked(Method::PUT, &key, &query, &[], data.clone()).await {
                    Err(e) if e.is_transient() && attempt < 3 => {
                        attempt += 1;
                        tokio::time::sleep(Duration::from_millis(500 << attempt)).await;
                    }
                    other => break other?,
                }
            };
            let tag = response.headers().get("etag").and_then(|v| v.to_str().ok());
            Ok((number, tag.ok_or_else(|| Error::Integrity(msg!("net.no_part_tag")))?.to_owned()))
        });
        Ok(())
    }
}

#[async_trait]
impl Sink for ObjectSink {
    async fn write(&mut self, mut data: Bytes) -> Result<()> {
        while !data.is_empty() {
            // A full buffer is sent only when more data exists, so an object
            // of exactly one part still uses a single request.
            if self.buffer.len() == self.part {
                let full = std::mem::replace(&mut self.buffer, BytesMut::with_capacity(self.part)).freeze();
                self.send_part(full).await?;
            }
            let take = data.len().min(self.part - self.buffer.len());
            self.buffer.extend_from_slice(&data.split_to(take));
        }
        Ok(())
    }

    /// Every request carries a digest that the server checks before storing.
    async fn finish(mut self: Box<Self>) -> Result<bool> {
        let rest = std::mem::take(&mut self.buffer).freeze();
        if self.upload.is_none() {
            self.client.checked(Method::PUT, &self.key, &[], &[], rest).await?;
            return Ok(true);
        }
        // All parts may have been confirmed before the connection was lost.
        if !rest.is_empty() {
            self.send_part(rest).await?;
        }
        while !self.tasks.is_empty() {
            self.collect().await?;
        }
        self.done.sort();
        let parts: String = self
            .done
            .iter()
            .map(|(n, tag)| format!("<Part><PartNumber>{n}</PartNumber><ETag>{}</ETag></Part>", escape(tag)))
            .collect();
        let body = format!("<CompleteMultipartUpload>{parts}</CompleteMultipartUpload>");
        let id = self.upload.clone().unwrap_or_default();
        self.client.xml(Method::POST, &self.key, &[("uploadId", &id)], &[], body.into()).await?;
        self.upload = None;
        Ok(true)
    }
}

impl Drop for ObjectSink {
    /// Unfinished parts are invisible but would still be billed.
    fn drop(&mut self) {
        self.tasks.abort_all();
        if self.kept {
            return;
        }
        if let (Some(id), Ok(runtime)) = (self.upload.take(), tokio::runtime::Handle::try_current()) {
            let (client, key) = (self.client.clone(), std::mem::take(&mut self.key));
            runtime.spawn(async move {
                client.checked(Method::DELETE, &key, &[("uploadId", &id)], &[], Bytes::new()).await.map(|_| ())
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Example published in the Amazon S3 documentation of Signature Version 4.
    #[test]
    fn signature_matches_the_published_example() {
        let signer = Signer {
            region: "us-east-1",
            secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            time: DateTime::parse_from_rfc3339("2013-05-24T00:00:00Z").unwrap().with_timezone(&Utc),
        };
        let query = canonical_query(&[
            ("X-Amz-Algorithm".into(), "AWS4-HMAC-SHA256".into()),
            ("X-Amz-Credential".into(), format!("AKIAIOSFODNN7EXAMPLE/{}", signer.scope())),
            ("X-Amz-Date".into(), signer.stamp()),
            ("X-Amz-Expires".into(), "86400".into()),
            ("X-Amz-SignedHeaders".into(), "host".into()),
        ]);
        let host = [("host".to_owned(), "examplebucket.s3.amazonaws.com".to_owned())];
        let (names, signature) = signer.sign("GET", "/test.txt", &query, &host, "UNSIGNED-PAYLOAD");
        assert_eq!(names, "host");
        assert_eq!(signature, "aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404");
    }
}
