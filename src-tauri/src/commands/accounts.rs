use missovo_auth::OauthClient;
use missovo_core::models::{Account, AuthKind, ServerSettings};
use missovo_core::{Credential, MailAccess};
use missovo_sync::Event;
use serde::Deserialize;
use tauri::{AppHandle, Runtime, State};
use tauri_plugin_opener::OpenerExt;

use crate::state::{AppState, Reply, blocking};

/// No `Debug`: it holds the password.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewAccount {
    email: String,
    display_name: String,
    password: String,
    server: ServerSettings,
}

#[tauri::command]
pub async fn list_accounts(state: State<'_, AppState>) -> Reply<Vec<Account>> {
    state.store(|store| store.accounts()).await
}

#[tauri::command]
pub async fn detect_settings(email: String) -> Reply<ServerSettings> {
    // The compiler cannot prove this future `Send`, so it gets its own thread.
    blocking(move || tauri::async_runtime::block_on(missovo_auth::detect(email.trim()))).await
}

#[tauri::command]
pub async fn add_account(state: State<'_, AppState>, input: NewAccount) -> Reply<Account> {
    let NewAccount {
        email,
        display_name,
        password,
        server,
    } = input;
    let email = email.trim().to_owned();
    let _guard = state.accounts.lock().await;
    if find(&state, &email).await?.is_some() {
        return Err(format!("{email} is already set up."));
    }
    verify(&server, &Credential::Password(password.clone())).await?;

    let account = state
        .store(move |store| {
            store.add_account(&email, display_name.trim(), AuthKind::Password, &server)
        })
        .await?;
    let id = account.id;
    if let Err(e) = state
        .auth(move |auth| auth.save_password(id, &password))
        .await
    {
        roll_back(&state, id).await;
        return Err(e);
    }
    finish_adding(&state, id).await
}

#[tauri::command]
pub async fn add_account_oauth<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    provider: String,
    email: String,
    display_name: String,
) -> Reply<Account> {
    let repairing = find(&state, email.trim()).await?;
    refuse_password_account(repairing.as_ref())?;

    // Not under the lock: the user may leave the browser open for minutes.
    let sign_in = state
        .auth
        .sign_in(&provider, email.trim(), |url| {
            app.opener()
                .open_url(url, None::<&str>)
                .map_err(|_| missovo_core::Error::Invalid("Could not open your browser.".into()))
        })
        .await
        .map_err(|e| e.to_string())?;

    let _guard = state.accounts.lock().await;
    let existing = find(&state, &sign_in.email).await?;
    refuse_password_account(existing.as_ref())?;
    if let Some(account) = repairing
        && existing.as_ref().map(|found| found.id) != Some(account.id)
    {
        return Err(format!(
            "You signed in as {}, but this account is {}. Nothing was changed.",
            sign_in.email, account.email
        ));
    }

    if let Some(account) = existing {
        // Signing in again repairs the account; its mail stays.
        let id = account.id;
        state.engine.remove_account(id).await;
        let saved = state.auth(move |auth| auth.save_sign_in(id, sign_in)).await;
        let checked = match saved {
            Ok(()) => verify_stored(&state, &account).await,
            Err(e) => Err(e),
        };
        return resume(&state, id, checked).await;
    }

    let (address, server) = (sign_in.email.clone(), sign_in.server.clone());
    let account = state
        .store(move |store| {
            store.add_account(&address, display_name.trim(), AuthKind::OAuth, &server)
        })
        .await?;
    let id = account.id;
    let saved = state.auth(move |auth| auth.save_sign_in(id, sign_in)).await;
    let checked = match saved {
        Ok(()) => verify_stored(&state, &account).await,
        Err(e) => Err(e),
    };
    if let Err(e) = checked {
        roll_back(&state, id).await;
        return Err(e);
    }
    finish_adding(&state, id).await
}

#[tauri::command]
pub async fn update_account(
    state: State<'_, AppState>,
    id: i64,
    display_name: String,
    color: String,
    signature: String,
) -> Reply<Account> {
    let account = state
        .store(move |store| store.update_account(id, display_name.trim(), &color, &signature))
        .await?;
    state.changed(Event::AccountsChanged);
    Ok(account)
}

#[tauri::command]
pub async fn set_account_password(
    state: State<'_, AppState>,
    id: i64,
    password: String,
) -> Reply<()> {
    let _guard = state.accounts.lock().await;
    let account = state.store(move |store| store.account(id)).await?;
    if account.auth != AuthKind::Password {
        return Err("This account signs in through the browser. Sign in again instead.".into());
    }
    verify(&account.server, &Credential::Password(password.clone())).await?;

    state.engine.remove_account(id).await;
    let saved = state
        .auth(move |auth| auth.save_password(id, &password))
        .await;
    resume(&state, id, saved).await.map(|_| ())
}

#[tauri::command]
pub async fn remove_account(state: State<'_, AppState>, id: i64) -> Reply<()> {
    let _guard = state.accounts.lock().await;
    state.store(move |store| store.account(id)).await?;
    state.engine.remove_account(id).await;
    if let Err(e) = state.store(move |store| store.remove_account(id)).await {
        state.engine.add_account(id);
        return Err(e);
    }
    let forgotten = state.auth(move |auth| auth.forget(id)).await;
    tracing::info!(account = id, "account removed");
    announce(&state);
    forgotten.map_err(|e| {
        format!("The account was removed, but its saved sign-in is still in the keychain: {e}")
    })
}

#[tauri::command]
pub async fn sync_now(state: State<'_, AppState>, account_id: Option<i64>) -> Reply<()> {
    state.engine.sync_now(account_id);
    Ok(())
}

#[tauri::command]
pub async fn oauth_clients(state: State<'_, AppState>) -> Reply<Vec<OauthClient>> {
    state.auth(|auth| auth.oauth_clients()).await
}

#[tauri::command]
pub async fn set_oauth_client(
    state: State<'_, AppState>,
    provider: String,
    client_id: String,
    client_secret: Option<String>,
) -> Reply<()> {
    state
        .auth(move |auth| {
            auth.set_oauth_client(
                &provider,
                client_id.trim(),
                client_secret.as_deref().map(str::trim),
            )
        })
        .await
}

async fn find(state: &AppState, email: &str) -> Reply<Option<Account>> {
    let email = email.to_lowercase();
    state
        .store(move |store| {
            let accounts = store.accounts()?;
            Ok(accounts
                .into_iter()
                .find(|account| account.email.to_lowercase() == email))
        })
        .await
}

fn refuse_password_account(existing: Option<&Account>) -> Reply<()> {
    match existing {
        Some(account) if account.auth == AuthKind::Password => Err(format!(
            "{} is already set up with a password. Remove it first to sign in through the browser.",
            account.email
        )),
        _ => Ok(()),
    }
}

/// Signs in to both servers without changing anything.
async fn verify(server: &ServerSettings, credential: &Credential) -> Reply<()> {
    missovo_sync::verify(server, credential)
        .await
        .map_err(|e| format!("Incoming mail (IMAP): {e}"))?;
    missovo_smtp::verify(server, credential)
        .await
        .map_err(|e| format!("Outgoing mail (SMTP): {e}"))
}

async fn verify_stored(state: &AppState, account: &Account) -> Reply<()> {
    let credential = state
        .auth
        .credential(account)
        .await
        .map_err(|e| e.to_string())?;
    verify(&account.server, &credential).await
}

async fn finish_adding(state: &AppState, id: i64) -> Reply<Account> {
    state.engine.add_account(id);
    tracing::info!(account = id, "account added");
    announce(state);
    state.store(move |store| store.account(id)).await
}

/// Restarts sync for an account that was stopped to change its credentials.
async fn resume(state: &AppState, id: i64, outcome: Reply<()>) -> Reply<Account> {
    let account = state
        .store({
            let repaired = outcome.is_ok();
            move |store| {
                if repaired {
                    store.set_status(id, "idle", None, None)?;
                }
                store.account(id)
            }
        })
        .await;
    state.engine.add_account(id);
    state.changed(Event::AccountsChanged);
    outcome?;
    account
}

async fn roll_back(state: &AppState, id: i64) {
    if let Err(e) = state.auth(move |auth| auth.forget(id)).await {
        tracing::warn!(account = id, "could not remove a saved sign-in: {e}");
    }
    if let Err(e) = state.store(move |store| store.remove_account(id)).await {
        tracing::warn!(account = id, "could not undo adding an account: {e}");
    }
}

fn announce(state: &AppState) {
    state.changed(Event::AccountsChanged);
    state.changed(Event::MailChanged);
    state.changed(Event::OutboxChanged);
}
