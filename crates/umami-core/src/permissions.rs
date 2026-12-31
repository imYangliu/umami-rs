use crate::constants::roles;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    All,
    WebsiteCreate,
    WebsiteUpdate,
    WebsiteDelete,
    WebsiteTransferToTeam,
    WebsiteTransferToUser,
    TeamCreate,
    TeamUpdate,
    TeamDelete,
}

pub fn team_role_rank(role: &str) -> Option<u8> {
    match role {
        roles::TEAM_VIEW_ONLY => Some(0),
        roles::TEAM_MEMBER => Some(1),
        roles::TEAM_MANAGER => Some(2),
        roles::TEAM_OWNER => Some(3),
        _ => None,
    }
}

pub fn role_has_permission(role: &str, perm: Permission) -> bool {
    match role {
        roles::ADMIN => true,
        roles::USER => matches!(
            perm,
            Permission::WebsiteCreate
                | Permission::WebsiteUpdate
                | Permission::WebsiteDelete
                | Permission::TeamCreate
        ),
        roles::VIEW_ONLY => false,
        roles::TEAM_OWNER => matches!(
            perm,
            Permission::TeamUpdate
                | Permission::TeamDelete
                | Permission::WebsiteCreate
                | Permission::WebsiteUpdate
                | Permission::WebsiteDelete
                | Permission::WebsiteTransferToTeam
                | Permission::WebsiteTransferToUser
        ),
        roles::TEAM_MANAGER => matches!(
            perm,
            Permission::TeamUpdate
                | Permission::WebsiteCreate
                | Permission::WebsiteUpdate
                | Permission::WebsiteDelete
                | Permission::WebsiteTransferToTeam
        ),
        roles::TEAM_MEMBER => matches!(
            perm,
            Permission::WebsiteCreate | Permission::WebsiteUpdate | Permission::WebsiteDelete
        ),
        roles::TEAM_VIEW_ONLY => false,
        _ => false,
    }
}
