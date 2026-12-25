use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::FuturesOrdered;
use futures_util::{FutureExt, StreamExt};
use hickory_resolver::TokioResolver;
use hickory_resolver::proto::rr::RData;
use opentelex_core::Result;
use opentelex_core::models::{AuthKind, Endpoint, Security, ServerSettings};
use tokio::time::{Instant, timeout_at};

use crate::address::{Address, hostname};
use crate::{autoconfig, providers};

/// All lookups together, not each.
const BUDGET: Duration = Duration::from_secs(5);

type Lookup<'a> = BoxFuture<'a, Option<ServerSettings>>;

/// Known providers first, then MX hints, autoconfig and SRV records.
/// Falls back to a guess the user can edit; only an invalid address is an error.
pub async fn detect(email: &str) -> Result<ServerSettings> {
    let address = Address::parse(email)?;
    if let Some(known) = providers::by_domain(&address.domain, &address.full) {
        return Ok(known);
    }
    let dns = resolver();
    let http = autoconfig::client(BUDGET);

    let mut lookups: Vec<Lookup> = Vec::new();
    if let Some(dns) = &dns {
        lookups.push(by_mx(dns, &address).boxed());
    }
    if let Some(http) = &http {
        for url in autoconfig::domain_urls(&address) {
            let address = &address;
            lookups.push(async move { autoconfig::fetch(http, &url, address).await }.boxed());
        }
        let url = autoconfig::ispdb_url(&address);
        let address = &address;
        lookups.push(async move { autoconfig::fetch(http, &url, address).await }.boxed());
    }
    if let Some(dns) = &dns {
        lookups.push(by_srv(dns, &address).boxed());
    }
    let found = first_found(lookups, BUDGET).await;
    Ok(found.unwrap_or_else(|| guess(&address)))
}

/// Runs every lookup at once and takes the earliest in the list that finds
/// something. Answers that are in when the budget runs out still count.
async fn first_found(lookups: Vec<Lookup<'_>>, budget: Duration) -> Option<ServerSettings> {
    let deadline = Instant::now() + budget;
    let mut answers: FuturesOrdered<_> = lookups
        .into_iter()
        .map(|lookup| timeout_at(deadline, lookup))
        .collect();
    while let Some(answer) = answers.next().await {
        if let Ok(Some(settings)) = answer {
            return Some(settings);
        }
    }
    None
}

fn resolver() -> Option<TokioResolver> {
    let mut builder = TokioResolver::builder_tokio().ok()?;
    let options = builder.options_mut();
    options.timeout = Duration::from_secs(2);
    options.attempts = 2;
    builder.build().ok()
}

async fn by_mx(dns: &TokioResolver, address: &Address) -> Option<ServerSettings> {
    let answer = dns.mx_lookup(format!("{}.", address.domain)).await.ok()?;
    let mut exchangers: Vec<(u16, String)> = answer
        .answers()
        .iter()
        .filter_map(|record| match &record.data {
            RData::MX(mx) => Some((mx.preference, hostname(&mx.exchange.to_ascii())?)),
            _ => None,
        })
        .collect();
    exchangers.sort();
    let hosts: Vec<String> = exchangers.into_iter().map(|(_, host)| host).collect();
    providers::by_mx(&hosts, &address.full)
}

#[derive(Clone)]
struct Service {
    priority: u16,
    weight: u16,
    host: String,
    port: u16,
}

/// RFC 6186, with the implicit TLS submission service from RFC 8314.
async fn by_srv(dns: &TokioResolver, address: &Address) -> Option<ServerSettings> {
    let find = |service: &'static str| async move {
        let name = format!("{service}._tcp.{}.", address.domain);
        let Ok(answer) = dns.srv_lookup(name).await else {
            return Vec::new();
        };
        let services = answer
            .answers()
            .iter()
            .filter_map(|record| match &record.data {
                // A target of "." says the service is not offered.
                RData::SRV(srv) => Some(Service {
                    priority: srv.priority,
                    weight: srv.weight,
                    host: hostname(&srv.target.to_ascii())?,
                    port: srv.port,
                }),
                _ => None,
            });
        services.collect()
    };
    let (imaps, imap, submissions, submission) = tokio::join!(
        find("_imaps"),
        find("_imap"),
        find("_submissions"),
        find("_submission")
    );
    let imap = best(imaps, Security::Tls).or_else(|| best(imap, Security::StartTls))?;
    let smtp = best(submissions, Security::Tls).or_else(|| best(submission, Security::StartTls))?;
    Some(from_srv(imap, smtp, address))
}

fn best(services: Vec<Service>, security: Security) -> Option<Endpoint> {
    let chosen = services
        .into_iter()
        .filter(|s| s.port != 0)
        .min_by_key(|s| (s.priority, u16::MAX - s.weight))?;
    Some(Endpoint {
        host: chosen.host,
        port: chosen.port,
        security,
    })
}

fn from_srv(imap: Endpoint, smtp: Endpoint, address: &Address) -> ServerSettings {
    if let Some(known) = providers::by_imap_host(&imap.host, &address.full) {
        return known;
    }
    // DNS answers can be forged, so RFC 6186 wants the user to confirm hosts
    // outside their own domain before a password goes there.
    let foreign = [&imap.host, &smtp.host]
        .into_iter()
        .find(|host| !providers::is_within(host, &address.domain));
    let hint = foreign.map(|host| {
        format!(
            "{} says its mail is handled by {host}. Only continue if you recognise that name.",
            address.domain
        )
    });
    password_settings(imap, smtp, hint, address)
}

fn guess(address: &Address) -> ServerSettings {
    let server = |name: &str, port| Endpoint {
        host: format!("{name}.{}", address.domain),
        port,
        security: Security::Tls,
    };
    let hint = format!(
        "No settings were found for {}, so these are a guess. Check them with your email provider.",
        address.domain
    );
    password_settings(
        server("imap", 993),
        server("smtp", 465),
        Some(hint),
        address,
    )
}

fn password_settings(
    imap: Endpoint,
    smtp: Endpoint,
    hint: Option<String>,
    address: &Address,
) -> ServerSettings {
    ServerSettings {
        provider: "imap".into(),
        username: address.full.clone(),
        imap,
        smtp,
        auth: vec![AuthKind::Password],
        hint,
        help_url: None,
    }
}

#[cfg(test)]
mod tests {
    use opentelex_core::Error;
    use tokio::time::sleep;

    use super::*;

    fn ann() -> Address {
        Address::parse("ann@example.com").unwrap()
    }

    fn after(millis: u64, name: Option<&'static str>) -> Lookup<'static> {
        async move {
            sleep(Duration::from_millis(millis)).await;
            name.map(|name| ServerSettings {
                username: name.into(),
                ..guess(&ann())
            })
        }
        .boxed()
    }

    #[tokio::test]
    async fn known_domains_need_no_network_and_bad_addresses_fail() {
        assert_eq!(detect(" ann@Gmail.com ").await.unwrap().provider, "gmail");
        assert!(matches!(detect("ann").await, Err(Error::Invalid(_))));
    }

    #[tokio::test(start_paused = true)]
    async fn order_beats_speed_and_lookups_overlap() {
        let start = Instant::now();
        let lookups = vec![
            after(1000, None),
            after(1200, Some("second")),
            after(10, Some("third")),
        ];
        let found = first_found(lookups, BUDGET).await.unwrap();
        assert_eq!(found.username, "second");
        assert!(start.elapsed() < Duration::from_millis(1300));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stuck_lookup_does_not_lose_later_answers() {
        let start = Instant::now();
        let lookups = vec![after(60_000, Some("stuck")), after(10, Some("quick"))];
        assert_eq!(
            first_found(lookups, BUDGET).await.unwrap().username,
            "quick"
        );
        assert!(start.elapsed() <= BUDGET + Duration::from_millis(10));
        assert!(
            first_found(vec![after(60_000, Some("stuck"))], BUDGET)
                .await
                .is_none()
        );
        assert!(first_found(Vec::new(), BUDGET).await.is_none());
    }

    #[test]
    fn srv_uses_priority_then_weight() {
        let service = |priority, weight, host: &str| Service {
            priority,
            weight,
            host: host.into(),
            port: 993,
        };
        let services = vec![service(10, 90, "c"), service(0, 1, "a"), service(0, 5, "b")];
        assert_eq!(best(services, Security::Tls).unwrap().host, "b");
        assert!(best(Vec::new(), Security::Tls).is_none());
    }

    #[test]
    fn srv_hosts_elsewhere_ask_for_confirmation() {
        let server = |host: &str| Endpoint {
            host: host.into(),
            port: 993,
            security: Security::Tls,
        };
        let own = from_srv(server("mx.example.com"), server("example.com"), &ann());
        assert_eq!(own.hint, None);
        let other = from_srv(
            server("mx.example.com"),
            server("mail.notexample.com"),
            &ann(),
        );
        assert!(other.hint.unwrap().contains("mail.notexample.com"));
        let google = from_srv(server("imap.gmail.com"), server("smtp.gmail.com"), &ann());
        assert_eq!(google.provider, "gmail");
    }

    #[test]
    fn the_guess_is_encrypted_and_says_so() {
        let guess = guess(&ann());
        assert_eq!(guess.imap.host, "imap.example.com");
        assert_eq!(guess.smtp.host, "smtp.example.com");
        assert_eq!(
            (guess.imap.security, guess.smtp.security),
            (Security::Tls, Security::Tls)
        );
        assert!(guess.hint.unwrap().contains("guess"));
    }

    /// Needs the network: cargo test -p opentelex-auth -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn live_lookups() {
        for domain in [
            "google.com",
            "microsoft.com",
            "zoho.uk",
            "messagingengine.com",
            "posteo.de",
            "mailbox.org",
            "ionos.com",
            "example.com",
            "no-such-domain-opentelex.org",
        ] {
            let start = Instant::now();
            let found = detect(&format!("ann@{domain}")).await.unwrap();
            println!(
                "{domain}: {} {}:{} {}:{} {:?} {:?} in {:?}",
                found.provider,
                found.imap.host,
                found.imap.port,
                found.smtp.host,
                found.smtp.port,
                found.auth,
                found.hint,
                start.elapsed()
            );
            assert!(start.elapsed() < Duration::from_secs(6));
        }
    }
}
