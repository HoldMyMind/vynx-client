use chrono::Utc;
use md5::{Digest, Md5};
use reqwest::Client;
use serde::Deserialize;

use crate::models::{Account, AccountType};

pub const LIVE_CLIENT_ID: &str = "00000000402b5328";
pub const LIVE_REDIRECT_URI: &str = "https://login.live.com/oauth20_desktop.srf";
pub const LIVE_SCOPE: &str = "service::user.auth.xboxlive.com::MBI_SSL";

pub fn microsoft_login_url() -> String {
    format!(
        "https://login.live.com/oauth20_authorize.srf?client_id={}&response_type=code&scope=service%3A%3Auser.auth.xboxlive.com%3A%3AMBI_SSL&redirect_uri=https%3A%2F%2Flogin.live.com%2Foauth20_desktop.srf&prompt=select_account",
        LIVE_CLIENT_ID
    )
}

/// Generates exact Minecraft Java OfflinePlayer UUID v3 (matches Java's UUID.nameUUIDFromBytes).
pub fn create_offline_uuid(username: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(format!("OfflinePlayer:{}", username).as_bytes());
    let mut bytes = hasher.finalize();
    bytes[6] = (bytes[6] & 0x0f) | 0x30; // version 3
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // RFC 4122 variant
    let h = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

pub fn format_uuid(raw: &str) -> String {
    let clean: String = raw.chars().filter(|c| *c != '-').collect::<String>().to_lowercase();
    if clean.len() != 32 {
        return raw.to_string();
    }
    format!(
        "{}-{}-{}-{}-{}",
        &clean[0..8],
        &clean[8..12],
        &clean[12..16],
        &clean[16..20],
        &clean[20..32]
    )
}

pub fn strip_uuid(uuid: &str) -> String {
    uuid.chars().filter(|c| *c != '-').collect::<String>().to_lowercase()
}

pub fn validate_username(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.len() < 3 || trimmed.len() > 16 {
        return Err("Username must be between 3 and 16 characters.".to_string());
    }
    if !trimmed.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("Username can only contain letters, numbers, and underscores.".to_string());
    }
    Ok(trimmed.to_string())
}

pub fn build_offline_account(username_raw: &str) -> Result<Account, String> {
    let username = validate_username(username_raw)?;
    let uuid = create_offline_uuid(&username);
    Ok(Account {
        id: format!("offline:{}", uuid),
        account_type: AccountType::Offline,
        username,
        uuid,
        access_token: "0".to_string(),
        refresh_token: None,
        xuid: Some("0".to_string()),
        expires_at: None,
        created_at: Utc::now().to_rfc3339(),
        skin_path: None,
        skin_slim: false,
    })
}

/// Extracts `code` from either a raw OAuth code or the full redirect URL `https://login.live.com/oauth20_desktop.srf?code=...`
pub fn extract_oauth_code(input: &str) -> Result<String, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("Paste the redirect URL or authorization code first.".to_string());
    }
    if let Some(pos) = s.find("code=") {
        let rest = &s[pos + 5..];
        let raw_code = rest
            .split(&['&', '#'][..])
            .next()
            .unwrap_or("")
            .trim();
        if raw_code.is_empty() {
            return Err("Could not find a valid OAuth code in that URL.".to_string());
        }
        return Ok(percent_decode(raw_code));
    }
    if s.contains("error=") {
        return Err("Microsoft sign-in returned an error. Please try again.".to_string());
    }
    Ok(percent_decode(s))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(s) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(s, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

#[derive(Deserialize)]
struct LiveTokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    error_description: Option<String>,
}

#[derive(Deserialize)]
struct XblResponse {
    #[serde(rename = "Token")]
    token: Option<String>,
    #[serde(rename = "DisplayClaims")]
    display_claims: Option<XblDisplayClaims>,
    #[serde(rename = "XErr")]
    xerr: Option<i64>,
}

#[derive(Deserialize)]
struct XblDisplayClaims {
    xui: Option<Vec<XblXui>>,
}

#[derive(Deserialize)]
struct XblXui {
    uhs: Option<String>,
}

#[derive(Deserialize)]
struct McLoginResponse {
    access_token: Option<String>,
    expires_in: Option<i64>,
    #[serde(rename = "errorMessage")]
    error_message: Option<String>,
}

#[derive(Deserialize)]
struct McProfileResponse {
    id: Option<String>,
    name: Option<String>,
}

fn describe_xsts_error(xerr: i64) -> String {
    match xerr {
        2148916233 => "This Microsoft account does not have an Xbox profile yet. Sign in once at xbox.com first.".to_string(),
        2148916235 => "Xbox Live is not available in your account region.".to_string(),
        2148916236 | 2148916237 => "This account requires adult verification on xbox.com.".to_string(),
        2148916238 => "Child accounts must be added to a Microsoft Family group first.".to_string(),
        other => format!("Xbox Live authorization failed (XErr {}).", other),
    }
}

pub async fn complete_microsoft_login(client: &Client, input: &str) -> Result<Account, String> {
    let code = extract_oauth_code(input)?;

    let params = [
        ("client_id", LIVE_CLIENT_ID),
        ("code", code.as_str()),
        ("grant_type", "authorization_code"),
        ("redirect_uri", LIVE_REDIRECT_URI),
        ("scope", LIVE_SCOPE),
    ];

    let resp = client
        .post("https://login.live.com/oauth20_token.srf")
        .form(&params)
        .send()
        .await
        .map_err(|e| format!("Network error contacting Microsoft: {}", e))?;

    let status = resp.status();
    let live: LiveTokenResponse = resp
        .json()
        .await
        .map_err(|e| format!("Invalid Microsoft token response ({}): {}", status, e))?;

    let access_token = live.access_token.ok_or_else(|| {
        format!(
            "Microsoft token exchange failed: {}",
            live.error_description.unwrap_or_else(|| status.to_string())
        )
    })?;

    authenticate_mc_with_live(client, &access_token, live.refresh_token).await
}

pub async fn ensure_fresh_account(client: &Client, account: &Account) -> Result<Account, String> {
    if account.account_type == AccountType::Offline {
        return Ok(account.clone());
    }
    let now = Utc::now().timestamp();
    if let Some(exp) = account.expires_at {
        if now < exp - 300 {
            return Ok(account.clone());
        }
    }
    let refresh_token = account
        .refresh_token
        .as_deref()
        .ok_or_else(|| format!("Session expired for {}. Please sign in again.", account.username))?;

    let params = [
        ("client_id", LIVE_CLIENT_ID),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token"),
        ("redirect_uri", LIVE_REDIRECT_URI),
        ("scope", LIVE_SCOPE),
    ];

    let resp = client
        .post("https://login.live.com/oauth20_token.srf")
        .form(&params)
        .send()
        .await
        .map_err(|e| format!("Failed to refresh Microsoft session: {}", e))?;

    let live: LiveTokenResponse = resp
        .json()
        .await
        .map_err(|e| format!("Invalid refresh response: {}", e))?;

    let access_token = live
        .access_token
        .ok_or_else(|| "Microsoft session expired. Please sign in again.".to_string())?;

    let mut refreshed = authenticate_mc_with_live(
        client,
        &access_token,
        live.refresh_token.or_else(|| account.refresh_token.clone()),
    )
    .await?;
    refreshed.created_at = account.created_at.clone();
    Ok(refreshed)
}

async fn authenticate_mc_with_live(
    client: &Client,
    live_access_token: &str,
    live_refresh_token: Option<String>,
) -> Result<Account, String> {
    // 1. Xbox Live (XBL)
    let xbl_body = serde_json::json!({
        "Properties": {
            "AuthMethod": "RPS",
            "SiteName": "user.auth.xboxlive.com",
            "RpsTicket": live_access_token
        },
        "RelyingParty": "http://auth.xboxlive.com",
        "TokenType": "JWT"
    });

    let xbl_resp = client
        .post("https://user.auth.xboxlive.com/user/authenticate")
        .header("User-Agent", "VynxClient/1.3.0")
        .header("Accept", "application/json")
        .json(&xbl_body)
        .send()
        .await
        .map_err(|e| format!("Xbox Live request failed: {}", e))?;
    let xbl_status = xbl_resp.status();
    if !xbl_status.is_success() {
        return Err(format!("Xbox Live rejected login (HTTP {}).", xbl_status));
    }
    let xbl: XblResponse = xbl_resp
        .json()
        .await
        .map_err(|e| format!("Invalid Xbox Live response: {}", e))?;

    let xbl_token = xbl.token.ok_or("Xbox Live authentication failed (missing token).")?;
    let uhs = xbl
        .display_claims
        .and_then(|d| d.xui)
        .and_then(|mut v| v.pop())
        .and_then(|x| x.uhs)
        .ok_or("Xbox Live authentication failed (missing user hash).")?;

    // 2. XSTS
    let xsts_body = serde_json::json!({
        "Properties": {
            "SandboxId": "RETAIL",
            "UserTokens": [xbl_token]
        },
        "RelyingParty": "rp://api.minecraftservices.com/",
        "TokenType": "JWT"
    });

    let xsts: XblResponse = client
        .post("https://xsts.auth.xboxlive.com/xsts/authorize")
        .header("Accept", "application/json")
        .json(&xsts_body)
        .send()
        .await
        .map_err(|e| format!("XSTS request failed: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Invalid XSTS response: {}", e))?;

    if let Some(xerr) = xsts.xerr {
        return Err(describe_xsts_error(xerr));
    }
    let xsts_token = xsts.token.ok_or("XSTS authorization failed (missing token).")?;

    // 3. Minecraft Services Login
    let mc_body = serde_json::json!({
        "identityToken": format!("XBL3.0 x={};{}", uhs, xsts_token)
    });

    let mc_res = client
        .post("https://api.minecraftservices.com/authentication/login_with_xbox")
        .header("Accept", "application/json")
        .json(&mc_body)
        .send()
        .await
        .map_err(|e| format!("Minecraft Services login failed: {}", e))?;

    let mc_status = mc_res.status();
    let mc: McLoginResponse = mc_res
        .json()
        .await
        .map_err(|e| format!("Invalid Minecraft auth response ({}): {}", mc_status, e))?;

    let mc_token = mc.access_token.ok_or_else(|| {
        format!(
            "Minecraft login rejected ({}): {}",
            mc_status,
            mc.error_message.unwrap_or_else(|| "Unknown error".to_string())
        )
    })?;
    let expires_in = mc.expires_in.unwrap_or(86400);

    // 4. Fetch Profile (verifies ownership of Java Edition)
    let prof_res = client
        .get("https://api.minecraftservices.com/minecraft/profile")
        .bearer_auth(&mc_token)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| format!("Failed to fetch Minecraft profile: {}", e))?;

    if prof_res.status().as_u16() == 404 {
        return Err("This Microsoft account does not own Minecraft: Java Edition.".to_string());
    }
    if !prof_res.status().is_success() {
        return Err(format!("Failed to load Minecraft profile (HTTP {}).", prof_res.status()));
    }

    let profile: McProfileResponse = prof_res
        .json()
        .await
        .map_err(|e| format!("Invalid Minecraft profile JSON: {}", e))?;

    let raw_id = profile.id.ok_or("Minecraft profile missing UUID.")?;
    let name = profile.name.ok_or("Minecraft profile missing username.")?;
    let uuid = format_uuid(&raw_id);

    Ok(Account {
        id: format!("msa:{}", uuid),
        account_type: AccountType::Microsoft,
        username: name,
        uuid,
        access_token: mc_token,
        refresh_token: live_refresh_token,
        xuid: Some(uhs),
        expires_at: Some(Utc::now().timestamp() + expires_in),
        created_at: Utc::now().to_rfc3339(),
        skin_path: None,
        skin_slim: false,
    })
}
