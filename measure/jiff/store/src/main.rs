//! ADR 0028's open points 1 and 2 on Kage's own tables: parameters, columns
//! that may and may not be null, arrays, a day, and what is refused.

use jiff::{SignedDuration, Timestamp, civil};
use jiff_sqlx::ToSqlx as _;

/// As a row struct of `kage-store` would be: a plain column is jiff's own
/// type, a nullable one the wrapper's.
#[derive(Debug)]
struct Row {
    domain: String,
    updated_at: Timestamp,
    paused_until: Option<jiff_sqlx::Timestamp>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pool = sqlx::PgPool::connect(&std::env::var("TRIAL_DATABASE_URL")?).await?;
    // Postgres keeps microseconds: what is below them is cut, before 2000 too.
    let now = Timestamp::new(1_798_156_800, 123_456_789)?;
    let kept = Timestamp::new(1_798_156_800, 123_456_000)?;
    let later = kept + SignedDuration::from_hours(24);

    // A parameter, and one that may be null.
    for (domain, until) in [("a.example", Some(later)), ("b.example", None)] {
        sqlx::query!(
            "INSERT INTO domain_breakers (domain, updated_at, paused_until) VALUES ($1, $2, $3)",
            domain,
            now.to_sqlx(),
            until.map(Timestamp::to_sqlx),
        )
        .execute(&pool)
        .await?;
    }

    // Arrays, as the store writes a jar or a job's items.
    let domains = ["c.example", "d.example"].map(str::to_owned);
    let at = [kept.to_sqlx(), later.to_sqlx()];
    let until = [None, Some(later.to_sqlx())];
    sqlx::query!(
        "INSERT INTO domain_breakers (domain, updated_at, paused_until)
         SELECT * FROM UNNEST($1::text[], $2::timestamptz[], $3::timestamptz[])",
        &domains[..],
        &at[..] as _,
        &until[..] as _,
    )
    .execute(&pool)
    .await?;

    // Rows into a struct.
    let none: Option<Timestamp> = None;
    let rows = sqlx::query_as!(
        Row,
        "SELECT domain, updated_at, paused_until FROM domain_breakers
         WHERE updated_at >= $1 AND (paused_until > $2 OR $2 IS NULL) ORDER BY domain",
        kept.to_sqlx(),
        none.map(Timestamp::to_sqlx),
    )
    .fetch_all(&pool)
    .await?;
    let read: Vec<(&str, Timestamp, Option<Timestamp>)> = rows
        .iter()
        .map(|row| {
            (
                row.domain.as_str(),
                row.updated_at,
                row.paused_until.map(jiff_sqlx::Timestamp::to_jiff),
            )
        })
        .collect();
    assert_eq!(
        read,
        [
            ("a.example", kept, Some(later)),
            ("b.example", kept, None),
            ("c.example", kept, None),
            ("d.example", later, Some(later)),
        ]
    );
    println!("ok: parameters, arrays, a column and a nullable column");

    // A scalar and an anonymous record.
    let one =
        sqlx::query_scalar!("SELECT updated_at FROM domain_breakers WHERE domain = 'a.example'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(one.to_jiff(), kept);
    let record = sqlx::query!(
        "SELECT updated_at, paused_until FROM domain_breakers WHERE domain = 'a.example'"
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(record.updated_at.to_jiff(), kept);
    assert_eq!(
        record.paused_until.map(jiff_sqlx::Timestamp::to_jiff),
        Some(later)
    );
    println!("ok: a scalar and a record");

    // A day, as `persona_domain_state.counter_day`.
    let day = civil::date(2026, 12, 24);
    let back = sqlx::query_scalar!(r#"SELECT $1::date AS "day!""#, day.to_sqlx())
        .fetch_one(&pool)
        .await?;
    assert_eq!(back.to_jiff(), day);
    println!("ok: a day");

    // Without the macros, as the tests do.
    let old = Timestamp::new(900_000_000, 999_999_999)?;
    let back: jiff_sqlx::Timestamp = sqlx::query_scalar("SELECT $1::timestamptz")
        .bind(old.to_sqlx())
        .fetch_one(&pool)
        .await?;
    println!("before 2000: {old} is kept as {}", back.to_jiff());
    println!("the last moment: {}", Timestamp::MAX);

    #[cfg(feature = "bare-parameter")]
    sqlx::query!("UPDATE domain_breakers SET updated_at = $1", now)
        .execute(&pool)
        .await?;

    #[cfg(feature = "bare-nullable")]
    {
        struct Bare {
            paused_until: Option<Timestamp>,
        }
        let bare = sqlx::query_as!(Bare, "SELECT paused_until FROM domain_breakers")
            .fetch_all(&pool)
            .await?;
        println!("{:?}", bare.first().map(|row| row.paused_until));
    }
    Ok(())
}
