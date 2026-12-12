use serde::{Deserialize, Serialize};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub struct FirebaseConfig {
    pub api_key: &'static str,
    #[allow(dead_code)]
    pub auth_domain: &'static str,
    pub project_id: &'static str,
}

/// The Firebase web app configuration for the `dayflow-ce53a` project.
///
/// The web API key here is a *client* key: it ships inside every browser build of
/// the app and is not a secret. It is safe to embed here, but it should be
/// restricted in the Google Cloud console (API key restrictions + the
/// Identity Toolkit / Firestore APIs only). Never embed a service-account
/// private key in this desktop app.
pub const CONFIG: FirebaseConfig = FirebaseConfig {
    api_key: "AIzaSyDZZipgsDV6aeD2q23SpqIMNVMLSgHzHPY",
    auth_domain: "dayflow-ce53a.firebaseapp.com",
    project_id: "dayflow-ce53a",
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthSession {
    pub uid: String,
    pub email: String,
    pub id_token: String,
    pub refresh_token: String,
    /// Unix seconds at which `id_token` stops being accepted.
    pub expires_at: i64,
}

#[derive(Deserialize)]
struct IdentityResponse {
    #[serde(rename = "localId", default)]
    local_id: String,
    #[serde(rename = "userId", default)]
    user_id: String,
    #[serde(rename = "idToken", default)]
    id_token: String,
    #[serde(rename = "refreshToken", default)]
    refresh_token: String,
    #[serde(rename = "expiresIn", default)]
    expires_in: String,
    #[serde(rename = "email", default)]
    email: String,
}

pub fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("Dayflow/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| format!("Could not create an HTTP client: {error}"))
}

pub fn sign_in(
    config: &FirebaseConfig,
    client: &reqwest::blocking::Client,
    email: &str,
    password: &str,
) -> Result<AuthSession, String> {
    let url = format!(
        "https://identitytoolkit.googleapis.com/v1/accounts:signInWithPassword?key={}",
        config.api_key
    );
    let body = serde_json::json!({
        "email": email,
        "password": password,
        "returnSecureToken": true,
    });
    authenticate(config, client, &url, body, email)
}

pub fn sign_up(
    config: &FirebaseConfig,
    client: &reqwest::blocking::Client,
    email: &str,
    password: &str,
) -> Result<AuthSession, String> {
    let url = format!(
        "https://identitytoolkit.googleapis.com/v1/accounts:signUp?key={}",
        config.api_key
    );
    let body = serde_json::json!({
        "email": email,
        "password": password,
        "returnSecureToken": true,
    });
    authenticate(config, client, &url, body, email)
}

pub fn refresh(
    config: &FirebaseConfig,
    client: &reqwest::blocking::Client,
    refresh_token: &str,
    fallback_email: &str,
) -> Result<AuthSession, String> {
    let url = format!(
        "https://identitytoolkit.googleapis.com/v1/accounts:refresh?key={}",
        config.api_key
    );
    let body = serde_json::json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
    });

    let response = client
        .post(&url)
        .json(&body)
        .send()
        .map_err(|error| network_error(&error))?;

    let status = response.status();
    let text = response.text().map_err(|error| network_error(&error))?;
    if !status.is_success() {
        return Err(friendly_error(&text, status.as_u16()));
    }

    let parsed: IdentityResponse = serde_json::from_str(&text)
        .map_err(|error| format!("Unexpected response from Firebase: {error}"))?;
    if parsed.id_token.is_empty() {
        return Err("Firebase did not return an ID token.".to_string());
    }

    Ok(AuthSession {
        uid: if !parsed.local_id.is_empty() {
            parsed.local_id
        } else {
            parsed.user_id
        },
        email: if parsed.email.is_empty() {
            fallback_email.to_string()
        } else {
            parsed.email
        },
        id_token: parsed.id_token,
        refresh_token: if parsed.refresh_token.is_empty() {
            refresh_token.to_string()
        } else {
            parsed.refresh_token
        },
        expires_at: now_seconds() + parsed.expires_in.parse::<i64>().unwrap_or(3600),
    })
}

/// Writes one task document to `users/{uid}/tasks/{doc_id}` in Cloud Firestore.
pub fn push_task(
    config: &FirebaseConfig,
    client: &reqwest::blocking::Client,
    session: &AuthSession,
    doc_id: &str,
    title: &str,
    done: bool,
    updated_at: &str,
) -> Result<(), String> {
    let body = serde_json::json!({
        "fields": {
            "title": { "stringValue": title },
            "done": { "booleanValue": done },
            "updatedAt": { "timestampValue": firestore_timestamp(updated_at) },
            "owner": { "stringValue": session.uid },
        }
    });
    patch_document(config, client, session, "tasks", doc_id, body)
}

/// Writes one board document to `users/{uid}/boards/{board_id}`.
///
/// Columns and cards ride along as the nested `columns` array, each column
/// carrying its own `cards` array. That keeps a board a single Firestore
/// document, so a rename or a card move is one atomic write.
pub fn push_board(
    config: &FirebaseConfig,
    client: &reqwest::blocking::Client,
    session: &AuthSession,
    doc_id: &str,
    name: &str,
    archived: bool,
    updated_at: &str,
    columns: &[BoardColumnSnapshot],
) -> Result<(), String> {
    let column_values: Vec<serde_json::Value> = columns
        .iter()
        .map(|column| {
            let card_values: Vec<serde_json::Value> = column
                .cards
                .iter()
                .map(|card| {
                    serde_json::json!({ "mapValue": { "fields": {
                        "title": { "stringValue": card.title },
                        "body": { "stringValue": card.body },
                        "position": { "integerValue": card.position.to_string() },
                    }}})
                })
                .collect();
            serde_json::json!({ "mapValue": { "fields": {
                "name": { "stringValue": column.name },
                "position": { "integerValue": column.position.to_string() },
                "cards": { "arrayValue": { "values": card_values } },
            }}})
        })
        .collect();

    let body = serde_json::json!({
        "fields": {
            "name": { "stringValue": name },
            "archived": { "booleanValue": archived },
            "updatedAt": { "timestampValue": firestore_timestamp(updated_at) },
            "owner": { "stringValue": session.uid },
            "columns": { "arrayValue": { "values": column_values } },
        }
    });
    patch_document(config, client, session, "boards", doc_id, body)
}

pub struct BoardColumnSnapshot {
    pub name: String,
    pub position: i64,
    pub cards: Vec<BoardCardSnapshot>,
}

pub struct BoardCardSnapshot {
    pub title: String,
    pub body: String,
    pub position: i64,
}

/// PATCHes `users/{uid}/{collection}/{doc_id}` with a fixed field mask.
///
/// Firestore's REST PATCH is read-modify-write by default: any field missing
/// from the request body is dropped from the stored document. Sending an
/// explicit mask of exactly the fields we own means a board document written
/// by a newer build of the app keeps its extra fields instead of silently
/// losing them.
fn patch_document(
    config: &FirebaseConfig,
    client: &reqwest::blocking::Client,
    session: &AuthSession,
    collection: &str,
    doc_id: &str,
    body: serde_json::Value,
) -> Result<(), String> {
    let url = format!(
        "https://firestore.googleapis.com/v1/projects/{}/databases/(default)/documents/users/{}/{}/{}",
        config.project_id,
        escape_segment(&session.uid),
        collection,
        escape_segment(doc_id)
    );

    // Ask Firestore to only touch the fields present in `body`.
    let field_mask: Vec<String> = body
        .get("fields")
        .and_then(|fields| fields.as_object())
        .map(|fields| fields.keys().cloned().collect())
        .unwrap_or_default();
    let request = client
        .patch(&url)
        .bearer_auth(&session.id_token)
        .query(
            &field_mask
                .iter()
                .map(|field| ("updateMask.fieldPaths", field.as_str()))
                .collect::<Vec<_>>(),
        )
        .json(&body);

    let response = request.send().map_err(|error| network_error(&error))?;

    let status = response.status();
    if status.is_success() {
        return Ok(());
    }

    let text = response.text().map_err(|error| network_error(&error))?;
    Err(friendly_error(&text, status.as_u16()))
}

/// Normalises a stored RFC 3339 timestamp into what Firestore accepts.
///
/// Firestore `timestampValue` wants a numeric UTC offset (`+00:00`); the
/// `Z` shorthand that `chrono`'s `use_z = true` produces is rejected with
/// `INVALID_ARGUMENT`, which used to make every task write fail.
fn firestore_timestamp(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return firestore_timestamp(
            &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        );
    }
    match chrono::DateTime::parse_from_rfc3339(trimmed) {
        Ok(parsed) => parsed
            .with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        // Unparseable: hand back a valid timestamp rather than letting
        // Firestore reject the whole document write.
        Err(_) => chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
    }
}

fn authenticate(
    _config: &FirebaseConfig,
    client: &reqwest::blocking::Client,
    url: &str,
    body: serde_json::Value,
    email: &str,
) -> Result<AuthSession, String> {
    let response = client
        .post(url)
        .json(&body)
        .send()
        .map_err(|error| network_error(&error))?;

    let status = response.status();
    let text = response.text().map_err(|error| network_error(&error))?;
    if !status.is_success() {
        return Err(friendly_error(&text, status.as_u16()));
    }

    let parsed: IdentityResponse = serde_json::from_str(&text)
        .map_err(|error| format!("Unexpected response from Firebase: {error}"))?;
    if parsed.id_token.is_empty() {
        return Err("Firebase did not return an ID token.".to_string());
    }

    Ok(AuthSession {
        uid: if !parsed.local_id.is_empty() {
            parsed.local_id
        } else {
            parsed.user_id
        },
        email: if parsed.email.is_empty() {
            email.to_string()
        } else {
            parsed.email
        },
        id_token: parsed.id_token,
        refresh_token: parsed.refresh_token,
        expires_at: now_seconds() + parsed.expires_in.parse::<i64>().unwrap_or(3600),
    })
}

fn network_error(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "The request to Firebase timed out.".to_string()
    } else if error.is_connect() {
        "Could not reach Firebase. Check your internet connection.".to_string()
    } else {
        format!("Network error: {error}")
    }
}

/// Turns a raw Firebase error payload into something worth showing a person.
fn friendly_error(body: &str, status: u16) -> String {
    let message = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(|message| message.as_str())
                .map(|message| message.to_string())
        })
        .unwrap_or_else(|| body.trim().to_string());

    let upper = message.to_uppercase();

    if upper.contains("EMAIL_NOT_FOUND") {
        return "No account was found for that email address.".to_string();
    }
    if upper.contains("INVALID_LOGIN_CREDENTIALS") {
        return "That email and password combination is incorrect.".to_string();
    }
    if upper.contains("INVALID_PASSWORD") {
        return "That email and password combination is incorrect.".to_string();
    }
    if upper.contains("EMAIL_EXISTS") {
        return "An account already exists with that email address.".to_string();
    }
    if upper.contains("WEAK_PASSWORD") {
        return "Passwords need to be at least 6 characters long.".to_string();
    }
    if upper.contains("MISSING_PASSWORD") {
        return "Enter your password.".to_string();
    }
    if upper.contains("MISSING_EMAIL") {
        return "Enter your email address.".to_string();
    }
    if upper.contains("INVALID_EMAIL") {
        return "That does not look like a valid email address.".to_string();
    }
    if upper.contains("USER_DISABLED") {
        return "This account has been disabled.".to_string();
    }
    if upper.contains("TOO_MANY_ATTEMPTS") {
        return "Too many attempts. Wait a minute and try again.".to_string();
    }
    if upper.contains("OPERATION_NOT_ALLOWED") {
        return "Email and password sign-in is not enabled in the Firebase console yet.".to_string();
    }
    if upper.contains("CREDENTIAL_TOO_OLD_LOGIN_AGAIN") || upper.contains("TOKEN_EXPIRED") {
        return "Your session expired. Sign in again.".to_string();
    }
    if upper.contains("API_KEY_INVALID") || status == 403 && upper.contains("API KEY") {
        return "The Firebase API key was rejected.".to_string();
    }
    if upper.contains("PERMISSION_DENIED") || upper.contains("PERMISSION DENIED") {
        return "Firestore rules blocked this write. Check firestore.rules.".to_string();
    }
    if status == 401 {
        return "Your session expired. Sign in again.".to_string();
    }
    if status == 403 {
        return "Firebase denied that request. Check your project setup.".to_string();
    }
    if status == 429 {
        return "Too many requests. Wait a moment and try again.".to_string();
    }
    if status >= 500 {
        return "Firebase is having trouble right now. Try again shortly.".to_string();
    }

    if message.is_empty() {
        format!("Firebase request failed (HTTP {status}).")
    } else {
        message
    }
}

fn escape_segment(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                escaped.push(*byte as char)
            }
            _ => escaped.push_str(&format!("%{byte:02X}")),
        }
    }
    escaped
}

pub fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_z_suffix_becomes_numeric_offset() {
        // `chrono`'s `use_z = true`, which is what db.rs writes.
        assert_eq!(firestore_timestamp("2026-12-09T18:04:05Z"), "2026-12-09T18:04:05+00:00");
    }

    #[test]
    fn timestamp_offset_is_normalised_to_utc() {
        assert_eq!(
            firestore_timestamp("2026-12-09T20:04:05+02:00"),
            "2026-12-09T18:04:05+00:00"
        );
    }

    #[test]
    fn timestamp_fractional_seconds_are_truncated() {
        assert_eq!(
            firestore_timestamp("2026-12-09T18:04:05.123456Z"),
            "2026-12-09T18:04:05+00:00"
        );
    }

    #[test]
    fn timestamp_never_returns_z_suffix() {
        // The whole point of the helper: Firestore rejects `Z`.
        for raw in ["2026-01-01T00:00:00Z", "2026-06-15T12:30:00Z", " 2026-06-15T12:30:00Z "] {
            assert!(!firestore_timestamp(raw).ends_with('Z'), "got {raw}");
        }
    }

    #[test]
    fn timestamp_garbage_falls_back_to_a_valid_value() {
        let result = firestore_timestamp("not a timestamp");
        assert!(chrono::DateTime::parse_from_rfc3339(&result).is_ok(), "got {result}");
        assert!(result.ends_with("+00:00"));
    }

    #[test]
    fn timestamp_empty_does_not_panic() {
        let result = firestore_timestamp("");
        assert!(chrono::DateTime::parse_from_rfc3339(&result).is_ok());
    }

    #[test]
    fn doc_ids_survive_url_escaping() {
        // UUID doc ids are already URL-safe and must pass through untouched.
        let uuid = "3f2b8c1e-9d4a-4c7e-8f1a-2b3c4d5e6f70";
        assert_eq!(escape_segment(uuid), uuid);
        assert_eq!(escape_segment("a/b"), "a%2Fb");
    }
}
