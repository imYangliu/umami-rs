use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct UserRecord {
    pub id: Uuid,
    pub username: String,
    pub password_hash: String,
    pub role: String,
    pub logo_url: Option<String>,
    pub display_name: Option<String>,
    pub two_factor_required: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
    pub deleted_at: Option<DateTime<Utc>>,
}

/// Public user shape serialized in `/api/auth/verify`, `/api/me`, etc.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicUser {
    pub id: Uuid,
    pub username: String,
    pub role: String,
    pub logo_url: Option<String>,
    pub display_name: Option<String>,
    pub two_factor_required: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
    pub deleted_at: Option<DateTime<Utc>>,
    pub is_admin: bool,
}

impl UserRecord {
    pub fn into_public(self) -> PublicUser {
        let is_admin = self.role == umami_core::constants::roles::ADMIN;
        PublicUser {
            id: self.id,
            username: self.username,
            role: self.role,
            logo_url: self.logo_url,
            display_name: self.display_name,
            two_factor_required: self.two_factor_required,
            created_at: self.created_at,
            updated_at: self.updated_at,
            deleted_at: self.deleted_at,
            is_admin,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserTeamMembership {
    pub id: Uuid,
    pub name: String,
    pub logo_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ApiKeyRecord {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub key_hash: String,
    pub key_prefix: String,
    pub last_used_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct ShareRecord {
    pub id: Uuid,
    pub entity_id: Uuid,
    pub name: String,
    pub share_type: i32,
    pub slug: String,
    pub parameters: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
}
