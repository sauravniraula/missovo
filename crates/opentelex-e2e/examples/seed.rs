//! Starts a mail server with some mail in it and prints how to connect.

use std::time::{SystemTime, UNIX_EPOCH};

use opentelex_e2e::seed::{self, ANN, BOB, MEI};
use opentelex_e2e::{PASSWORD, Server};

fn main() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    println!("Starting the server (the first run builds its image)...");
    let server = Server::start("seed", 50_000);
    seed::fill(&server, now.as_secs() as i64);

    let settings = server.settings("");
    println!("\nAdd these accounts with manual server settings:\n");
    for (name, email) in [ANN, BOB, MEI] {
        println!("  {email:<18} password {PASSWORD}  ({name})");
    }
    println!(
        "\n  IMAP  {} port {}, no encryption",
        settings.imap.host, settings.imap.port
    );
    println!(
        "  SMTP  {} port {}, no encryption",
        settings.smtp.host, settings.smtp.port
    );
    println!("\nThe accounts can write to each other and to any other name @opentelex.test,");
    println!("but nothing leaves this computer. nobody@opentelex.test is always refused.");
    println!("\nRun this again for a fresh server. To remove it:");
    println!("  docker rm --force {}", server.container());
}
