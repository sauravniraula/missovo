use std::io::Read;
use std::net::TcpStream;
use std::process::Command;
use std::time::{Duration, Instant};

use opentelex_core::models::{AuthKind, Endpoint, Security, ServerSettings};

use crate::imap::Mailbox;

/// Every address at opentelex.test exists and has this password, except those
/// starting with "nobody@" (refused) and "full@" (temporarily refused).
pub const PASSWORD: &str = "opentelex";

const IMAGE: &str = "opentelex-e2e";
const HOST: &str = "127.0.0.1";

/// A mail server in a container named `opentelex-e2e-<name>`. It keeps running
/// when this is dropped; see `remove`.
pub struct Server {
    container: String,
    base: u16,
}

impl Server {
    /// Builds the image if needed and starts an empty server, replacing one of
    /// the same name. `base` is added to the usual port numbers.
    pub fn start(name: &str, base: u16) -> Server {
        let context = concat!(env!("CARGO_MANIFEST_DIR"), "/docker");
        docker(&["build", "--quiet", "--tag", IMAGE, context]);
        let server = Server {
            container: format!("opentelex-e2e-{name}"),
            base,
        };
        server.remove();
        let ports = [143, 465, 587, 993].map(|p| format!("{HOST}:{}:{p}", base + p));
        let mut run = vec!["run", "--detach", "--name", &server.container];
        for port in &ports {
            run.extend(["--publish", port]);
        }
        run.push(IMAGE);
        docker(&run);
        server.wait_until_ready();
        server
    }

    /// Goes offline, keeping its mail.
    pub fn stop(&self) {
        docker(&["stop", "--time", "2", &self.container]);
    }

    pub fn start_again(&self) {
        docker(&["start", &self.container]);
        self.wait_until_ready();
    }

    pub fn remove(&self) {
        docker(&["rm", "--force", "--volumes", &self.container]);
    }

    pub fn container(&self) -> &str {
        &self.container
    }

    /// Without encryption, which Opentelex allows for loopback addresses.
    pub fn settings(&self, email: &str) -> ServerSettings {
        ServerSettings {
            provider: "imap".into(),
            username: email.into(),
            imap: self.endpoint(143, Security::None),
            smtp: self.endpoint(587, Security::None),
            auth: vec![AuthKind::Password],
            hint: None,
            help_url: None,
        }
    }

    /// Encrypted with a self-signed certificate. Opentelex only accepts that from
    /// Proton Bridge, so the settings claim to be for that.
    pub fn encrypted_settings(&self, email: &str, security: Security) -> ServerSettings {
        let (imap, smtp) = match security {
            Security::Tls => (993, 465),
            _ => (143, 587),
        };
        ServerSettings {
            provider: "proton".into(),
            imap: self.endpoint(imap, security),
            smtp: self.endpoint(smtp, security),
            ..self.settings(email)
        }
    }

    /// A second mail client, independent of the code under test.
    pub fn mailbox(&self, email: &str) -> Mailbox {
        Mailbox::open((HOST, self.base + 143), email, PASSWORD).expect("signing in over IMAP")
    }

    fn endpoint(&self, port: u16, security: Security) -> Endpoint {
        Endpoint {
            host: HOST.into(),
            port: self.base + port,
            security,
        }
    }

    fn wait_until_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        // Docker accepts connections before the server does, so wait for the
        // greetings.
        while !(greets(self.base + 143) && greets(self.base + 587)) {
            assert!(
                Instant::now() < deadline,
                "{} did not start; see `docker logs {}`",
                self.container,
                self.container
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn greets(port: u16) -> bool {
    let Ok(mut tcp) = TcpStream::connect((HOST, port)) else {
        return false;
    };
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(2)));
    matches!(tcp.read(&mut [0; 64]), Ok(n) if n > 0)
}

fn docker(args: &[&str]) {
    let output = Command::new("docker")
        .args(args)
        .output()
        .expect("docker should be installed");
    assert!(
        output.status.success(),
        "docker {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
}
