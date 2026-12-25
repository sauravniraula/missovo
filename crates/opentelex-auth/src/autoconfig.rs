//! Thunderbird's autoconfig format.
//! https://wiki.mozilla.org/Thunderbird:Autoconfiguration:ConfigFileFormat
//!
//! The files come from whoever runs the domain, so nothing in them is trusted
//! beyond "these are encrypted servers with public names".

use std::time::Duration;

use opentelex_core::models::{AuthKind, Endpoint, Security, ServerSettings};
use reqwest::{Client, StatusCode, redirect};
use roxmltree::{Document, Node, ParsingOptions};

use crate::address::{Address, hostname};
use crate::providers;

/// Real files are under 10 KB.
const MAX_BYTES: usize = 256 * 1024;
const MAX_NODES: u32 = 5_000;
const ISPDB: &str = "https://autoconfig.thunderbird.net/v1.1/";

pub fn client(timeout: Duration) -> Option<Client> {
    Client::builder()
        .https_only(true)
        .redirect(redirect::Policy::limited(3))
        .referer(false)
        .timeout(timeout)
        .build()
        .ok()
}

/// Where a domain may publish its own settings, in order of preference.
pub fn domain_urls(address: &Address) -> [String; 2] {
    let domain = &address.domain;
    let email: String = url::form_urlencoded::byte_serialize(address.full.as_bytes()).collect();
    [
        format!("https://autoconfig.{domain}/mail/config-v1.1.xml?emailaddress={email}"),
        format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml"),
    ]
}

/// Only the domain is sent to Mozilla, never the address.
pub fn ispdb_url(address: &Address) -> String {
    format!("{ISPDB}{}", address.domain)
}

pub async fn fetch(client: &Client, url: &str, address: &Address) -> Option<ServerSettings> {
    let mut response = client.get(url).send().await.ok()?;
    if response.status() != StatusCode::OK {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_BYTES {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    parse(std::str::from_utf8(&body).ok()?, address)
}

fn parse(xml: &str, address: &Address) -> Option<ServerSettings> {
    let options = ParsingOptions {
        // No document type means no entities to expand.
        allow_dtd: false,
        nodes_limit: MAX_NODES,
        ..Default::default()
    };
    let document = Document::parse_with_options(xml, options).ok()?;
    let root = document.root_element();
    if !root.has_tag_name("clientConfig") {
        return None;
    }
    let provider = root.children().find(|n| n.has_tag_name("emailProvider"))?;
    let server = |tag: &str, kind: &str| {
        provider
            .children()
            .filter(|n| n.has_tag_name(tag) && n.attribute("type") == Some(kind))
            .find_map(|node| Some((endpoint(node, address)?, node)))
    };
    let (imap, node) = server("incomingServer", "imap")?;
    if let Some(known) = providers::by_imap_host(&imap.host, &address.full) {
        return Some(known);
    }
    // A server that only takes OAuth is no use without a client for it.
    if !takes_password(node) {
        return None;
    }
    let (smtp, _) = server("outgoingServer", "smtp")?;
    let username = text(node, "username")
        .and_then(|name| expand(name, address))
        .filter(|name| !name.is_empty() && name.len() <= 320 && !name.contains(char::is_control))
        .unwrap_or_else(|| address.full.clone());
    Some(ServerSettings {
        provider: "imap".into(),
        username,
        imap,
        smtp,
        auth: vec![AuthKind::Password],
        hint: None,
        help_url: None,
    })
}

fn text<'a>(node: Node<'a, '_>, tag: &str) -> Option<&'a str> {
    node.children()
        .find(|n| n.has_tag_name(tag))?
        .text()
        .map(str::trim)
}

fn endpoint(node: Node, address: &Address) -> Option<Endpoint> {
    let security = match text(node, "socketType")? {
        "SSL" => Security::Tls,
        "STARTTLS" => Security::StartTls,
        _ => return None,
    };
    Some(Endpoint {
        host: hostname(&expand(text(node, "hostname")?, address)?)?,
        port: text(node, "port")?.parse().ok().filter(|port| *port != 0)?,
        security,
    })
}

fn takes_password(node: Node) -> bool {
    let mut methods = node
        .children()
        .filter(|n| n.has_tag_name("authentication"))
        .filter_map(|n| n.text())
        .peekable();
    methods.peek().is_none()
        || methods.any(|m| {
            matches!(
                m.trim(),
                "password-cleartext" | "plain" | "password-encrypted" | "secure"
            )
        })
}

/// Fills in placeholders in one pass, so an address that itself looks like a
/// placeholder is left alone. None when there is one we do not know.
fn expand(template: &str, address: &Address) -> Option<String> {
    let mut out = String::new();
    let mut parts = template.split('%');
    out.push_str(parts.next()?);
    while let Some(name) = parts.next() {
        out.push_str(match name {
            "EMAILADDRESS" => &address.full,
            "EMAILLOCALPART" => &address.local,
            "EMAILDOMAIN" => &address.domain,
            _ => return None,
        });
        out.push_str(parts.next()?);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn ann() -> Address {
        Address::parse("ann@example.com").unwrap()
    }

    fn server(tag: &str, kind: &str, host: &str, port: &str, socket: &str, user: &str) -> String {
        format!(
            "<{tag} type=\"{kind}\"><hostname>{host}</hostname><port>{port}</port>\
             <socketType>{socket}</socketType><username>{user}</username>\
             <authentication>password-cleartext</authentication></{tag}>"
        )
    }

    fn config(servers: &[String]) -> String {
        format!(
            "<?xml version=\"1.0\"?><clientConfig version=\"1.1\"><emailProvider id=\"x\">{}</emailProvider></clientConfig>",
            servers.concat()
        )
    }

    fn smtp() -> String {
        server(
            "outgoingServer",
            "smtp",
            "smtp.%EMAILDOMAIN%",
            "587",
            "STARTTLS",
            "%EMAILADDRESS%",
        )
    }

    #[test]
    fn reads_servers_and_placeholders() {
        let xml = config(&[
            server(
                "incomingServer",
                "pop3",
                "pop.example.com",
                "995",
                "SSL",
                "x",
            ),
            server(
                "incomingServer",
                "imap",
                " mail.%EMAILDOMAIN% ",
                "993",
                "SSL",
                "%EMAILLOCALPART%",
            ),
            smtp(),
        ]);
        let found = parse(&xml, &ann()).unwrap();
        assert_eq!(found.username, "ann");
        assert_eq!(found.imap.host, "mail.example.com");
        assert_eq!(found.imap.security, Security::Tls);
        assert_eq!(found.smtp.host, "smtp.example.com");
        assert_eq!(
            (found.smtp.port, found.smtp.security),
            (587, Security::StartTls)
        );
        assert_eq!(found.auth, [AuthKind::Password]);
    }

    #[test]
    fn placeholders_expand_once() {
        let odd = Address::parse("%EMAILDOMAIN%@example.com").unwrap();
        assert_eq!(
            expand("%EMAILLOCALPART%-x", &odd).unwrap(),
            "%EMAILDOMAIN%-x"
        );
        assert_eq!(expand("%PASSWORD%", &odd), None);
        assert_eq!(expand("100%", &odd), None);
    }

    #[test]
    fn skips_unencrypted_and_malformed_servers() {
        for (host, port, socket) in [
            ("mail.example.com", "143", "plain"),
            ("mail.example.com", "0", "SSL"),
            ("mail.example.com", "99999", "SSL"),
            ("127.0.0.1", "993", "SSL"),
            ("localhost", "993", "SSL"),
            ("mail.example.com/x", "993", "SSL"),
            ("mail example.com", "993", "SSL"),
            ("mail.example.com:25", "993", "SSL"),
            ("%OTHER%.example.com", "993", "SSL"),
        ] {
            let bad = server("incomingServer", "imap", host, port, socket, "x");
            assert!(
                parse(&config(&[bad.clone(), smtp()]), &ann()).is_none(),
                "{host} {port} {socket}"
            );
            let good = server(
                "incomingServer",
                "imap",
                "ok.example.com",
                "993",
                "SSL",
                "x",
            );
            let found = parse(&config(&[bad, good, smtp()]), &ann()).unwrap();
            assert_eq!(found.imap.host, "ok.example.com");
        }
    }

    #[test]
    fn control_characters_never_reach_the_username() {
        let imap = server(
            "incomingServer",
            "imap",
            "a.example.com",
            "993",
            "SSL",
            "x&#13;&#10;y",
        );
        assert_eq!(
            parse(&config(&[imap, smtp()]), &ann()).unwrap().username,
            "ann@example.com"
        );
    }

    #[test]
    fn google_and_microsoft_hosts_use_the_built_in_entry() {
        let imap = server(
            "incomingServer",
            "imap",
            "outlook.office365.com",
            "993",
            "SSL",
            "x",
        );
        let found = parse(&config(&[imap, smtp()]), &ann()).unwrap();
        assert_eq!(found.provider, "outlook");
        assert_eq!(found.auth, [AuthKind::OAuth]);
    }

    #[test]
    fn oauth_only_servers_are_no_use() {
        let imap = server("incomingServer", "imap", "a.example.com", "993", "SSL", "x")
            .replace("password-cleartext", "OAuth2");
        assert!(parse(&config(&[imap, smtp()]), &ann()).is_none());
    }

    #[test]
    fn refuses_entities_and_floods() {
        let imap = server(
            "incomingServer",
            "imap",
            "a.example.com",
            "993",
            "SSL",
            "&x;",
        );
        let body = config(&[imap, smtp()]).replace("<?xml version=\"1.0\"?>", "");
        for doctype in [
            "<!DOCTYPE c [<!ENTITY x \"boom\">]>",
            "<!DOCTYPE c [<!ENTITY x SYSTEM \"file:///etc/passwd\">]>",
        ] {
            assert!(parse(&format!("{doctype}{body}"), &ann()).is_none());
        }
        assert!(parse(&"<a>".repeat(MAX_BYTES / 3), &ann()).is_none());
        assert!(parse("<html><body>Not found</body></html>", &ann()).is_none());
    }

    /// Serves one canned response over plain HTTP.
    async fn serve(response: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let _ = stream.read(&mut [0; 4096]).await;
                let _ = stream.write_all(&response).await;
            }
        });
        url
    }

    #[tokio::test]
    async fn fetch_caps_the_size_and_refuses_plain_http() {
        let imap = server("incomingServer", "imap", "a.example.com", "993", "SSL", "x");
        let good = config(&[imap, smtp()]);
        let reply =
            |body: &str| format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{body}").into_bytes();
        let plain = Client::builder().no_proxy().build().unwrap();

        let small = serve(reply(&good)).await;
        assert!(fetch(&plain, &small, &ann()).await.is_some());
        let large = serve(reply(&format!("{good}{}", " ".repeat(MAX_BYTES)))).await;
        assert!(fetch(&plain, &large, &ann()).await.is_none());

        let strict = client(Duration::from_secs(2)).unwrap();
        assert!(fetch(&strict, &small, &ann()).await.is_none());
    }

    #[test]
    fn only_the_domain_goes_to_mozilla() {
        let ann = Address::parse("ann+x@example.com").unwrap();
        assert_eq!(
            ispdb_url(&ann),
            "https://autoconfig.thunderbird.net/v1.1/example.com"
        );
        assert!(domain_urls(&ann)[0].ends_with("emailaddress=ann%2Bx%40example.com"));
    }
}
