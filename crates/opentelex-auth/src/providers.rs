//! Providers with settings we know. Hosts and ports were checked against the
//! linked pages in December 2026, and each host answered with a valid
//! certificate.

use opentelex_core::models::{AuthKind, Endpoint, Security, ServerSettings};

const PASSWORD: &[AuthKind] = &[AuthKind::Password];
const OAUTH: &[AuthKind] = &[AuthKind::OAuth];

type Server = (&'static str, u16, Security);

struct Known {
    provider: &'static str,
    imap: Server,
    smtp: Server,
    auth: &'static [AuthKind],
    hint: &'static str,
    help_url: &'static str,
}

impl Known {
    fn settings(&self, email: &str) -> ServerSettings {
        let endpoint = |(host, port, security): Server| Endpoint {
            host: host.into(),
            port,
            security,
        };
        ServerSettings {
            provider: self.provider.into(),
            username: email.into(),
            imap: endpoint(self.imap),
            smtp: endpoint(self.smtp),
            auth: self.auth.to_vec(),
            hint: Some(self.hint.into()),
            help_url: Some(self.help_url.into()),
        }
    }
}

const fn tls(host: &'static str, port: u16) -> Server {
    (host, port, Security::Tls)
}

const fn starttls(host: &'static str, port: u16) -> Server {
    (host, port, Security::StartTls)
}

// https://developers.google.com/workspace/gmail/imap/imap-smtp
static GOOGLE: Known = Known {
    provider: "gmail",
    imap: tls("imap.gmail.com", 993),
    smtp: tls("smtp.gmail.com", 465),
    auth: &[AuthKind::OAuth, AuthKind::Password],
    hint: "Sign in with Google, or enter an app password. App passwords need 2-Step Verification.",
    help_url: "https://support.google.com/accounts/answer/185833",
};

// https://support.microsoft.com/en-us/office/pop-imap-and-smtp-settings-for-outlook-com-d088b986-291d-42b8-9564-9c414e2aa040
static OUTLOOK: Known = Known {
    provider: "outlook",
    imap: tls("outlook.office365.com", 993),
    smtp: starttls("smtp-mail.outlook.com", 587),
    auth: OAUTH,
    hint: "Sign in with Microsoft. IMAP must also be turned on in Outlook.com under Settings > Mail > Forwarding and IMAP.",
    help_url: "https://support.microsoft.com/en-us/office/pop-imap-and-smtp-settings-for-outlook-com-d088b986-291d-42b8-9564-9c414e2aa040",
};

// https://learn.microsoft.com/en-us/exchange/clients-and-mobile-in-exchange-online/pop3-and-imap4/pop3-and-imap4
static MICROSOFT_365: Known = Known {
    provider: "outlook",
    imap: tls("outlook.office365.com", 993),
    smtp: starttls("smtp.office365.com", 587),
    auth: OAUTH,
    hint: "Sign in with Microsoft. Your organisation may have to allow IMAP and this app first.",
    help_url: "https://learn.microsoft.com/en-us/exchange/clients-and-mobile-in-exchange-online/pop3-and-imap4/pop3-and-imap4",
};

// https://support.apple.com/en-us/102525
static ICLOUD: Known = Known {
    provider: "icloud",
    imap: tls("imap.mail.me.com", 993),
    smtp: starttls("smtp.mail.me.com", 587),
    auth: PASSWORD,
    hint: "Enter an app-specific password from your Apple Account, not your usual password.",
    help_url: "https://support.apple.com/en-us/102654",
};

// https://support.apple.com/en-us/102525
static ICLOUD_CUSTOM: Known = Known {
    provider: "icloud",
    imap: tls("imap.mail.me.com", 993),
    smtp: starttls("smtp.mail.me.com", 587),
    auth: PASSWORD,
    hint: "Enter an app-specific password from your Apple Account. If it is refused, use your @icloud.com address as the username.",
    help_url: "https://support.apple.com/en-us/102654",
};

// https://help.yahoo.com/kb/SLN4075.html
static YAHOO: Known = Known {
    provider: "yahoo",
    imap: tls("imap.mail.yahoo.com", 993),
    smtp: tls("smtp.mail.yahoo.com", 465),
    auth: PASSWORD,
    hint: "Enter an app password from Yahoo Account Security, not your usual password.",
    help_url: "https://help.yahoo.com/kb/SLN15241.html",
};

// https://help.aol.com/articles/download-your-email-from-aol-mail-with-imap
// That page names export.imap.aol.com, meant for bulk downloads. imap.aol.com
// is what https://autoconfig.thunderbird.net/v1.1/aol.com gives for daily use.
static AOL: Known = Known {
    provider: "yahoo",
    imap: tls("imap.aol.com", 993),
    smtp: tls("smtp.aol.com", 465),
    auth: PASSWORD,
    hint: "Enter an app password from AOL Account Security, not your usual password.",
    help_url: "https://help.aol.com/articles/create-and-manage-app-password",
};

// https://www.fastmail.com/help/articles/1500000279921/
static FASTMAIL: Known = Known {
    provider: "fastmail",
    imap: tls("imap.fastmail.com", 993),
    smtp: tls("smtp.fastmail.com", 465),
    auth: PASSWORD,
    hint: "Enter an app password from Fastmail, not your usual password. Basic plans do not include IMAP.",
    help_url: "https://www.fastmail.help/hc/en-us/articles/360058752854",
};

// Ports: https://proton.me/support/port-already-occupied-error
// Password: https://proton.me/support/protonmail-bridge-clients-windows-thunderbird
static PROTON: Known = Known {
    provider: "proton",
    imap: starttls("127.0.0.1", 1143),
    smtp: starttls("127.0.0.1", 1025),
    auth: PASSWORD,
    hint: "Proton Mail Bridge must be running. Enter the password shown in Bridge, and check that the ports match.",
    help_url: "https://proton.me/support/protonmail-bridge-configure-client",
};

// https://support.gmx.com/pop-imap/imap/server.html
static GMX_COM: Known = Known {
    provider: "imap",
    imap: tls("imap.gmx.com", 993),
    smtp: tls("mail.gmx.com", 465),
    auth: PASSWORD,
    hint: "Turn on POP3 & IMAP in your GMX settings first. With two-factor authentication, enter an application-specific password.",
    help_url: "https://support.gmx.com/pop-imap/toggle.html",
};

// https://hilfe.gmx.net/pop-imap/imap/imap-serverdaten.html
static GMX_NET: Known = Known {
    provider: "imap",
    imap: tls("imap.gmx.net", 993),
    smtp: tls("mail.gmx.net", 465),
    auth: PASSWORD,
    hint: "Turn on POP3 & IMAP in your GMX settings first. With two-factor authentication, enter an application-specific password.",
    help_url: "https://hilfe.gmx.net/pop-imap/einschalten.html",
};

// https://yandex.com/support/yandex-360/customers/mail/en/mail-clients/others.html
static YANDEX: Known = Known {
    provider: "imap",
    imap: tls("imap.yandex.com", 993),
    smtp: tls("smtp.yandex.com", 465),
    auth: PASSWORD,
    hint: "Allow mail clients in your Yandex Mail settings, then enter an app password from Yandex ID.",
    help_url: "https://yandex.com/support/yandex-360/customers/mail/en/mail-clients/others.html",
};

// https://help.mail.ru/mail/login/mailer/
static MAIL_RU: Known = Known {
    provider: "imap",
    imap: tls("imap.mail.ru", 993),
    smtp: tls("smtp.mail.ru", 465),
    auth: PASSWORD,
    hint: "Enter a password for external apps from your Mail.ru security settings, not your usual password.",
    help_url: "https://help.mail.ru/mail/login/mailer/",
};

/// Zoho keeps each account in one region, and only that region's servers know
/// it. Paid organisations use the "pro" hosts.
/// https://www.zoho.com/mail/help/imap-access.html
fn zoho(region: &str, own_domain: bool, email: &str) -> ServerSettings {
    let pro = if own_domain { "pro" } else { "" };
    let server = |kind: &str, port| Endpoint {
        host: format!("{kind}{pro}.{region}"),
        port,
        security: Security::Tls,
    };
    ServerSettings {
        provider: "imap".into(),
        username: email.into(),
        imap: server("imap", 993),
        smtp: server("smtp", 465),
        auth: PASSWORD.to_vec(),
        hint: Some(
            "Turn on IMAP in Zoho Mail under Settings > Mail Accounts, which also lists your server names. With two-factor authentication, enter an application-specific password."
                .into(),
        ),
        help_url: Some("https://www.zoho.com/mail/help/imap-access.html".into()),
    }
}

/// Domains of Zoho's own mailboxes and the region that holds them.
const ZOHO: &[(&str, &str)] = &[
    ("zoho.com", "zoho.com"),
    ("zohomail.com", "zoho.com"),
    ("zoho.eu", "zoho.eu"),
    ("zohomail.eu", "zoho.eu"),
    ("zoho.in", "zoho.in"),
    ("zohomail.in", "zoho.in"),
    ("zoho.com.au", "zoho.com.au"),
    ("zohomail.com.au", "zoho.com.au"),
    ("zoho.jp", "zoho.jp"),
    ("zohomail.jp", "zoho.jp"),
    ("zohocloud.ca", "zohocloud.ca"),
    ("zoho.sa", "zoho.sa"),
    ("zohomail.sa", "zoho.sa"),
];

// The domain lists follow https://autoconfig.thunderbird.net/v1.1/<domain>.
// Regional domains missing here are still recognised by their MX records.
const DOMAINS: &[(&Known, &[&str])] = &[
    (&GOOGLE, &["gmail.com", "googlemail.com"]),
    (
        &OUTLOOK,
        &[
            "outlook.com",
            "hotmail.com",
            "live.com",
            "msn.com",
            "windowslive.com",
            "passport.com",
            "livemail.tw",
            "outlook.at",
            "outlook.be",
            "outlook.cl",
            "outlook.cz",
            "outlook.de",
            "outlook.dk",
            "outlook.es",
            "outlook.fr",
            "outlook.hu",
            "outlook.ie",
            "outlook.in",
            "outlook.it",
            "outlook.jp",
            "outlook.kr",
            "outlook.lv",
            "outlook.my",
            "outlook.ph",
            "outlook.pt",
            "outlook.sa",
            "outlook.sg",
            "outlook.sk",
            "outlook.co.id",
            "outlook.co.il",
            "outlook.co.th",
            "outlook.com.ar",
            "outlook.com.au",
            "outlook.com.br",
            "outlook.com.gr",
            "outlook.com.tr",
            "outlook.com.vn",
            "hotmail.be",
            "hotmail.ca",
            "hotmail.cl",
            "hotmail.cz",
            "hotmail.de",
            "hotmail.dk",
            "hotmail.es",
            "hotmail.fi",
            "hotmail.fr",
            "hotmail.gr",
            "hotmail.hu",
            "hotmail.it",
            "hotmail.lt",
            "hotmail.lv",
            "hotmail.my",
            "hotmail.nl",
            "hotmail.no",
            "hotmail.ph",
            "hotmail.rs",
            "hotmail.se",
            "hotmail.sg",
            "hotmail.sk",
            "hotmail.co.id",
            "hotmail.co.il",
            "hotmail.co.in",
            "hotmail.co.jp",
            "hotmail.co.kr",
            "hotmail.co.th",
            "hotmail.co.uk",
            "hotmail.co.za",
            "hotmail.com.ar",
            "hotmail.com.au",
            "hotmail.com.br",
            "hotmail.com.hk",
            "hotmail.com.tr",
            "hotmail.com.tw",
            "hotmail.com.vn",
            "live.at",
            "live.be",
            "live.ca",
            "live.cl",
            "live.cn",
            "live.de",
            "live.dk",
            "live.fi",
            "live.fr",
            "live.hk",
            "live.ie",
            "live.in",
            "live.it",
            "live.jp",
            "live.nl",
            "live.no",
            "live.ru",
            "live.se",
            "live.co.jp",
            "live.co.kr",
            "live.co.uk",
            "live.co.za",
            "live.com.ar",
            "live.com.au",
            "live.com.mx",
            "live.com.my",
            "live.com.ph",
            "live.com.pt",
            "live.com.sg",
        ],
    ),
    (&ICLOUD, &["icloud.com", "me.com", "mac.com"]),
    // yahoo.co.jp is a different company with its own servers.
    (
        &YAHOO,
        &[
            "yahoo.com",
            "ymail.com",
            "rocketmail.com",
            "myyahoo.com",
            "yahoo.ca",
            "yahoo.de",
            "yahoo.es",
            "yahoo.fr",
            "yahoo.it",
            "yahoo.se",
            "yahoo.co.in",
            "yahoo.co.nz",
            "yahoo.co.uk",
            "yahoo.com.ar",
            "yahoo.com.au",
            "yahoo.com.br",
            "yahoo.com.mx",
        ],
    ),
    (
        &AOL,
        &[
            "aol.com",
            "aim.com",
            "aol.de",
            "aol.es",
            "aol.fr",
            "aol.it",
            "aol.se",
            "aol.co.nz",
            "aol.co.uk",
            "aol.com.ar",
            "aol.com.au",
            "aol.com.br",
            "aol.com.mx",
        ],
    ),
    (&FASTMAIL, &["fastmail.com", "fastmail.fm"]),
    (
        &PROTON,
        &["proton.me", "protonmail.com", "protonmail.ch", "pm.me"],
    ),
    (
        &GMX_COM,
        &[
            "gmx.com",
            "gmx.us",
            "gmx.co.uk",
            "gmx.es",
            "gmx.fr",
            "gmx.ca",
            "gmx.ie",
            "gmx.it",
            "gmx.pt",
            "gmx.se",
        ],
    ),
    (
        &GMX_NET,
        &[
            "gmx.net", "gmx.de", "gmx.at", "gmx.ch", "gmx.eu", "gmx.org", "gmx.info", "gmx.biz",
        ],
    ),
    (
        &YANDEX,
        &[
            "yandex.com",
            "yandex.ru",
            "ya.ru",
            "yandex.by",
            "yandex.kz",
            "yandex.ua",
            "narod.ru",
        ],
    ),
    (
        &MAIL_RU,
        &["mail.ru", "inbox.ru", "list.ru", "bk.ru", "internet.ru"],
    ),
];

/// Mail exchangers that give away who hosts a domain. First match wins.
const EXCHANGERS: &[(&str, &Known)] = &[
    // https://support.google.com/a/answer/174125
    ("google.com", &GOOGLE),
    ("googlemail.com", &GOOGLE),
    // Consumer mailboxes, before the Microsoft 365 suffix that contains it.
    ("olc.protection.outlook.com", &OUTLOOK),
    // https://learn.microsoft.com/en-us/microsoft-365/enterprise/external-domain-name-system-records
    ("mail.protection.outlook.com", &MICROSOFT_365),
    // https://learn.microsoft.com/en-us/exchange/security-and-compliance/how-dane-secures-email
    ("mx.microsoft", &MICROSOFT_365),
    // As published for icloud.com itself; custom domains get the same two hosts.
    ("mail.icloud.com", &ICLOUD_CUSTOM),
    // https://www.fastmail.help/hc/en-us/articles/360060591153
    ("messagingengine.com", &FASTMAIL),
    ("am0.yahoodns.net", &YAHOO),
    ("mail.yahoo.com", &YAHOO),
    ("protonmail.ch", &PROTON),
    ("mx.yandex.net", &YANDEX),
    ("mx.yandex.ru", &YANDEX),
    ("mail.ru", &MAIL_RU),
];

pub fn google(email: &str) -> ServerSettings {
    GOOGLE.settings(email)
}

pub fn microsoft(email: &str, personal: bool) -> ServerSettings {
    if personal { &OUTLOOK } else { &MICROSOFT_365 }.settings(email)
}

pub fn by_domain(domain: &str, email: &str) -> Option<ServerSettings> {
    if let Some((_, region)) = ZOHO.iter().find(|(d, _)| *d == domain) {
        return Some(zoho(region, false, email));
    }
    // Every Microsoft 365 organisation starts out with one of these.
    if is_within(domain, "onmicrosoft.com") {
        return Some(MICROSOFT_365.settings(email));
    }
    DOMAINS
        .iter()
        .find(|(_, domains)| domains.contains(&domain))
        .map(|(known, _)| known.settings(email))
}

/// `exchangers` in order of preference, lower case, without trailing dots.
pub fn by_mx(exchangers: &[String], email: &str) -> Option<ServerSettings> {
    exchangers.iter().find_map(|host| {
        if let Some((_, region)) = ZOHO.iter().find(|(_, region)| is_within(host, region)) {
            return Some(zoho(region, true, email));
        }
        EXCHANGERS
            .iter()
            .find(|(suffix, _)| is_within(host, suffix))
            .map(|(_, known)| known.settings(email))
    })
}

/// Settings found elsewhere that point at Google or Microsoft: only the entry
/// here knows how to sign in to those.
pub fn by_imap_host(host: &str, email: &str) -> Option<ServerSettings> {
    [&GOOGLE, &MICROSOFT_365]
        .into_iter()
        .find(|known| known.imap.0 == host)
        .map(|known| known.settings(email))
}

pub fn is_within(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mx(host: &str) -> Option<ServerSettings> {
        by_mx(&[host.to_owned()], "ann@example.com")
    }

    #[test]
    fn microsoft_only_offers_oauth() {
        for domain in [
            "outlook.com",
            "hotmail.co.uk",
            "live.com",
            "msn.com",
            "acme.onmicrosoft.com",
        ] {
            let found = by_domain(domain, "ann@x").unwrap();
            assert_eq!(found.provider, "outlook", "{domain}");
            assert_eq!(found.auth, [AuthKind::OAuth], "{domain}");
            assert_eq!(found.imap.host, "outlook.office365.com");
        }
        assert_eq!(
            by_domain("outlook.com", "a").unwrap().smtp.host,
            "smtp-mail.outlook.com"
        );
        assert_eq!(
            by_domain("acme.onmicrosoft.com", "a").unwrap().smtp.host,
            "smtp.office365.com"
        );
    }

    #[test]
    fn google_offers_both_and_others_a_password() {
        let gmail = by_domain("gmail.com", "ann@gmail.com").unwrap();
        assert_eq!(gmail.auth, [AuthKind::OAuth, AuthKind::Password]);
        assert_eq!(gmail.username, "ann@gmail.com");
        for (domain, provider, imap) in [
            ("icloud.com", "icloud", "imap.mail.me.com"),
            ("yahoo.co.uk", "yahoo", "imap.mail.yahoo.com"),
            ("aol.com", "yahoo", "imap.aol.com"),
            ("fastmail.com", "fastmail", "imap.fastmail.com"),
            ("zohomail.eu", "imap", "imap.zoho.eu"),
            ("gmx.de", "imap", "imap.gmx.net"),
            ("gmx.com", "imap", "imap.gmx.com"),
            ("yandex.ru", "imap", "imap.yandex.com"),
            ("mail.ru", "imap", "imap.mail.ru"),
        ] {
            let found = by_domain(domain, "ann@x").unwrap();
            assert_eq!(
                (found.provider.as_str(), found.imap.host.as_str()),
                (provider, imap)
            );
            assert_eq!(found.auth, [AuthKind::Password], "{domain}");
            assert!(found.hint.is_some() && found.help_url.unwrap().starts_with("https://"));
        }
    }

    #[test]
    fn proton_goes_through_the_local_bridge() {
        let proton = by_domain("proton.me", "ann@proton.me").unwrap();
        for (server, port) in [(proton.imap, 1143), (proton.smtp, 1025)] {
            assert_eq!(server.host, "127.0.0.1");
            assert_eq!(server.port, port);
            assert_eq!(server.security, Security::StartTls);
        }
    }

    #[test]
    fn yahoo_japan_is_not_yahoo() {
        assert!(by_domain("yahoo.co.jp", "a").is_none());
        assert!(mx("mx1.mail.yahoo.co.jp").is_none());
    }

    #[test]
    fn exchangers_identify_the_host() {
        for (host, imap, smtp) in [
            ("aspmx.l.google.com", "imap.gmail.com", "smtp.gmail.com"),
            ("smtp.google.com", "imap.gmail.com", "smtp.gmail.com"),
            ("aspmx2.googlemail.com", "imap.gmail.com", "smtp.gmail.com"),
            (
                "acme-com.mail.protection.outlook.com",
                "outlook.office365.com",
                "smtp.office365.com",
            ),
            (
                "acme-com.o-v1.mx.microsoft",
                "outlook.office365.com",
                "smtp.office365.com",
            ),
            (
                "eur.olc.protection.outlook.com",
                "outlook.office365.com",
                "smtp-mail.outlook.com",
            ),
            ("mx.zoho.com", "imappro.zoho.com", "smtppro.zoho.com"),
            ("mx2.zoho.eu", "imappro.zoho.eu", "smtppro.zoho.eu"),
            (
                "in1-smtp.messagingengine.com",
                "imap.fastmail.com",
                "smtp.fastmail.com",
            ),
            (
                "mx01.mail.icloud.com",
                "imap.mail.me.com",
                "smtp.mail.me.com",
            ),
        ] {
            let found = mx(host).unwrap();
            assert_eq!(
                (found.imap.host.as_str(), found.smtp.host.as_str()),
                (imap, smtp),
                "{host}"
            );
            assert_eq!(found.username, "ann@example.com");
        }
    }

    #[test]
    fn lookalike_exchangers_are_ignored() {
        for host in [
            "evilgoogle.com",
            "google.com.evil.net",
            "mx.notzoho.com",
            "mx.example.com",
        ] {
            assert!(mx(host).is_none(), "{host}");
        }
    }
}
