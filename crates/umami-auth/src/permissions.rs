use serde_json::Value;
use umami_core::constants::{ENTITY_TYPE_BOARD, roles};
use umami_core::helpers::{get_board_entity_ids, normalize_board_type};
use umami_core::permissions::{Permission, role_has_permission};
use umami_core::{AppError, AppResult};
use umami_db::DbPools;
use umami_db::assets_repo::WebsiteRow;
use uuid::Uuid;

use crate::AuthContext;

fn share_allows_id(auth: &AuthContext, id: Uuid) -> bool {
    let Some(st) = &auth.share_token else {
        return false;
    };
    st.website_id == Some(id)
        || st.pixel_id == Some(id)
        || st.link_id == Some(id)
        || st.website_ids.contains(&id)
        || st.pixel_ids.contains(&id)
        || st.link_ids.contains(&id)
}

pub async fn can_view_website(
    auth: &AuthContext,
    db: &DbPools,
    website_id: Uuid,
) -> AppResult<bool> {
    if let Some(u) = &auth.user
        && u.is_admin
    {
        return Ok(true);
    }
    if share_allows_id(auth, website_id) {
        return Ok(true);
    }
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    let Some(entity) = db
        .get_entity_owner(website_id)
        .await
        .map_err(AppError::internal)?
    else {
        return Ok(false);
    };
    if let Some(owner_id) = entity.user_id {
        return Ok(owner_id == u.id);
    }
    if let Some(team_id) = entity.team_id {
        let role = db
            .get_team_user_role(team_id, u.id)
            .await
            .map_err(AppError::internal)?;
        return Ok(role.is_some());
    }
    Ok(false)
}

pub async fn can_view_shared_website(
    auth: &AuthContext,
    db: &DbPools,
    website_id: Uuid,
) -> AppResult<bool> {
    can_view_website(auth, db, website_id).await
}

/// Checks website view permission AND enforces share-token section gates
/// (e.g. `parameters: { overview: true, events: false }`).
pub async fn can_view_website_section(
    auth: &AuthContext,
    db: &DbPools,
    website_id: Uuid,
    sections: &[&str],
) -> AppResult<bool> {
    if can_view_authenticated_website(auth, db, website_id).await? {
        return Ok(true);
    }
    let Some(st) = auth
        .share_token
        .as_ref()
        .filter(|_| share_allows_id(auth, website_id))
    else {
        return Ok(false);
    };
    let explicit = st.parameters.as_object().is_some_and(|obj| {
        obj.iter()
            .any(|(k, v)| k != "allowFilter" && v.is_boolean())
    });
    Ok(sections.iter().any(|&key| {
        !(st.share_type == ENTITY_TYPE_BOARD && key == "sessions")
            && (!explicit || st.parameters[key] == true)
    }))
}

pub async fn can_view_website_section_rows(
    auth: &AuthContext,
    db: &DbPools,
    website_id: Uuid,
    sections: &[&str],
) -> AppResult<bool> {
    if auth
        .share_token
        .as_ref()
        .is_some_and(|st| st.share_type == ENTITY_TYPE_BOARD)
    {
        return can_view_authenticated_website(auth, db, website_id).await;
    }
    can_view_website_section(auth, db, website_id, sections).await
}

pub async fn can_view_shared_website_filters(
    auth: &AuthContext,
    db: &DbPools,
    website_id: Uuid,
) -> AppResult<bool> {
    Ok(can_view_authenticated_website(auth, db, website_id).await?
        || (share_allows_id(auth, website_id)
            && auth
                .share_token
                .as_ref()
                .is_some_and(|st| st.parameters["allowFilter"] != false)))
}

pub async fn can_view_authenticated_website(
    auth: &AuthContext,
    db: &DbPools,
    website_id: Uuid,
) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin {
        return Ok(true);
    }
    let Some(entity) = db
        .get_entity_owner(website_id)
        .await
        .map_err(AppError::internal)?
    else {
        return Ok(false);
    };
    if let Some(owner_id) = entity.user_id {
        return Ok(owner_id == u.id);
    }
    if let Some(team_id) = entity.team_id {
        let role = db
            .get_team_user_role(team_id, u.id)
            .await
            .map_err(AppError::internal)?;
        return Ok(role.is_some());
    }
    Ok(false)
}

pub fn can_create_website(auth: &AuthContext) -> bool {
    let Some(u) = &auth.user else { return false };
    u.is_admin || role_has_permission(&u.role, Permission::WebsiteCreate)
}

pub async fn can_update_website(
    auth: &AuthContext,
    db: &DbPools,
    website_id: Uuid,
) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin {
        return Ok(true);
    }
    if !role_has_permission(&u.role, Permission::WebsiteUpdate) {
        return Ok(false);
    }
    let Some(w) = db
        .get_website(website_id)
        .await
        .map_err(AppError::internal)?
    else {
        return Ok(false);
    };
    if w.deleted_at.is_some() {
        return Ok(false);
    }
    check_owner_or_team_perm(db, u.id, w.user_id, w.team_id, Permission::WebsiteUpdate).await
}

pub async fn can_delete_website(
    auth: &AuthContext,
    db: &DbPools,
    website_id: Uuid,
) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin {
        return Ok(true);
    }
    if !role_has_permission(&u.role, Permission::WebsiteDelete) {
        return Ok(false);
    }
    let Some(w) = db
        .get_website(website_id)
        .await
        .map_err(AppError::internal)?
    else {
        return Ok(false);
    };
    if w.deleted_at.is_some() {
        return Ok(false);
    }
    check_owner_or_team_perm(db, u.id, w.user_id, w.team_id, Permission::WebsiteDelete).await
}

pub async fn can_transfer_website_to_user(
    auth: &AuthContext,
    db: &DbPools,
    website_id: Uuid,
    target_user_id: Uuid,
) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin {
        return Ok(true);
    }
    if !role_has_permission(&u.role, Permission::WebsiteUpdate) {
        return Ok(false);
    }
    let Some(w) = db
        .get_website(website_id)
        .await
        .map_err(AppError::internal)?
    else {
        return Ok(false);
    };
    if let Some(tid) = w.team_id
        && u.id == target_user_id
    {
        let role = db
            .get_team_user_role(tid, target_user_id)
            .await
            .map_err(AppError::internal)?;
        return Ok(role
            .as_deref()
            .map(|r| role_has_permission(r, Permission::WebsiteTransferToUser))
            .unwrap_or(false));
    }
    Ok(false)
}

pub async fn can_transfer_website_to_team(
    auth: &AuthContext,
    db: &DbPools,
    website_id: Uuid,
    target_team_id: Uuid,
) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin {
        return Ok(true);
    }
    if !role_has_permission(&u.role, Permission::WebsiteUpdate) {
        return Ok(false);
    }
    let Some(w) = db
        .get_website(website_id)
        .await
        .map_err(AppError::internal)?
    else {
        return Ok(false);
    };
    if w.user_id == Some(u.id) {
        let role = db
            .get_team_user_role(target_team_id, u.id)
            .await
            .map_err(AppError::internal)?;
        return Ok(role
            .as_deref()
            .map(|r| role_has_permission(r, Permission::WebsiteTransferToTeam))
            .unwrap_or(false));
    }
    Ok(false)
}

async fn check_owner_or_team_perm(
    db: &DbPools,
    actor_id: Uuid,
    owner_user_id: Option<Uuid>,
    owner_team_id: Option<Uuid>,
    perm: Permission,
) -> AppResult<bool> {
    if let Some(oid) = owner_user_id {
        return Ok(oid == actor_id);
    }
    if let Some(tid) = owner_team_id {
        let role = db
            .get_team_user_role(tid, actor_id)
            .await
            .map_err(AppError::internal)?;
        return Ok(role
            .as_deref()
            .map(|r| role_has_permission(r, perm))
            .unwrap_or(false));
    }
    Ok(false)
}

pub async fn can_view_entity(auth: &AuthContext, db: &DbPools, entity_id: Uuid) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin {
        return Ok(true);
    }
    let Some(e) = db
        .get_entity_owner(entity_id)
        .await
        .map_err(AppError::internal)?
    else {
        return Ok(false);
    };
    if let Some(oid) = e.user_id {
        return Ok(oid == u.id);
    }
    if let Some(tid) = e.team_id {
        return Ok(db
            .get_team_user_role(tid, u.id)
            .await
            .map_err(AppError::internal)?
            .is_some());
    }
    Ok(false)
}

pub async fn can_update_entity(
    auth: &AuthContext,
    db: &DbPools,
    entity_id: Uuid,
) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin {
        return Ok(true);
    }
    if !role_has_permission(&u.role, Permission::WebsiteUpdate) {
        return Ok(false);
    }
    let Some(e) = db
        .get_entity_owner(entity_id)
        .await
        .map_err(AppError::internal)?
    else {
        return Ok(false);
    };
    check_owner_or_team_perm(db, u.id, e.user_id, e.team_id, Permission::WebsiteUpdate).await
}

pub async fn can_delete_entity(
    auth: &AuthContext,
    db: &DbPools,
    entity_id: Uuid,
) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin {
        return Ok(true);
    }
    if !role_has_permission(&u.role, Permission::WebsiteDelete) {
        return Ok(false);
    }
    let Some(e) = db
        .get_entity_owner(entity_id)
        .await
        .map_err(AppError::internal)?
    else {
        return Ok(false);
    };
    check_owner_or_team_perm(db, u.id, e.user_id, e.team_id, Permission::WebsiteDelete).await
}

pub async fn can_view_board(auth: &AuthContext, db: &DbPools, board_id: Uuid) -> AppResult<bool> {
    if let Some(u) = &auth.user
        && u.is_admin
    {
        return Ok(true);
    }
    if auth.share_token.as_ref().and_then(|s| s.board_id) == Some(board_id) {
        return Ok(true);
    }
    can_view_entity(auth, db, board_id).await
}

pub async fn can_view_board_entities(
    auth: &AuthContext,
    db: &DbPools,
    board_type: &str,
    params: &Value,
) -> AppResult<bool> {
    let ids = get_board_entity_ids(board_type, params);
    let norm = normalize_board_type(board_type).unwrap_or("mixed");
    if norm == "website" && ids.website_ids.is_empty() {
        return Ok(false);
    }
    if norm == "pixel" && ids.pixel_ids.is_empty() {
        return Ok(false);
    }
    if norm == "link" && ids.link_ids.is_empty() {
        return Ok(false);
    }
    for id in ids
        .website_ids
        .into_iter()
        .chain(ids.pixel_ids)
        .chain(ids.link_ids)
    {
        if !can_view_entity(auth, db, id).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub async fn can_view_team(auth: &AuthContext, db: &DbPools, team_id: Uuid) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin {
        return Ok(true);
    }
    Ok(db
        .get_team_user_role(team_id, u.id)
        .await
        .map_err(AppError::internal)?
        .is_some())
}

pub fn can_create_team(auth: &AuthContext) -> bool {
    let Some(u) = &auth.user else { return false };
    u.is_admin || role_has_permission(&u.role, Permission::TeamCreate)
}

pub async fn can_update_team(auth: &AuthContext, db: &DbPools, team_id: Uuid) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin {
        return Ok(true);
    }
    if !role_has_permission(&u.role, Permission::WebsiteUpdate) {
        return Ok(false);
    }
    let role = db
        .get_team_user_role(team_id, u.id)
        .await
        .map_err(AppError::internal)?;
    Ok(role
        .as_deref()
        .map(|r| role_has_permission(r, Permission::TeamUpdate))
        .unwrap_or(false))
}

pub async fn can_delete_team(auth: &AuthContext, db: &DbPools, team_id: Uuid) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin {
        return Ok(true);
    }
    if !role_has_permission(&u.role, Permission::WebsiteDelete) {
        return Ok(false);
    }
    let role = db
        .get_team_user_role(team_id, u.id)
        .await
        .map_err(AppError::internal)?;
    Ok(role
        .as_deref()
        .map(|r| role_has_permission(r, Permission::TeamDelete))
        .unwrap_or(false))
}

pub async fn can_delete_team_user(
    auth: &AuthContext,
    db: &DbPools,
    team_id: Uuid,
    remove_user_id: Uuid,
) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin || remove_user_id == u.id {
        return Ok(true);
    }
    can_update_team(auth, db, team_id).await
}

pub async fn can_create_team_website(
    auth: &AuthContext,
    db: &DbPools,
    team_id: Uuid,
) -> AppResult<bool> {
    let Some(u) = &auth.user else {
        return Ok(false);
    };
    if u.is_admin {
        return Ok(true);
    }
    if !role_has_permission(&u.role, Permission::WebsiteCreate) {
        return Ok(false);
    }
    let role = db
        .get_team_user_role(team_id, u.id)
        .await
        .map_err(AppError::internal)?;
    Ok(role
        .as_deref()
        .map(|r| role_has_permission(r, Permission::WebsiteCreate))
        .unwrap_or(false))
}

pub fn is_admin(auth: &AuthContext) -> bool {
    auth.user.as_ref().map(|u| u.is_admin).unwrap_or(false)
}

pub fn can_view_user(auth: &AuthContext, target_user_id: Uuid) -> bool {
    let Some(u) = &auth.user else { return false };
    u.is_admin || u.id == target_user_id
}

pub fn can_update_user(auth: &AuthContext, target_user_id: Uuid) -> bool {
    let Some(u) = &auth.user else { return false };
    u.is_admin || u.id == target_user_id
}

/// Checks if a non-admin board owner can view an entity for board share token narrowing.
pub async fn owner_can_share_entity(
    db: &DbPools,
    board_user_id: Option<Uuid>,
    board_team_id: Option<Uuid>,
    entity_user_id: Option<Uuid>,
    entity_team_id: Option<Uuid>,
) -> AppResult<bool> {
    if let Some(btid) = board_team_id {
        return Ok(entity_team_id == Some(btid));
    }
    let Some(buid) = board_user_id else {
        return Ok(false);
    };
    let Some(owner) = db.find_user_by_id(buid).await.map_err(AppError::internal)? else {
        return Ok(false);
    };
    if owner.role == roles::ADMIN {
        return Ok(true);
    }
    if let Some(euid) = entity_user_id {
        return Ok(euid == owner.id);
    }
    if let Some(etid) = entity_team_id {
        return Ok(db
            .get_team_user_role(etid, owner.id)
            .await
            .map_err(AppError::internal)?
            .is_some());
    }
    Ok(false)
}

pub fn website_active(w: &Option<WebsiteRow>) -> bool {
    w.as_ref().map(|x| x.deleted_at.is_none()).unwrap_or(false)
}
