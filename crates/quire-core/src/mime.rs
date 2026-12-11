//! Kleine Helfer rund um Mail-Inhalte: Header dekodieren, Absender zerlegen,
//! HTML bereinigen und in Text umwandeln.

use base64::{engine::general_purpose, Engine};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

static ENCODED_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"=\?([^?\s]+)\?([bBqQ])\?([^?\s]*)\?=").unwrap());
static BETWEEN_WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\?=)\s+(=\?)").unwrap());
static STYLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<style.*?</style>").unwrap());
static SCRIPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<script.*?</script>").unwrap());
static HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<head.*?</head>").unwrap());
static BREAKS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<(br|/p|/div|/tr|/h[1-6]|/li)[^>]*>").unwrap());
static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").unwrap());
static LINKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)<a\s[^>]*href"#).unwrap());
static ENTITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"&(#[xX][0-9a-fA-F]+|#[0-9]+|[a-zA-Z]+);").unwrap());

/// RFC 2047: "=?UTF-8?B?...?=" in lesbaren Text umwandeln.
pub fn decode_header(value: &str) -> String {
    let joined = BETWEEN_WORDS.replace_all(value, "$1$2");
    ENCODED_WORD
        .replace_all(&joined, |c: &regex::Captures| {
            let charset = c[1].to_lowercase();
            let bytes = match &c[2] {
                "b" | "B" => general_purpose::STANDARD.decode(&c[3]).unwrap_or_default(),
                _ => q_decode(&c[3]),
            };
            if charset.contains("8859") || charset.contains("latin") || charset.contains("1252") {
                bytes.iter().map(|&b| b as char).collect::<String>()
            } else {
                String::from_utf8_lossy(&bytes).into_owned()
            }
        })
        .into_owned()
}

fn q_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'_' => out.push(b' '),
            b'=' if i + 2 < b.len() && s.is_char_boundary(i + 1) && s.is_char_boundary(i + 3) => {
                match u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'='),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

/// HTML-Zeichen wie `&#39;`, `&amp;`, `&auml;` in normalen Text verwandeln.
pub fn decode_entities(s: &str) -> String {
    ENTITY
        .replace_all(s, |c: &regex::Captures| {
            let e = &c[1];
            let num = if let Some(h) = e.strip_prefix("#x").or_else(|| e.strip_prefix("#X")) {
                u32::from_str_radix(h, 16).ok()
            } else {
                e.strip_prefix('#').and_then(|d| d.parse::<u32>().ok())
            };
            if let Some(n) = num {
                return char::from_u32(n).map(String::from).unwrap_or_else(|| c[0].to_string());
            }
            match e {
                "amp" => "&", "lt" => "<", "gt" => ">", "quot" => "\"", "apos" => "'",
                "nbsp" | "ensp" | "emsp" | "thinsp" => " ", "zwnj" | "zwj" | "shy" => "",
                "hellip" => "…", "ndash" => "–", "mdash" => "—",
                "lsquo" => "‘", "rsquo" => "’", "ldquo" => "“", "rdquo" => "”", "bdquo" => "„",
                "auml" => "ä", "ouml" => "ö", "uuml" => "ü", "Auml" => "Ä", "Ouml" => "Ö",
                "Uuml" => "Ü", "szlig" => "ß", "euro" => "€", "copy" => "©", "reg" => "®",
                _ => return c[0].to_string(),
            }
            .to_string()
        })
        .into_owned()
}

/// "Atlas der Dinge <News@Atlas.de>" -> ("Atlas der Dinge", "news@atlas.de")
pub fn parse_from(raw: &str) -> (String, String) {
    let decoded = decode_header(raw);
    if let (Some(a), Some(b)) = (decoded.rfind('<'), decoded.rfind('>')) {
        if a < b {
            let addr = decoded[a + 1..b].trim().to_lowercase();
            let name = decoded[..a].trim().trim_matches('"').trim().to_string();
            let name = if name.is_empty() { addr.clone() } else { name };
            return (name, addr);
        }
    }
    let addr = decoded.trim().to_lowercase();
    (addr.clone(), addr)
}

pub fn count_links(html: &str) -> usize {
    LINKS.find_iter(html).count()
}

/// HTML -> reiner Text (für Wortzählung und Erkennung).
pub fn html_to_text(html: &str) -> String {
    let s = STYLE.replace_all(html, " ");
    let s = SCRIPT.replace_all(&s, " ");
    let s = HEAD.replace_all(&s, " ");
    let s = BREAKS.replace_all(&s, "\n");
    let s = TAGS.replace_all(&s, " ");
    let s = decode_entities(&s);
    s.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Fremd-HTML für die Anzeige entschärfen (keine Skripte, keine Formulare,
/// keine Styles, Links mit noopener).
pub fn sanitize(html: &str) -> String {
    let body = HEAD.replace_all(html, " ");
    ammonia::Builder::default()
        .link_rel(Some("noopener noreferrer"))
        .clean(&body)
        .to_string()
}

pub fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

/// Aus einer Gmail-Nachricht (format=full) HTML und Text herausziehen.
pub fn extract_bodies(message: &Value) -> (String, String) {
    let (mut html, mut plain) = (String::new(), String::new());
    walk(&message["payload"], &mut html, &mut plain);
    (html, plain)
}

fn walk(part: &Value, html: &mut String, plain: &mut String) {
    let mime = part["mimeType"].as_str().unwrap_or("");
    if let Some(data) = part["body"]["data"].as_str() {
        if let Ok(bytes) = general_purpose::URL_SAFE_NO_PAD.decode(data.trim_end_matches('=')) {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if mime == "text/html" && html.is_empty() {
                *html = text;
            } else if mime == "text/plain" && plain.is_empty() {
                *plain = text;
            }
        }
    }
    if let Some(parts) = part["parts"].as_array() {
        for p in parts {
            walk(p, html, plain);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_dekodieren() {
        assert_eq!(decode_header("=?UTF-8?B?w5xiZXIgZGllIFp1a3VuZnQ=?="), "Über die Zukunft");
        assert_eq!(decode_header("=?UTF-8?Q?Sch=C3=B6ne_Gr=C3=BC=C3=9Fe?="), "Schöne Grüße");
        assert_eq!(decode_header("=?ISO-8859-1?Q?K=E4se?="), "Käse");
        assert_eq!(decode_header("Klartext"), "Klartext");
    }

    #[test]
    fn zeichen_dekodieren() {
        assert_eq!(decode_entities("Tell us what&#39;s on your wish list &amp; more"), "Tell us what's on your wish list & more");
        assert_eq!(decode_entities("Gr&uuml;&szlig;e &#x2019; &#8211; &unbekannt;"), "Grüße ’ – &unbekannt;");
    }

    #[test]
    fn absender() {
        assert_eq!(parse_from("\"Atlas der Dinge\" <News@Atlas.DE>"), ("Atlas der Dinge".into(), "news@atlas.de".into()));
        assert_eq!(parse_from("a@b.de"), ("a@b.de".into(), "a@b.de".into()));
    }

    #[test]
    fn text_und_links() {
        let h = "<html><head><style>p{}</style></head><body><p>Hallo&nbsp;Welt</p><a href='x'>l</a></body></html>";
        assert_eq!(count_links(h), 1);
        assert!(html_to_text(h).starts_with("Hallo Welt"));
        assert_eq!(word_count(&html_to_text(h)), 3);
    }

    #[test]
    fn bereinigen() {
        let s = sanitize("<p>ok</p><script>alert(1)</script><a href=\"https://x.de\">l</a>");
        assert!(!s.contains("script"));
        assert!(s.contains("noopener"));
    }
}
