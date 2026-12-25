//! Puts Opentelex's registrations with Google and Microsoft into the build. They
//! come from the environment or from `config/oauth.env`, never from Git. The
//! values go to a file, because Cargo keeps and prints what a build script says.

use std::path::Path;
use std::{env, fs};

fn main() {
    let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config");
    // The folder, so that adding the file is noticed too.
    println!("cargo:rerun-if-changed={}", config.display());
    let file = fs::read_to_string(config.join("oauth.env")).unwrap_or_default();
    let value = |name: &str| {
        println!("cargo:rerun-if-env-changed={name}");
        let line = |line: &str| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == name).then(|| value.trim().trim_matches(['"', '\'']).to_owned())
        };
        env::var(name)
            .ok()
            .or_else(|| file.lines().find_map(line))
            .filter(|value| !value.is_empty())
    };

    let google = value("OPENTELEX_GOOGLE_CLIENT_ID");
    let secret = value("OPENTELEX_GOOGLE_CLIENT_SECRET");
    let microsoft = value("OPENTELEX_MICROSOFT_CLIENT_ID");
    // No message may repeat a value.
    if let Some(id) = &google {
        assert!(
            id.ends_with(".apps.googleusercontent.com"),
            "OPENTELEX_GOOGLE_CLIENT_ID has to end in .apps.googleusercontent.com"
        );
        assert!(
            secret.is_some(),
            "OPENTELEX_GOOGLE_CLIENT_SECRET is missing; Google expects it from desktop apps"
        );
    }
    if let Some(id) = &microsoft {
        assert!(
            id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'),
            "OPENTELEX_MICROSOFT_CLIENT_ID has to be the Application (client) ID"
        );
    }

    let code = format!(
        "pub const GOOGLE_ID: Option<&str> = {google:?};\n\
         pub const GOOGLE_SECRET: Option<&str> = {secret:?};\n\
         pub const MICROSOFT_ID: Option<&str> = {microsoft:?};\n"
    );
    let out = env::var("OUT_DIR").expect("Cargo sets OUT_DIR");
    fs::write(Path::new(&out).join("registered.rs"), code).expect("OUT_DIR can be written");
}
