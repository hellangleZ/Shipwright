use std::collections::HashMap;
use std::sync::RwLock;

use chrono::Utc;
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredUser {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: String,
    pub tenant_id: String,
    pub permissions: Vec<String>,
    pub is_active: bool,
    #[serde(skip_serializing)]
    pub password_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Principal {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: String,
    pub tenant_id: String,
    pub permissions: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Claims {
    sub: String,
    email: String,
    name: String,
    role: String,
    tenant_id: String,
    permissions: Vec<String>,
    jti: String,
    iat: i64,
    exp: i64,
}

pub struct AuthService {
    secret: String,
    token_ttl_secs: i64,
    users: Vec<StoredUser>,
    revoked_jtis: RwLock<HashMap<String, i64>>,
}

impl AuthService {
    pub fn new(secret: String, users_json: &str, token_ttl_secs: i64) -> Self {
        let users = parse_users_json(users_json);
        Self {
            secret,
            token_ttl_secs,
            users,
            revoked_jtis: RwLock::new(HashMap::new()),
        }
    }

    pub fn authenticate(&self, email: &str, password: &str) -> Result<(String, Principal), String> {
        let user = self
            .users
            .iter()
            .find(|u| u.email.eq_ignore_ascii_case(email.trim()))
            .ok_or_else(|| "invalid credentials".to_string())?;

        if !user.is_active {
            return Err("user account is disabled".to_string());
        }

        let valid = if user.password_hash.starts_with("$2") {
            bcrypt::verify(password, &user.password_hash).unwrap_or(false)
        } else {
            // Legacy plaintext fallback only if configured without bcrypt hash
            constant_time_eq(password.as_bytes(), user.password_hash.as_bytes())
        };
        if !valid {
            return Err("invalid credentials".to_string());
        }

        let now = Utc::now().timestamp();
        let jti = Uuid::new_v4().simple().to_string();
        let claims = Claims {
            sub: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
            role: user.role.clone(),
            tenant_id: user.tenant_id.clone(),
            permissions: user.permissions.clone(),
            jti,
            iat: now,
            exp: now + self.token_ttl_secs,
        };
        let token = encode(
            &Header::new(Algorithm::HS256),
            &claims,
            &EncodingKey::from_secret(self.secret.as_bytes()),
        )
        .map_err(|e| format!("jwt encode error: {e}"))?;

        let principal = Principal {
            id: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
            role: user.role.clone(),
            tenant_id: user.tenant_id.clone(),
            permissions: user.permissions.clone(),
        };
        Ok((token, principal))
    }

    pub fn issue_token_for_principal(&self, principal: &Principal) -> Result<String, String> {
        let now = Utc::now().timestamp();
        let jti = Uuid::new_v4().simple().to_string();
        let claims = Claims {
            sub: principal.id.clone(),
            email: principal.email.clone(),
            name: principal.name.clone(),
            role: principal.role.clone(),
            tenant_id: principal.tenant_id.clone(),
            permissions: principal.permissions.clone(),
            jti,
            iat: now,
            exp: now + self.token_ttl_secs,
        };
        encode(
            &Header::new(Algorithm::HS256),
            &claims,
            &EncodingKey::from_secret(self.secret.as_bytes()),
        )
        .map_err(|e| format!("jwt encode error: {e}"))
    }

    pub fn validate_any(
        &self,
        token: &str,
        db_user_active: Option<bool>,
    ) -> Result<Principal, String> {
        let data = decode::<Claims>(
            token,
            &DecodingKey::from_secret(self.secret.as_bytes()),
            &Validation::new(Algorithm::HS256),
        )
        .map_err(|_| "invalid or expired token".to_string())?;

        let claims = data.claims;
        if let Ok(guard) = self.revoked_jtis.read() {
            if guard.contains_key(&claims.jti) {
                return Err("token revoked".to_string());
            }
        }
        if let Some(u) = self
            .users
            .iter()
            .find(|u| u.email.eq_ignore_ascii_case(&claims.email))
        {
            if !u.is_active {
                return Err("user disabled".to_string());
            }
        } else {
            match db_user_active {
                Some(true) => {}
                Some(false) => return Err("user disabled".to_string()),
                None => return Err("user no longer exists".to_string()),
            }
        }
        Ok(Principal {
            id: claims.sub,
            email: claims.email,
            name: claims.name,
            role: claims.role,
            tenant_id: claims.tenant_id,
            permissions: claims.permissions,
        })
    }

    pub fn token_identity(&self, token: &str) -> Option<(String, String, i64)> {
        decode::<Claims>(
            token,
            &DecodingKey::from_secret(self.secret.as_bytes()),
            &Validation::new(Algorithm::HS256),
        )
        .ok()
        .map(|d| (d.claims.email, d.claims.jti, d.claims.exp))
    }

    #[allow(dead_code)]
    pub fn validate(&self, token: &str) -> Result<Principal, String> {
        let data = decode::<Claims>(
            token,
            &DecodingKey::from_secret(self.secret.as_bytes()),
            &Validation::new(Algorithm::HS256),
        )
        .map_err(|_| "invalid or expired token".to_string())?;

        let claims = data.claims;
        if let Ok(guard) = self.revoked_jtis.read() {
            if guard.contains_key(&claims.jti) {
                return Err("token revoked".to_string());
            }
        }
        // Reject disabled/removed users
        if let Some(u) = self
            .users
            .iter()
            .find(|u| u.email.eq_ignore_ascii_case(&claims.email))
        {
            if !u.is_active {
                return Err("user disabled".to_string());
            }
        } else {
            return Err("user no longer exists".to_string());
        }

        Ok(Principal {
            id: claims.sub,
            email: claims.email,
            name: claims.name,
            role: claims.role,
            tenant_id: claims.tenant_id,
            permissions: claims.permissions,
        })
    }

    #[cfg(test)]
    pub fn revoke(&self, token: &str) {
        if let Ok(data) = decode::<Claims>(
            token,
            &DecodingKey::from_secret(self.secret.as_bytes()),
            &Validation::new(Algorithm::HS256),
        ) {
            let now = Utc::now().timestamp();
            if let Ok(mut guard) = self.revoked_jtis.write() {
                guard.retain(|_, exp| *exp > now);
                guard.insert(data.claims.jti, data.claims.exp);
            }
        }
    }

    pub fn public_users(&self) -> Vec<Principal> {
        self.users
            .iter()
            .map(|u| Principal {
                id: u.id.clone(),
                email: u.email.clone(),
                name: u.name.clone(),
                role: u.role.clone(),
                tenant_id: u.tenant_id.clone(),
                permissions: u.permissions.clone(),
            })
            .collect()
    }
}

fn parse_users_json(raw: &str) -> Vec<StoredUser> {
    if raw.trim().is_empty() {
        return vec![];
    }
    let val: serde_json::Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(_) => return vec![],
    };
    let arr = match val.as_array() {
        Some(a) => a,
        None => return vec![],
    };
    let mut out = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let email = match item.get("email").and_then(|v| v.as_str()) {
            Some(e) if !e.is_empty() => e.to_string(),
            _ => continue,
        };
        let hash = item
            .get("password_hash")
            .or_else(|| item.get("password"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if hash.is_empty() {
            continue;
        }
        let role = item
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or("developer")
            .to_string();
        let perms: Vec<String> = item
            .get("permissions")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_else(|| {
                if role == "admin" {
                    vec!["*".to_string()]
                } else {
                    vec!["read".to_string(), "write".to_string()]
                }
            });
        out.push(StoredUser {
            id: item
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("usr_{}", idx + 1)),
            email: email.clone(),
            name: item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(&email)
                .to_string(),
            role,
            tenant_id: item
                .get("tenant_id")
                .and_then(|v| v.as_str())
                .unwrap_or("default")
                .to_string(),
            permissions: perms,
            is_active: item
                .get("is_active")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            password_hash: hash,
        });
    }
    out
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
