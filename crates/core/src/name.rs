//! Safe file name selection from untrusted data.

use percent_encoding::percent_decode_str;
use reqwest::Url;

const MAX_BYTES: usize = 200;

/// Picks the name from `Content-Disposition` or, failing that, from the URL.
pub fn from_response(disposition: Option<&[u8]>, url: &Url) -> String {
    from_reply(disposition, None, url, url)
}

/// Like [`from_response`], also knowing the content type and the URL requested
/// before redirects. Video sites often redirect `video.mp4/` to something like
/// `remote_control.php`: in that case the name of the requested URL wins, and
/// the extension is fixed from `Content-Type`.
pub fn from_reply(
    disposition: Option<&[u8]>,
    content_type: Option<&str>,
    requested: &Url,
    url: &Url,
) -> String {
    if let Some(name) =
        disposition.and_then(|value| from_disposition(&String::from_utf8_lossy(value)))
    {
        return sanitize(&name);
    }
    let last = last_segment(url);
    let name = match (last, last_segment(requested)) {
        (Some(last), Some(first)) if !useful(&last) && useful(&first) => first,
        (Some(last), _) => last,
        (None, first) => first.unwrap_or_default(),
    };
    with_type_extension(sanitize(&name), content_type)
}

/// Adds the extension of `content_type` to a name without a useful one
/// ("123" with `image/gif` becomes "123.gif"). A name that has one stays.
pub fn with_type_extension(name: String, content_type: Option<&str>) -> String {
    match content_type.and_then(extension_for) {
        Some(extension) if !useful(&name) => {
            let stem = name
                .rsplit_once('.')
                .map_or(name.as_str(), |(stem, _)| stem);
            let stem = if stem.is_empty() { "download" } else { stem };
            format!("{stem}.{extension}")
        }
        _ => name,
    }
}

/// Last non-empty path segment, already decoded.
fn last_segment(url: &Url) -> Option<String> {
    let last = url
        .path_segments()?
        .rev()
        .find(|segment| !segment.is_empty())?;
    Some(percent_decode_str(last).decode_utf8_lossy().into_owned())
}

/// Has an extension, and it is not a server script's.
fn useful(name: &str) -> bool {
    const SCRIPTS: [&str; 10] = [
        "php", "asp", "aspx", "jsp", "cgi", "pl", "do", "ashx", "cfm", "py",
    ];
    match name.rsplit_once('.') {
        Some((stem, extension)) => {
            !stem.is_empty()
                && !extension.is_empty()
                && !SCRIPTS.iter().any(|s| extension.eq_ignore_ascii_case(s))
        }
        None => false,
    }
}

/// Extension for a common media or file type. Text and HTML are left out: an
/// error page must not become `.html` by mistake.
fn extension_for(content_type: &str) -> Option<&'static str> {
    let essence = content_type.split(';').next()?.trim().to_ascii_lowercase();
    Some(match essence.as_str() {
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/x-matroska" => "mkv",
        "video/quicktime" => "mov",
        "video/x-msvideo" => "avi",
        "video/x-flv" => "flv",
        "video/mp2t" => "ts",
        "video/3gpp" => "3gp",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/ogg" => "ogg",
        "audio/webm" => "weba",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/flac" => "flac",
        "audio/aac" => "aac",
        "application/zip" => "zip",
        "application/pdf" => "pdf",
        "application/x-7z-compressed" => "7z",
        "application/vnd.rar" | "application/x-rar-compressed" => "rar",
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return None,
    })
}

fn from_disposition(value: &str) -> Option<String> {
    let mut plain = None;
    for parameter in split_parameters(value) {
        let Some((key, value)) = parameter.split_once('=') else {
            continue;
        };
        let value = unquote(value.trim());
        match key.trim().to_ascii_lowercase().as_str() {
            "filename*" => {
                let mut parts = value.splitn(3, '\'');
                if let (Some(charset), Some(_), Some(text)) =
                    (parts.next(), parts.next(), parts.next())
                    && charset.eq_ignore_ascii_case("utf-8")
                    && let Ok(name) = percent_decode_str(text).decode_utf8()
                    && !name.is_empty()
                {
                    return Some(name.into_owned());
                }
            }
            "filename" if !value.is_empty() => plain = Some(value),
            _ => {}
        }
    }
    plain
}

fn split_parameters(value: &str) -> Vec<&str> {
    let (mut parts, mut start, mut quoted, mut escaped) = (Vec::new(), 0, false, false);
    for (index, character) in value.char_indices() {
        match character {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                parts.push(&value[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&value[start..]);
    parts
}

fn unquote(value: &str) -> String {
    let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
        return value.to_owned();
    };
    let mut result = String::new();
    let mut characters = inner.chars();
    while let Some(character) = characters.next() {
        result.extend(if character == '\\' {
            characters.next()
        } else {
            Some(character)
        });
    }
    result
}

/// Produces a name valid on Windows, Linux, and macOS, with no path components.
pub fn sanitize(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut clean: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            // Text direction override characters can disguise the extension.
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    clean = clean.trim().trim_end_matches(['.', ' ']).to_owned();

    if clean.len() > MAX_BYTES {
        let extension = match clean.rfind('.') {
            Some(dot) if dot > 0 && clean.len() - dot <= 20 => clean.split_off(dot),
            _ => String::new(),
        };
        let mut limit = (MAX_BYTES - extension.len()).min(clean.len());
        while !clean.is_char_boundary(limit) {
            limit -= 1;
        }
        clean.truncate(limit);
        clean.push_str(&extension);
        clean.truncate(clean.trim_end_matches(['.', ' ']).len());
    }
    if clean.is_empty() {
        return "download".into();
    }

    let stem = clean.split('.').next().unwrap_or_default().trim_end();
    let upper = stem.to_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|prefix| {
        upper.strip_prefix(prefix).is_some_and(|rest| {
            matches!(rest, "¹" | "²" | "³")
                || (rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit())
        })
    });
    if numbered || matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        clean.insert(0, '_');
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(disposition: Option<&str>, url: &str) -> String {
        from_response(disposition.map(str::as_bytes), &url.parse().unwrap())
    }

    #[test]
    fn prefers_extended_disposition() {
        let header = "attachment; filename=\"a;b.txt\"; filename*=UTF-8''caf%C3%A9.txt";
        assert_eq!(name(Some(header), "http://x/y"), "café.txt");
        assert_eq!(
            name(Some("attachment; filename=\"a;b.txt\""), "http://x/y"),
            "a;b.txt"
        );
    }

    #[test]
    fn completes_a_name_without_extension() {
        let complete = |name: &str, kind| with_type_extension(name.into(), kind);
        assert_eq!(complete("1796", Some("image/gif")), "1796.gif");
        assert_eq!(complete("001", Some("image/png; q=1")), "001.png");
        assert_eq!(complete("photo.jpg", Some("image/webp")), "photo.jpg");
        assert_eq!(complete("1796", Some("text/html")), "1796");
        assert_eq!(complete("1796", None), "1796");
        assert_eq!(complete("page.php", Some("image/gif")), "page.gif");
    }

    #[test]
    fn falls_back_to_url() {
        assert_eq!(name(None, "http://x/dir/a%20b.zip?token=1"), "a b.zip");
        assert_eq!(name(None, "http://x/"), "download");
        assert_eq!(name(None, "http://x/v/123.mp4/?t=1"), "123.mp4");
    }

    #[test]
    fn ignores_server_scripts_after_redirect() {
        let reply = |requested: &str, url: &str, kind: Option<&str>| {
            from_reply(
                None,
                kind,
                &requested.parse().unwrap(),
                &url.parse().unwrap(),
            )
        };
        assert_eq!(
            reply(
                "http://x/get_file/1/123.mp4/?a=1",
                "http://y/remote_control.php?f=1",
                Some("video/mp4")
            ),
            "123.mp4"
        );
        assert_eq!(
            reply(
                "http://x/watch",
                "http://y/remote_control.php?f=1",
                Some("video/mp4")
            ),
            "remote_control.mp4"
        );
        assert_eq!(
            reply("http://x/", "http://x/", Some("video/webm")),
            "download.webm"
        );
        assert_eq!(
            reply("http://x/get.php", "http://x/get.php", Some("text/html")),
            "get.php"
        );
        assert_eq!(
            reply("http://x/a.zip", "http://x/a.zip", Some("video/mp4")),
            "a.zip"
        );
    }

    #[test]
    fn neutralizes_hostile_names() {
        assert_eq!(sanitize("../../etc/passwd"), "passwd");
        assert_eq!(sanitize("..\\..\\a.exe"), "a.exe");
        assert_eq!(sanitize(".."), "download");
        assert_eq!(sanitize("con.txt"), "_con.txt");
        assert_eq!(sanitize("COM1"), "_COM1");
        assert_eq!(sanitize("a:b?.txt. "), "a_b_.txt");
        assert_eq!(sanitize("a\u{202e}txt.exe"), "a_txt.exe");
        let long = sanitize(&format!("{}.zip", "é".repeat(300)));
        assert!(long.len() <= MAX_BYTES && long.ends_with(".zip"));
    }
}
