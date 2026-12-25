//! Where sign-in may send its codes, and which of the server's own addresses a
//! request came in by.

use url::{Host, Url};

/// Cursor registers this one along with its web and loopback addresses, and
/// would fail to register at all without it.
const CURSOR: &str = "cursor://anysphere.cursor-mcp/oauth/callback";
const MAX_LENGTH: usize = 2_000;

/// https anywhere, http on this computer only, and nothing else: no
/// `javascript:`, no `file:`, no other app's scheme.
pub fn check(address: &str) -> Option<Url> {
    if address.len() > MAX_LENGTH || address.contains(|c: char| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    if address == CURSOR {
        return Url::parse(address).ok();
    }
    let url = Url::parse(address).ok()?;
    let plain = url.username().is_empty() && url.password().is_none() && url.fragment().is_none();
    let allowed = match url.scheme() {
        "https" => url.host().is_some(),
        "http" => is_loopback(&url),
        _ => false,
    };
    (plain && allowed).then_some(url)
}

/// By the parsed host, so that `127.0.0.1.evil.example` is not one.
fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// The address has to be one the app registered. Only the port of a loopback
/// address may differ, since apps take whichever is free (RFC 8252, 7.3).
pub fn find(registered: &[String], given: &str) -> Option<Url> {
    let url = check(given)?;
    let without_port = |url: &Url| {
        let mut url = url.clone();
        let _ = url.set_port(None);
        url
    };
    let known = registered.iter().any(|r| {
        r == given
            || Url::parse(r).is_ok_and(|r| {
                r.scheme() == "http"
                    && is_loopback(&r)
                    && is_loopback(&url)
                    && without_port(&r) == without_port(&url)
            })
    });
    known.then_some(url)
}

/// For the user: where the code goes. Another app can claim an app's own scheme,
/// so that is not "this computer".
pub fn returns_to(url: &Url) -> String {
    match (url.scheme(), url.host_str()) {
        ("https", Some(host)) => host.to_owned(),
        ("http", _) => "this computer".into(),
        (scheme, _) => format!("{scheme}://"),
    }
}

/// The user's own https address for this server, without a trailing slash.
pub fn public_origin(address: &str) -> Result<String, String> {
    let wrong = || {
        "The public address has to look like https://opentelex.example.com, with nothing after the host name.".to_owned()
    };
    let url = Url::parse(address.trim()).map_err(|_| wrong())?;
    let plain = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        // People also paste the address their client needs.
        && ["/", "/mcp", "/mcp/"].contains(&url.path());
    if !plain || is_loopback(&url) {
        return Err(wrong());
    }
    Ok(url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_safe_addresses_get_a_code() {
        for good in [
            "http://localhost:8787/callback",
            "http://127.0.0.1:33418/",
            "http://[::1]:9/cb",
            "https://www.cursor.com/agents/mcp/oauth/callback",
            "https://vscode.dev/redirect",
            CURSOR,
        ] {
            assert!(check(good).is_some(), "{good}");
        }
        for bad in [
            "javascript:alert(1)",
            "JavaScript://localhost/%0aalert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
            "http://evil.example/cb",
            "http://127.0.0.1.evil.example/cb",
            "http://localhost.evil.example/cb",
            "http://localhost@evil.example/cb",
            "http://127.0.0.1:80@evil.example/cb",
            "http://user@localhost/cb",
            "http://localhost/cb#x",
            "https://user:pw@good.example/cb",
            "https://good.example/cb#token",
            "https:///cb\n",
            "http://0.0.0.0/cb",
            "http://192.168.1.4/cb",
            "cursor://evil/oauth/callback",
            "cursor://anysphere.cursor-mcp/oauth/callback?x=1",
            "vscode://x/cb",
            "//localhost/cb",
            "localhost:80",
            "",
        ] {
            assert!(check(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn redirects_match_what_was_registered() {
        let registered = [
            "http://localhost:1/callback".to_owned(),
            "https://good.example/cb".into(),
        ];
        for good in [
            "http://localhost:1/callback",
            "http://localhost:65000/callback",
            "https://good.example/cb",
        ] {
            assert!(find(&registered, good).is_some(), "{good}");
        }
        for bad in [
            "http://127.0.0.1:1/callback",
            "http://localhost:1/other",
            "http://localhost:1/callback?x=1",
            "http://localhost:1/callback/",
            "https://good.example:444/cb",
            "https://good.example/cb/",
            "https://good.example/cb?x",
            "https://evil.example/cb",
            "https://localhost:1/callback",
        ] {
            assert!(find(&registered, bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn public_addresses() {
        for good in [
            "https://x.example",
            " https://X.example/ ",
            "https://x.example/mcp",
            "https://x.example:443",
        ] {
            assert_eq!(public_origin(good).unwrap(), "https://x.example");
        }
        assert_eq!(
            public_origin("https://x.example:8443").unwrap(),
            "https://x.example:8443"
        );
        for bad in [
            "http://x.example",
            "x.example",
            "https://x.example/a",
            "https://u@x.example",
            "https://localhost",
            "https://x.example/?q",
            "",
        ] {
            assert!(public_origin(bad).is_err(), "{bad}");
        }
    }
}
