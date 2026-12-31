use sea_query::Iden;

#[derive(Iden, Clone, Copy)]
pub enum UsersIden {
    #[iden = "users"]
    Table,
    UserId,
    Username,
    Password,
    Role,
    LogoUrl,
    DisplayName,
    TwoFactorRequired,
    CreatedAt,
    UpdatedAt,
    DeletedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum ApiKeyIden {
    #[iden = "api_key"]
    Table,
    ApiKeyId,
    UserId,
    Name,
    KeyHash,
    KeyPrefix,
    LastUsedAt,
    CreatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum TeamIden {
    #[iden = "team"]
    Table,
    TeamId,
    Name,
    AccessCode,
    LogoUrl,
    TwoFactorRequired,
    CreatedAt,
    UpdatedAt,
    DeletedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum TeamUserIden {
    #[iden = "team_user"]
    Table,
    TeamUserId,
    TeamId,
    UserId,
    Role,
    CreatedAt,
    UpdatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum WebsiteIden {
    #[iden = "website"]
    Table,
    WebsiteId,
    Name,
    Domain,
    ResetAt,
    UserId,
    TeamId,
    CreatedBy,
    RecorderEnabled,
    ReplayConfig,
    CreatedAt,
    UpdatedAt,
    DeletedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum SessionIden {
    #[iden = "session"]
    Table,
    SessionId,
    WebsiteId,
    Browser,
    Os,
    Device,
    Screen,
    Language,
    Country,
    Region,
    City,
    DistinctId,
    CreatedAt,
}

#[derive(Iden, Clone, Copy)]
pub enum WebsiteEventIden {
    #[iden = "website_event"]
    Table,
    EventId,
    WebsiteId,
    SessionId,
    VisitId,
    CreatedAt,
    UrlPath,
    UrlQuery,
    UtmSource,
    UtmMedium,
    UtmCampaign,
    UtmContent,
    UtmTerm,
    ReferrerPath,
    ReferrerQuery,
    ReferrerDomain,
    PageTitle,
    EventType,
    EventName,
    Tag,
    Hostname,
    Lcp,
    Inp,
    Cls,
    Fcp,
    Ttfb,
}
