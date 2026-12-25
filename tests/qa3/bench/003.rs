// try: a Rust integration test with a Postgres of its own
// crate: kage-store
// limit: 5m
// expect: passed
//! The file goes to `crates/kage-store/tests/`, so `mod common` is that
//! crate's. A query of its own is `sqlx::query_scalar(..)`, never the macro:
//! `.sqlx/` does not know it.
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod common;

use common::TestDb;

#[tokio::test]
async fn a_key_that_was_stored_is_there_for_another_connection() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let other = sqlx::PgPool::connect(&db.url).await.unwrap();
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM api_keys")
        .fetch_all(&other)
        .await
        .unwrap();
    assert_eq!(names, [key.name]);
}
