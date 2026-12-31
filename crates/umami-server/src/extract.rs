use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, Query, Request};
use http::request::Parts;
use serde::de::DeserializeOwned;
use umami_core::{AppError, AppResult};
use uuid::Uuid;

/// JSON body extractor that converts deserialization/syntax errors into Umami's
/// `400 Bad Request` JSON envelope (`{ "error": { "code": "bad-request", "status": 400, ... } }`)
/// instead of Axum's default `422` plain-text response.
pub struct AppJson<T>(pub T);

impl<S, T> FromRequest<S> for AppJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(val)) => Ok(Self(val)),
            Err(JsonRejection::BytesRejection(_)) => {
                Err(AppError::bad_request("Failed to read request body"))
            }
            Err(_) => Err(AppError::bad_request("Bad request")),
        }
    }
}

/// Query string extractor converting deserialization errors into Umami's `400` JSON envelope.
pub struct AppQuery<T>(pub T);

impl<S, T> FromRequestParts<S> for AppQuery<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(val)) => Ok(Self(val)),
            Err(QueryRejection::FailedToDeserializeQueryString(e)) => {
                Err(AppError::bad_request(e.to_string()))
            }
            Err(_) => Err(AppError::bad_request("Bad request")),
        }
    }
}

pub fn parse_uuid_opt(s: &str) -> Option<Uuid> {
    Uuid::parse_str(s).ok()
}

pub fn require_uuid(s: &str) -> AppResult<Uuid> {
    Uuid::parse_str(s).map_err(|_| AppError::bad_request("Invalid UUID"))
}

/// Helper to deserialize optional query params with defaults for paging/sorting/search.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagingQuery {
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub page: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub page_size: Option<u64>,
    pub search: Option<String>,
    pub order_by: Option<String>,
    #[serde(default, deserialize_with = "de_opt_bool")]
    pub sort_descending: Option<bool>,
    pub include_teams: Option<String>,
}

pub fn de_opt_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = <Option<serde_json::Value> as serde::Deserialize>::deserialize(deserializer)?;
    match opt {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Number(n)) => n
            .as_u64()
            .filter(|&v| v > 0)
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("must be a positive integer")),
        Some(serde_json::Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(serde_json::Value::String(s)) => s
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|&v| v > 0)
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("must be a positive integer")),
        _ => Err(serde::de::Error::custom("invalid number")),
    }
}

pub fn de_opt_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = <Option<serde_json::Value> as serde::Deserialize>::deserialize(deserializer)?;
    match opt {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Bool(b)) => Ok(Some(b)),
        Some(serde_json::Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "" => Ok(None),
            "true" => Ok(Some(true)),
            "false" => Ok(Some(false)),
            _ => Err(serde::de::Error::custom("invalid bool")),
        },
        _ => Err(serde::de::Error::custom("invalid bool")),
    }
}
