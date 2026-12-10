use std::{
    collections::{BTreeMap, HashSet},
    fmt,
};

use http::{HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use url::Url;

/// Headers controlled by the engine or with their own field in [`Context`].
const RESERVED_HEADERS: [&str; 16] = [
    "accept-encoding",
    "connection",
    "content-length",
    "cookie",
    "expect",
    "host",
    "if-range",
    "keep-alive",
    "proxy-authorization",
    "proxy-connection",
    "range",
    "referer",
    "te",
    "transfer-encoding",
    "upgrade",
    "user-agent",
];

/// Maximum items in an [`AddBatch`]. The message size limit also applies.
pub const MAX_BATCH: usize = 200;

/// # Resends
///
/// The response can be lost after the app accepts the request, and then the
/// browser sends it again. That is why [`AddDownload`], [`AddMedia`], and each item
/// of [`AddBatch`] have an `id`: a random lowercase UUID, created once per user
/// request and repeated in every resend.
///
/// The app must store the `id` with the download, in the same transaction, and
/// answer `Ok` without creating another one when it already exists, even after a
/// restart or after the download finished or was removed from the list. Only the
/// `id` is compared: in a resend, cookies and other context data may change.
/// A request answered with an error does not take up the `id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Request {
    Ping,
    AddDownload(AddDownload),
    AddMedia(AddMedia),
    /// The expected response is [`Response::Batch`].
    AddBatch(AddBatch),
    /// Shows the main window.
    ShowApp,
    /// Video qualities of a page, through yt-dlp. The expected response is
    /// [`Response::Formats`].
    InspectPage(InspectPage),
    /// Opens the app's "Add" dialog with the URL, to pick quality, final
    /// format, and folder before downloading.
    OpenAdd(OpenAdd),
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenAdd {
    pub url: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectPage {
    pub url: String,
}

/// A quality offered by [`Response::Formats`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageFormat {
    pub label: String,
    /// Selector to send back in [`AddMedia::format`].
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Likely file format, such as "MP4" or "M4A".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddDownload {
    /// Identifies the request, not the file. See [`Request`].
    pub id: String,
    pub url: String,
    /// Type guessed by the browser. It is only a category hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<FileKind>,
    #[serde(flatten)]
    pub context: Context,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileKind {
    Video,
    Audio,
    Image,
    Document,
    Archive,
    Program,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddBatch {
    /// From 1 to [`MAX_BATCH`] items, with distinct `id`s. One invalid item invalidates the whole batch.
    pub items: Vec<AddDownload>,
    /// Name of the group where the items appear together, up to [`MAX_GROUP_NAME`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Same UUID in every part of a batch larger than [`MAX_BATCH`], so they land
    /// in the same group. Only valid with `group`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_key: Option<String>,
}

/// Characters accepted in [`AddBatch::group`].
pub const MAX_GROUP_NAME: usize = 200;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddMedia {
    /// Identifies the request, not the file. See [`Request`].
    pub id: String,
    /// Manifest URL.
    pub url: String,
    pub kind: MediaKind,
    /// Only with [`MediaKind::Page`]: a selector from [`Response::Formats`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Group of the batch the media belongs to, as in [`AddBatch::group`].
    /// Always comes with `group_key`, so it lands in the other items' group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_key: Option<String>,
    /// Only with [`MediaKind::Page`]: final format, one of [`MEDIA_OUTPUTS`].
    /// Without a value, the app settings default applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// The user already chose in the browser (or asked to download directly): the
    /// app does not open the "Add" dialog and queues the request.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chosen: bool,
    #[serde(flatten)]
    pub context: Context,
}

/// Final formats accepted in [`AddMedia::output`]: the same as
/// `aidm_media::PAGE_OUTPUTS`. Any other value is refused.
pub const MEDIA_OUTPUTS: [&str; 6] = ["auto", "mp4", "mkv", "m4a", "mp3", "opus"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaKind {
    Hls,
    Dash,
    /// Video page downloaded by yt-dlp.
    Page,
}

/// Browser context, to repeat the authenticated request.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Context {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub referrer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<String>,
    /// Ready `Cookie` header value, valid only for the request URL.
    /// Must not be sent to another origin on a redirect.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cookies: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_title: Option<String>,
    /// Relative folder inside the destination folder, with up to
    /// [`MAX_SUBFOLDER_DEPTH`] levels separated by `/`. Never absolute nor with `..`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subfolder: Option<String>,
}

/// Levels accepted in [`Context::subfolder`].
pub const MAX_SUBFOLDER_DEPTH: usize = 3;

/// Each level is a plain name, valid on all three systems.
fn valid_subfolder(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    path.chars().count() <= 200
        && parts.len() <= MAX_SUBFOLDER_DEPTH
        && parts.iter().all(|part| {
            !part.trim().is_empty()
                && !matches!(*part, "." | "..")
                && part.trim_end_matches([' ', '.']) == *part
                && !part.contains(|c: char| {
                    c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                })
        })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum Response {
    Ok,
    Error {
        message: String,
    },
    /// One result per item, in request order.
    Batch {
        results: Vec<ItemResult>,
    },
    Formats {
        title: String,
        formats: Vec<PageFormat>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ItemResult {
    Ok,
    Error { message: String },
}

impl Response {
    pub fn error(message: impl fmt::Display) -> Self {
        Self::Error {
            message: message.to_string(),
        }
    }
}

/// Messages do not include the received values, which may be secret.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidRequest {
    #[error("invalid request identifier")]
    Id,
    #[error("the batch has repeated identifiers")]
    DuplicateId,
    #[error("invalid URL: only http and https are accepted")]
    Url,
    #[error("invalid referrer page")]
    Referrer,
    #[error("invalid or disallowed header")]
    Header,
    #[error("invalid file name")]
    FileName,
    #[error("invalid page title")]
    PageTitle,
    #[error("the batch must have from 1 to {MAX_BATCH} items")]
    BatchSize,
    #[error("invalid video format")]
    Format,
    #[error("invalid final format")]
    Output,
    #[error("invalid subfolder")]
    Subfolder,
    #[error("invalid group")]
    Group,
}

impl Request {
    /// The client and the server already validate. Call it directly only for
    /// data that did not go through them.
    pub fn validate(&self) -> Result<(), InvalidRequest> {
        match self {
            Self::Ping | Self::ShowApp => Ok(()),
            Self::AddDownload(request) => {
                validate_item(&request.id, &request.url, &request.context)
            }
            Self::AddMedia(request) => {
                validate_item(&request.id, &request.url, &request.context)?;
                let (name, key) = (request.group.as_deref(), request.group_key.as_deref());
                if name.is_some() != key.is_some() {
                    return Err(InvalidRequest::Group);
                }
                validate_group(name, key)?;
                if let Some(output) = &request.output
                    && (request.kind != MediaKind::Page
                        || !MEDIA_OUTPUTS.contains(&output.as_str()))
                {
                    return Err(InvalidRequest::Output);
                }
                match (&request.kind, &request.format) {
                    (MediaKind::Page, Some(format)) if is_format(format) => Ok(()),
                    (MediaKind::Hls | MediaKind::Dash, None) => Ok(()),
                    _ => Err(InvalidRequest::Format),
                }
            }
            Self::InspectPage(InspectPage { url }) | Self::OpenAdd(OpenAdd { url }) => {
                if is_http_url(url) {
                    Ok(())
                } else {
                    Err(InvalidRequest::Url)
                }
            }
            Self::AddBatch(batch) => {
                if batch.items.is_empty() || batch.items.len() > MAX_BATCH {
                    return Err(InvalidRequest::BatchSize);
                }
                validate_group(batch.group.as_deref(), batch.group_key.as_deref())?;
                let mut ids = HashSet::new();
                batch.items.iter().try_for_each(|item| {
                    validate_item(&item.id, &item.url, &item.context)?;
                    if ids.insert(&item.id) {
                        Ok(())
                    } else {
                        Err(InvalidRequest::DuplicateId)
                    }
                })
            }
        }
    }
}

/// Name without control characters and up to [`MAX_GROUP_NAME`]; the key, a UUID,
/// is only valid with a name.
fn validate_group(name: Option<&str>, key: Option<&str>) -> Result<(), InvalidRequest> {
    if name.is_some_and(|name| {
        name.trim().is_empty()
            || name.chars().count() > MAX_GROUP_NAME
            || name.contains(char::is_control)
    }) || key.is_some_and(|key| name.is_none() || !is_uuid(key))
    {
        return Err(InvalidRequest::Group);
    }
    Ok(())
}

fn validate_item(id: &str, url: &str, context: &Context) -> Result<(), InvalidRequest> {
    if !is_uuid(id) {
        return Err(InvalidRequest::Id);
    }
    if !is_http_url(url) {
        return Err(InvalidRequest::Url);
    }
    context.validate()
}

impl Context {
    fn validate(&self) -> Result<(), InvalidRequest> {
        if self.referrer.as_deref().is_some_and(|r| !is_http_url(r)) {
            return Err(InvalidRequest::Referrer);
        }
        for value in [&self.user_agent, &self.cookies].into_iter().flatten() {
            validate_header_value(value)?;
        }
        for (name, value) in &self.headers {
            let name =
                HeaderName::from_bytes(name.as_bytes()).map_err(|_| InvalidRequest::Header)?;
            if RESERVED_HEADERS.contains(&name.as_str()) {
                return Err(InvalidRequest::Header);
            }
            validate_header_value(value)?;
        }
        if self.file_name.as_deref().is_some_and(|name| {
            matches!(name.trim(), "" | "." | "..")
                || name.contains(|c: char| matches!(c, '/' | '\\') || c.is_control())
        }) {
            return Err(InvalidRequest::FileName);
        }
        if self
            .page_title
            .as_deref()
            .is_some_and(|title| title.contains(char::is_control))
        {
            return Err(InvalidRequest::PageTitle);
        }
        if self
            .subfolder
            .as_deref()
            .is_some_and(|path| !valid_subfolder(path))
        {
            return Err(InvalidRequest::Subfolder);
        }
        Ok(())
    }
}

fn validate_header_value(value: &str) -> Result<(), InvalidRequest> {
    HeaderValue::from_bytes(value.as_bytes())
        .map(drop)
        .map_err(|_| InvalidRequest::Header)
}

/// yt-dlp selector: never an option, only selector characters.
fn is_format(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/[]=<>*_.-!?^$:,".contains(&b))
}

/// Only the lowercase canonical form, so a plain text comparison is enough.
fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// `Url::parse` silently drops CR, LF, and tab, hence the separate check.
fn is_http_url(value: &str) -> bool {
    !value.contains(char::is_control)
        && Url::parse(value)
            .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
}

/// Only the host is shown: path and query may contain tokens.
fn debug_host(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| "invalid".into())
}

impl fmt::Debug for AddDownload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AddDownload")
            .field("id", &self.id)
            .field("host", &debug_host(&self.url))
            .field("context", &self.context)
            .finish()
    }
}

impl fmt::Debug for InspectPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InspectPage")
            .field("host", &debug_host(&self.url))
            .finish()
    }
}

impl fmt::Debug for OpenAdd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAdd")
            .field("host", &debug_host(&self.url))
            .finish()
    }
}

impl fmt::Debug for AddMedia {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AddMedia")
            .field("id", &self.id)
            .field("host", &debug_host(&self.url))
            .field("kind", &self.kind)
            .field("group", &self.group)
            .field("output", &self.output)
            .field("chosen", &self.chosen)
            .field("context", &self.context)
            .finish()
    }
}

impl fmt::Debug for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context")
            .field("has_cookies", &self.cookies.is_some())
            .field("headers", &self.headers.keys())
            .field("file_name", &self.file_name)
            .field("subfolder", &self.subfolder)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ID: &str = "0b7c1f52-6d0e-4c5e-9a39-5f1d2c3b4a59";

    fn download(mut value: serde_json::Value) -> Request {
        value["type"] = "addDownload".into();
        if value.get("id").is_none() {
            value["id"] = ID.into();
        }
        if value.get("url").is_none() {
            value["url"] = "https://example.com/a.zip?token=secret".into();
        }
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn json_format() {
        let request = Request::AddMedia(AddMedia {
            id: ID.into(),
            url: "https://example.com/v.m3u8".into(),
            kind: MediaKind::Hls,
            format: None,
            group: None,
            group_key: None,
            output: None,
            chosen: false,
            context: Context {
                user_agent: Some("UA".into()),
                file_name: Some("v.mp4".into()),
                ..Context::default()
            },
        });
        let json = json!({
            "type": "addMedia",
            "id": ID,
            "url": "https://example.com/v.m3u8",
            "kind": "hls",
            "userAgent": "UA",
            "fileName": "v.mp4",
        });
        assert_eq!(serde_json::to_value(&request).unwrap(), json);
        assert_eq!(serde_json::from_value::<Request>(json).unwrap(), request);
        assert_eq!(json!(Request::Ping), json!({"type": "ping"}));
        assert_eq!(json!(Response::Ok), json!({"status": "ok"}));
        assert_eq!(
            json!(Response::error("x")),
            json!({"status": "error", "message": "x"})
        );
    }

    #[test]
    fn batch_and_kind() {
        let item = |i: usize| {
            json!({
                "id": format!("{i:08x}-6d0e-4c5e-9a39-5f1d2c3b4a59"),
                "url": "https://example.com/a.zip",
                "kind": "archive",
            })
        };
        let items = |count| (0..count).map(item).collect::<Vec<_>>();
        let batch = |items: Vec<serde_json::Value>| {
            serde_json::from_value::<Request>(json!({"type": "addBatch", "items": items})).unwrap()
        };
        let request = batch(items(1));
        let Request::AddBatch(inner) = &request else {
            panic!("{request:?}")
        };
        assert_eq!(inner.items[0].kind, Some(FileKind::Archive));
        assert_eq!(
            json!(request),
            json!({"type": "addBatch", "items": items(1)})
        );
        assert_eq!(batch(items(MAX_BATCH)).validate(), Ok(()));
        for items in [vec![], items(MAX_BATCH + 1)] {
            assert_eq!(batch(items).validate(), Err(InvalidRequest::BatchSize));
        }
        let invalid = batch(vec![item(0), json!({"id": ID, "url": "file:///a"})]);
        assert_eq!(invalid.validate(), Err(InvalidRequest::Url));
        let repeated = batch(vec![item(0), item(1), item(0)]);
        assert_eq!(repeated.validate(), Err(InvalidRequest::DuplicateId));

        let grouped = |group: serde_json::Value| {
            let mut value = json!({"type": "addBatch", "items": items(2)});
            value
                .as_object_mut()
                .unwrap()
                .extend(group.as_object().unwrap().clone());
            serde_json::from_value::<Request>(value).unwrap()
        };
        let request = grouped(json!({"group": "Chapter 5", "groupKey": ID}));
        let Request::AddBatch(inner) = &request else {
            panic!("{request:?}")
        };
        assert_eq!(inner.group.as_deref(), Some("Chapter 5"));
        assert_eq!(inner.group_key.as_deref(), Some(ID));
        assert_eq!(request.validate(), Ok(()));
        assert_eq!(grouped(json!({"group": "Name only"})).validate(), Ok(()));
        for invalid in [
            json!({"group": " "}),
            json!({"group": "a\nb"}),
            json!({"group": "x".repeat(MAX_GROUP_NAME + 1)}),
            json!({"groupKey": ID}),
            json!({"group": "a", "groupKey": "not-uuid"}),
        ] {
            assert_eq!(grouped(invalid).validate(), Err(InvalidRequest::Group));
        }

        assert_eq!(json!(Request::ShowApp), json!({"type": "showApp"}));
        let open: Request =
            serde_json::from_value(json!({"type": "openAdd", "url": "https://a.test/v"})).unwrap();
        assert_eq!(open.validate(), Ok(()));
        let local: Request =
            serde_json::from_value(json!({"type": "openAdd", "url": "file:///a"})).unwrap();
        assert_eq!(local.validate(), Err(InvalidRequest::Url));
        let error = ItemResult::Error {
            message: "x".into(),
        };
        assert_eq!(
            json!(Response::Batch {
                results: vec![ItemResult::Ok, error]
            }),
            json!({
                "status": "batch",
                "results": [{"status": "ok"}, {"status": "error", "message": "x"}],
            })
        );
    }

    /// Videos and streams of a browser batch go one by one, with the batch group.
    #[test]
    fn media_in_a_group() {
        let media = |extra: serde_json::Value| {
            let mut value = json!({
                "type": "addMedia",
                "id": ID,
                "url": "https://example.com/v.m3u8",
                "kind": "hls",
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<Request>(value).unwrap()
        };
        let request = media(json!({"group": "Chapter 5", "groupKey": ID}));
        let Request::AddMedia(inner) = &request else {
            panic!("{request:?}")
        };
        assert_eq!(inner.group.as_deref(), Some("Chapter 5"));
        assert_eq!(inner.group_key.as_deref(), Some(ID));
        assert_eq!(request.validate(), Ok(()));
        assert_eq!(
            json!(request)["groupKey"],
            json!(ID),
            "the key is serialized in camelCase"
        );
        assert_eq!(media(json!({})).validate(), Ok(()));
        let page = media(json!({"kind": "page", "format": "best", "group": "a", "groupKey": ID}));
        assert_eq!(page.validate(), Ok(()));
        for invalid in [
            json!({"group": "Name only"}),
            json!({"groupKey": ID}),
            json!({"group": "a\nb", "groupKey": ID}),
            json!({"group": "a", "groupKey": "not-uuid"}),
            json!({"group": "x".repeat(MAX_GROUP_NAME + 1), "groupKey": ID}),
        ] {
            assert_eq!(media(invalid).validate(), Err(InvalidRequest::Group));
        }
    }

    /// Final format and choice made in the browser: only values from the fixed list.
    #[test]
    fn media_output_and_chosen() {
        let page = |extra: serde_json::Value| {
            let mut value = json!({
                "type": "addMedia",
                "id": ID,
                "url": "https://example.com/watch?v=1",
                "kind": "page",
                "format": "bv*+ba/b",
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<Request>(value).unwrap()
        };
        let request = page(json!({"output": "mkv", "chosen": true, "subfolder": "Series/A"}));
        let Request::AddMedia(inner) = &request else {
            panic!("{request:?}")
        };
        assert_eq!(inner.output.as_deref(), Some("mkv"));
        assert!(inner.chosen);
        assert_eq!(inner.context.subfolder.as_deref(), Some("Series/A"));
        assert_eq!(request.validate(), Ok(()));
        let json = json!(request);
        assert_eq!(json["output"], "mkv");
        assert_eq!(json["chosen"], true);
        for output in MEDIA_OUTPUTS {
            assert_eq!(page(json!({"output": output})).validate(), Ok(()));
        }
        // Without the new fields: as before, and nothing extra goes into the JSON.
        let old = page(json!({}));
        assert_eq!(old.validate(), Ok(()));
        let Request::AddMedia(inner) = &old else {
            panic!("{old:?}")
        };
        assert!(inner.output.is_none() && !inner.chosen);
        let json = json!(old);
        assert!(json.get("output").is_none() && json.get("chosen").is_none());
        for bad in ["", "MP4", "avi", "mp4 ", "--exec", "auto,mp3"] {
            assert_eq!(
                page(json!({"output": bad})).validate(),
                Err(InvalidRequest::Output),
                "{bad:?}"
            );
        }
        // A final format is only valid for pages.
        let hls = page(json!({"kind": "hls", "format": null, "output": "mp4"}));
        assert_eq!(hls.validate(), Err(InvalidRequest::Output));
    }

    #[test]
    fn accepts_valid_context() {
        let request = download(json!({
            "referrer": "https://example.com/",
            "userAgent": "Mozilla/5.0",
            "cookies": "a=1; b=café",
            "headers": {"Origin": "https://example.com"},
            "fileName": "résumé final.pdf",
            "pageTitle": "Title",
        }));
        assert_eq!(request.validate(), Ok(()));
    }

    #[test]
    fn rejects_invalid_fields() {
        use InvalidRequest::*;
        for (json, expected) in [
            (json!({"id": ""}), Id),
            (json!({"id": ID.to_uppercase()}), Id),
            (json!({"id": ID.replace('-', "0")}), Id),
            (json!({"id": format!("{ID}0")}), Id),
            (json!({"url": "file:///etc/passwd"}), Url),
            (json!({"url": "blob:https://a.com/1"}), Url),
            (json!({"url": "https://a.com/\r\nX: 1"}), Url),
            (json!({"url": "a.zip"}), Url),
            (json!({"referrer": "about:blank"}), Referrer),
            (json!({"cookies": "a=1\r\nX: 1"}), Header),
            (json!({"userAgent": "a\nb"}), Header),
            (json!({"headers": {"X": "a\rb"}}), Header),
            (json!({"headers": {"X Y": "a"}}), Header),
            (json!({"headers": {"HOST": "a"}}), Header),
            (json!({"fileName": "../a"}), FileName),
            (json!({"fileName": "a\\b"}), FileName),
            (json!({"fileName": ".."}), FileName),
            (json!({"fileName": ""}), FileName),
            (json!({"pageTitle": "a\nb"}), PageTitle),
        ] {
            assert_eq!(download(json.clone()).validate(), Err(expected), "{json}");
        }
    }

    #[test]
    fn debug_hides_secrets() {
        let request = download(json!({
            "cookies": "sid=secret",
            "headers": {"Authorization": "secret"},
            "referrer": "https://example.com/?secret",
        }));
        assert!(!format!("{request:?}").contains("secret"));
    }

    #[test]
    fn checks_subfolder() {
        let with = |path: &str| Context {
            subfolder: Some(path.into()),
            ..Context::default()
        };
        for good in ["Café", "Series/Chapter 1", "a/b/c"] {
            assert_eq!(with(good).validate(), Ok(()), "{good}");
        }
        for bad in [
            "", "..", "a/../b", "/abs", "a//b", "C:", "a\\b", "a/b/c/d", "end.", "x\n",
        ] {
            assert_eq!(
                with(bad).validate(),
                Err(InvalidRequest::Subfolder),
                "{bad:?}"
            );
        }
    }
}
