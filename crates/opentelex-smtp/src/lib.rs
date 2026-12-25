//! SMTP submission.

mod client;
#[cfg(test)]
mod tests;

use opentelex_core::models::ServerSettings;
use opentelex_core::{Credential, Result};

use client::{Client, Options};

/// Connects and signs in without sending anything.
pub async fn verify(server: &ServerSettings, credential: &Credential) -> Result<()> {
    verify_with(server, credential, &Options::default()).await
}

#[derive(Debug)]
pub enum SendError {
    /// Nothing was accepted; trying again later is safe.
    Retry(opentelex_core::Error),
    /// Refused for good, or the outcome is unknown and a retry could duplicate it.
    Final(opentelex_core::Error),
}

/// Sends `raw` unchanged to every recipient, or to nobody if one is refused.
///
/// A rejected sign-in is `Final(Error::Auth)`; nothing was sent in that case, so
/// a caller holding a stale access token may refresh it and call again.
pub async fn send(
    server: &ServerSettings,
    credential: &Credential,
    sender: &str,
    recipients: &[String],
    raw: &[u8],
) -> std::result::Result<(), SendError> {
    send_with(
        server,
        credential,
        sender,
        recipients,
        raw,
        &Options::default(),
    )
    .await
}

async fn verify_with(
    server: &ServerSettings,
    credential: &Credential,
    options: &Options,
) -> Result<()> {
    let signed_in = async {
        let mut client = Client::connect(server, options).await?;
        client.sign_in(&server.username, credential).await?;
        client.quit().await;
        Ok(())
    };
    signed_in
        .await
        .map_err(|(SendError::Retry(e) | SendError::Final(e))| e)
}

async fn send_with(
    server: &ServerSettings,
    credential: &Credential,
    sender: &str,
    recipients: &[String],
    raw: &[u8],
    options: &Options,
) -> std::result::Result<(), SendError> {
    client::check_envelope(sender, recipients)?;
    let mut client = Client::connect(server, options).await?;
    client.sign_in(&server.username, credential).await?;
    let result = client.deliver(sender, recipients, raw).await;
    client.quit().await;
    result
}
