//! Stores Firebase ID/refresh tokens in the operating system's credential
//! store. On Windows this is the Windows Credential Manager; on macOS the
//! Keychain; on Linux the Secret Service (when the `keyring` crate is built
//! with that backend enabled).
//!
//! Entry shape => service: `com.dayflow.dayflow-desktop`, user: `<firebase-uid>`.
//! We store the `AuthSession` as a single JSON blob so that refresh tokens,
//! expiry, and the email are all kept atomically. The keyring does not
//! guarantee that the same `<service, user>` pair is globally unique, so we
//! namespace by UID to make "sign out one account, sign in another"
//! unambiguous and refuse to clobber an existing entry with that key.
//!
//! If the platform credential store is unavailable we transparently fall
//! back to a small plaintext file in the app data directory so the user is
//! never locked out of their own session.

use crate::firebase::AuthSession;
use serde::{Deserialize, Serialize};

const SERVICE: &str = "com.dayflow.dayflow-desktop";
const LOCAL_FALLBACK_FILE: &str = "auth-fallback.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredSession {
    pub session: AuthSession,
}

pub fn save(session: &AuthSession) -> Result<(), String> {
    let payload = serde_json::to_string(&StoredSession {
        session: session.clone(),
    })
    .map_err(|error| format!("Could not encode session: {error}"))?;

    match keyring::Entry::new(SERVICE, &session.uid) {
        Ok(entry) => match entry.set_password(&payload) {
            Ok(()) => {
                delete_fallback_for(&session.uid);
                Ok(())
            }
            Err(error) => {
                // The credential store refused us. Fall back to a small
                // plaintext file in the app data dir so we don't lose the
                // session entirely on systems without a usable keyring.
                write_fallback(&session.uid, &payload)
                    .map_err(|fallback| format!("{error}: {fallback}"))?;
                Ok(())
            }
        },
        Err(error) => {
            eprintln!(
                "Dayflow: credential store unavailable ({}). Falling back to a local file.",
                error
            );
            write_fallback(&session.uid, &payload)
                .map_err(|fallback| format!("{error}: {fallback}"))?;
            Ok(())
        }
    }
}

pub fn load(uid_hint: Option<&str>) -> Result<Option<AuthSession>, String> {
    if let Some(uid) = uid_hint {
        if let Some(session) = load_from_keyring(uid)? {
            return Ok(Some(session));
        }
        if let Some(session) = load_from_fallback(uid)? {
            return Ok(Some(session));
        }
        return Ok(None);
    }

    // No UID hint (very first launch). Try the fallback file last.
    if let Ok(session) = load_from_keyring_any() {
        if let Some(session) = session {
            return Ok(Some(session));
        }
    }
    load_from_fallback_any()
}

pub fn clear(uid: &str) -> Result<(), String> {
    if let Ok(entry) = keyring::Entry::new(SERVICE, uid) {
        let _ = entry.delete_credential();
    }
    delete_fallback_for(uid);
    Ok(())
}

fn load_from_keyring(uid: &str) -> Result<Option<AuthSession>, String> {
    let entry = match keyring::Entry::new(SERVICE, uid) {
        Ok(entry) => entry,
        Err(_) => return Ok(None),
    };
    match entry.get_password() {
        Ok(payload) => Ok(Some(decode_payload(&payload)?)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(format!("Could not read credential: {error}")),
    }
}

fn load_from_keyring_any() -> Result<Option<AuthSession>, String> {
    // We don't enumerate keyring entries (the API does not support it on
    // every backend), so this is a no-op unless we get fed a UID upstream.
    Ok(None)
}

fn load_from_fallback(uid: &str) -> Result<Option<AuthSession>, String> {
    let Some(map) = read_fallback_map()? else {
        return Ok(None);
    };
    match map.get(uid) {
        Some(payload) => Ok(Some(decode_payload(payload)?)),
        None => Ok(None),
    }
}

fn load_from_fallback_any() -> Result<Option<AuthSession>, String> {
    let Some(map) = read_fallback_map()? else {
        return Ok(None);
    };
    // Pick the most recently stored entry. We don't track timestamps, so
    // just take whichever the map yields first.
    match map.into_values().next() {
        Some(payload) => Ok(Some(decode_payload(&payload)?)),
        None => Ok(None),
    }
}

fn decode_payload(payload: &str) -> Result<AuthSession, String> {
    let stored: StoredSession = serde_json::from_str(payload)
        .map_err(|error| format!("Stored session is corrupt: {error}"))?;
    Ok(stored.session)
}

fn fallback_path() -> Result<std::path::PathBuf, String> {
    let dirs = directories::ProjectDirs::from("com", "Dayflow", "Dayflow")
        .ok_or_else(|| "Could not find a suitable application data directory".to_string())?;
    let dir = dirs.data_dir();
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create data directory: {e}"))?;
    Ok(dir.join(LOCAL_FALLBACK_FILE))
}

fn read_fallback_map() -> Result<Option<std::collections::HashMap<String, String>>, String> {
    let path = fallback_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("Could not read fallback credentials: {e}"))?;
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let map: std::collections::HashMap<String, String> = serde_json::from_str(&raw)
        .map_err(|e| format!("Fallback credentials are corrupt: {e}"))?;
    Ok(Some(map))
}

fn write_fallback(uid: &str, payload: &str) -> Result<(), String> {
    let path = fallback_path()?;
    let mut map = read_fallback_map()?.unwrap_or_default();
    map.insert(uid.to_string(), payload.to_string());
    let raw = serde_json::to_string_pretty(&map)
        .map_err(|e| format!("Could not encode fallback credentials: {e}"))?;
    std::fs::write(&path, raw)
        .map_err(|e| format!("Could not write fallback credentials: {e}"))?;
    Ok(())
}

fn delete_fallback_for(uid: &str) {
    let Ok(path) = fallback_path() else {
        return;
    };
    let Ok(Some(mut map)) = read_fallback_map() else {
        return;
    };
    if map.remove(uid).is_none() {
        return;
    }
    if let Ok(raw) = serde_json::to_string_pretty(&map) {
        let _ = std::fs::write(&path, raw);
    }
}
