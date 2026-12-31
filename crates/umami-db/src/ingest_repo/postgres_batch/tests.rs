use super::*;
use crate::DbPools;
use rust_decimal::Decimal;

fn bundle(n: u128) -> EventWriteBundle {
    let website_id = Uuid::from_u128(100);
    let session_id = Uuid::from_u128(n + 10);
    let event_id = Uuid::from_u128(n);
    let created_at = DateTime::from_timestamp(1_710_000_000, 123_456_000).unwrap();
    EventWriteBundle {
        source: EventSource::Website(created_at, None),
        session: Some(NewSessionRow {
            id: session_id,
            website_id,
            created_at,
            browser: Some("Firefox".into()),
            os: None,
            device: None,
            screen: None,
            language: None,
            country: Some("AU".into()),
            region: None,
            city: None,
            distinct_id: None,
        }),
        event: NewWebsiteEventRow {
            id: event_id,
            website_id,
            session_id,
            visit_id: Uuid::new_v4(),
            created_at,
            url_path: "/checkout".into(),
            url_query: None,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            utm_content: None,
            utm_term: None,
            referrer_path: None,
            referrer_query: None,
            referrer_domain: None,
            page_title: None,
            gclid: None,
            fbclid: None,
            msclkid: None,
            ttclid: None,
            li_fat_id: None,
            twclid: None,
            event_type: 2,
            event_name: Some("sale".into()),
            tag: None,
            hostname: Some("example.org".into()),
            lcp: None,
            inp: None,
            cls: None,
            fcp: None,
            ttfb: None,
        },
        event_data: vec![NewDataRow {
            id: Uuid::new_v4(),
            website_id,
            target_id: event_id,
            data_key: "amount".into(),
            string_value: None,
            number_value: Some(123.45678),
            date_value: None,
            data_type: 2,
            distinct_id: None,
            created_at,
        }],
        revenue: Some(NewRevenueRow {
            id: Uuid::new_v4(),
            website_id,
            session_id,
            event_id,
            event_name: "sale".into(),
            currency: "AUD".into(),
            revenue: Decimal::new(123456789012345678, 4),
            created_at,
        }),
    }
}

#[test]
fn first_session_and_event_win_in_sorted_order() {
    let first = bundle(2);
    let mut other = bundle(3);
    other.session.clone_from(&first.session);
    other.session.as_mut().unwrap().browser = None;
    other.event.session_id = first.event.session_id;
    other.revenue = None;
    let items = [first, other, bundle(1), bundle(2)];
    let batch = Batch::prepare(&items).unwrap();
    assert_eq!(batch.websites.len(), 1);
    assert_eq!(
        batch.sessions.keys().map(Uuid::as_u128).collect::<Vec<_>>(),
        [11, 12]
    );
    assert_eq!(
        batch.sessions[&items[0].event.session_id]
            .browser
            .as_deref(),
        Some("Firefox")
    );
    assert_eq!(
        batch.events.keys().map(Uuid::as_u128).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    let (data, revenue) = batch.children(&HashSet::from([items[0].event.id])).unwrap();
    assert_eq!(data.len(), 1);
    assert_eq!(data[0].id, items[0].event_data[0].id);
    assert_eq!(revenue.len(), 1);
    assert_eq!(revenue[0].id, items[0].revenue.as_ref().unwrap().id);
    let (data, revenue) = batch.children(&HashSet::new()).unwrap();
    assert!(data.is_empty() && revenue.is_empty());
}

#[test]
fn duplicate_event_cannot_hide_a_different_lifecycle() {
    let mut items = [bundle(1), bundle(1)];
    let created = items[0].event.created_at;
    items[1].source = EventSource::Website(created, Some(created));
    assert!(matches!(Batch::prepare(&items), Err(DbError::Data(_))));
    items[1].source = EventSource::Website(created + chrono::Duration::microseconds(1), None);
    assert!(matches!(Batch::prepare(&items), Err(DbError::Data(_))));
}

#[test]
fn invalid_children_only_fail_new_parents() {
    let mut item = bundle(1);
    let inserted = HashSet::from([item.event.id]);
    item.event_data[0].number_value = Some(f64::NAN);
    let items = [item];
    let batch = Batch::prepare(&items).unwrap();
    assert!(batch.children(&HashSet::new()).is_ok());
    assert!(matches!(batch.children(&inserted), Err(DbError::Data(_))));
    let mut items = [bundle(1)];
    items[0].revenue.as_mut().unwrap().event_id = Uuid::nil();
    assert!(matches!(
        Batch::prepare(&items).unwrap().children(&inserted),
        Err(DbError::Data(_))
    ));
}

// Opt in with a test server. The single connection only sees session-local tables.
#[tokio::test]
async fn postgres_arrays_retries_and_source_locks() -> Result<(), DbError> {
    let Ok(url) = std::env::var("UMAMI_TEST_POSTGRES_URL") else {
        return Ok(());
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET search_path = pg_temp")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await?;
    let schema = include_str!("../../schema_postgres.sql")
        .replace("CREATE TABLE IF NOT EXISTS", "CREATE TEMP TABLE");
    sqlx::raw_sql(&schema).execute(&pool).await?;
    let db = DbPools::Postgres { pool: pool.clone() };
    let mut items = [bundle(1), bundle(2), bundle(2)];
    let site = items[0].event.website_id;
    let created = items[0].event.created_at;
    sqlx::query("INSERT INTO website(website_id, name, created_at) VALUES ($1,'test',$2)")
        .bind(site)
        .bind(created)
        .execute(&pool)
        .await?;
    let e = &mut items[1].event;
    e.lcp = Some(10.16);
    e.inp = Some(2.11);
    e.cls = Some(0.12346);
    e.fcp = Some(3.22);
    e.ttfb = Some(4.33);
    items[1].event_data[0].date_value = Some(created);
    items[0].event_data[0].number_value = Some(999_999_999_999_999.9);
    db.flush_event_bundles(&items[..1]).await?;
    db.flush_event_bundles(&items).await?;
    db.flush_event_bundles(&items).await?;
    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM session), (SELECT count(*) FROM website_event),
         (SELECT count(*) FROM event_data), (SELECT count(*) FROM revenue)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(counts, (2, 2, 2, 2));
    let near_limit: Decimal =
        sqlx::query_scalar("SELECT number_value FROM event_data WHERE website_event_id=$1")
            .bind(items[0].event.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(near_limit, Decimal::new(9_999_999_999_999_999, 1));
    let valid: bool = sqlx::query_scalar(
        "SELECT e.hostname='example.org' AND e.lcp=10.2 AND e.inp=2.1 AND e.cls=0.1235
         AND e.fcp=3.2 AND e.ttfb=4.3 AND d.number_value=123.4568 AND d.date_value=e.created_at
         AND r.revenue=12345678901234.5678 AND s.country='AU' AND s.os IS NULL
         FROM website_event e JOIN session s USING(session_id)
         JOIN event_data d ON d.website_event_id=e.event_id JOIN revenue r ON r.event_id=e.event_id
         WHERE e.event_id=$1",
    )
    .bind(items[1].event.id)
    .fetch_one(&pool)
    .await?;
    assert!(valid);

    sqlx::query("UPDATE website SET reset_at=created_at")
        .execute(&pool)
        .await?;
    let mut valid = bundle(3);
    valid.source = EventSource::Website(created, Some(created));
    assert!(matches!(
        db.flush_event_bundles(&items).await,
        Err(DbError::Data(_))
    ));
    let mut missing = bundle(4);
    missing.source = EventSource::Link;
    assert!(matches!(
        db.flush_event_bundles(&[valid.clone(), missing]).await,
        Err(DbError::Data(_))
    ));
    let mut bad = valid.clone();
    bad.event_data[0].number_value = Some(f64::INFINITY);
    assert!(matches!(
        db.flush_event_bundles(&[bad]).await,
        Err(DbError::Data(_))
    ));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM website_event")
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 2);
    let mut link = bundle(4);
    link.source = EventSource::Link;
    let mut pixel = bundle(5);
    pixel.source = EventSource::Pixel;
    sqlx::query(
        "INSERT INTO link(link_id,name,url,slug) VALUES ($1,'test','https://example.org','l')",
    )
    .bind(site)
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO pixel(pixel_id,name,slug) VALUES ($1,'test','p')")
        .bind(site)
        .execute(&pool)
        .await?;
    let mixed = [valid, link, pixel];
    db.flush_event_bundles(&mixed).await?;
    sqlx::query("UPDATE pixel SET deleted_at=now()")
        .execute(&pool)
        .await?;
    assert!(matches!(
        db.flush_event_bundles(&mixed).await,
        Err(DbError::Data(_))
    ));

    // Cross both 65,535 scalar parameters and the 8,192-row property chunk boundary.
    // A collision in the second chunk must roll back the first one and all parents.
    let mut wide: Vec<_> = (10..43).map(bundle).collect();
    for item in &mut wide {
        item.source = EventSource::Website(created, Some(created));
        let template = item.event_data[0].clone();
        item.event_data = (0..256)
            .map(|k| NewDataRow {
                id: Uuid::new_v4(),
                data_key: k.to_string(),
                ..template.clone()
            })
            .collect();
    }
    wide[32].event_data[0].id = wide[0].event_data[0].id;
    assert!(matches!(
        db.flush_event_bundles(&wide).await,
        Err(DbError::Sqlx(sqlx::Error::Database(e))) if e.is_unique_violation()
    ));
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM event_data")
        .fetch_one(&pool)
        .await?;
    assert_eq!(remaining, 5);

    wide[32].event_data[0].id = Uuid::new_v4();
    db.flush_event_bundles(&wide).await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM event_data")
        .fetch_one(&pool)
        .await?;
    assert_eq!(total, 5 + 33 * 256);
    pool.close().await;
    Ok(())
}
