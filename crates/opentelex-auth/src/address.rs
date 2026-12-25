use opentelex_core::{Error, Result};

/// An email address that is safe to put in lookups and login commands.
pub struct Address {
    /// As typed, without surrounding space.
    pub full: String,
    pub local: String,
    /// Lower case, in its ASCII form.
    pub domain: String,
}

impl Address {
    pub fn parse(text: &str) -> Result<Address> {
        let invalid =
            || Error::Invalid("Enter a full email address, like name@example.com.".into());
        let full = text.trim();
        let (local, domain) = full.rsplit_once('@').ok_or_else(invalid)?;
        let odd = |c: char| {
            c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | ',' | '@')
        };
        if local.is_empty() || full.len() > 254 || local.contains(odd) {
            return Err(invalid());
        }
        Ok(Address {
            domain: hostname(domain).ok_or_else(invalid)?,
            local: local.into(),
            full: full.into(),
        })
    }
}

/// The ASCII form of a public host name. IP addresses and single-label names
/// such as "localhost" are refused.
pub fn hostname(text: &str) -> Option<String> {
    let text = text.strip_suffix('.').unwrap_or(text);
    // Host::parse would decode percent signs.
    if text.contains('%') {
        return None;
    }
    let url::Host::Domain(host) = url::Host::parse(text).ok()? else {
        return None;
    };
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    (host.len() <= 253 && host.contains('.') && host.split('.').all(label)).then_some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_ordinary_addresses() {
        let a = Address::parse(" Ann.Lee+tag@Example.COM ").unwrap();
        assert_eq!(a.full, "Ann.Lee+tag@Example.COM");
        assert_eq!(
            (a.local.as_str(), a.domain.as_str()),
            ("Ann.Lee+tag", "example.com")
        );
        assert_eq!(
            Address::parse("a@bücher.de").unwrap().domain,
            "xn--bcher-kva.de"
        );
    }

    #[test]
    fn refuses_everything_else() {
        for text in [
            "",
            "ann",
            "@example.com",
            "ann@",
            "ann@localhost",
            "ann@127.0.0.1",
            "ann@[::1]",
            "a b@example.com",
            "a\r\nb@example.com",
            "ann@exa mple.com",
            "ann@example.com/x",
            "ann@example.com:80",
            "ann@-x.com",
            "ann@a..b",
            "ann@ex%61mple.com",
            "a@b@example.com",
            "ann@under_score.com",
            "ann@0x7f.1",
        ] {
            assert!(
                matches!(Address::parse(text), Err(Error::Invalid(_))),
                "{text:?}"
            );
        }
    }
}
