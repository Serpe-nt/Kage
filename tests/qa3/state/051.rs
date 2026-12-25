// try: the one migration of 3.0.0 builds the schema the 36 built, told apart from 2.2.1's 24
// crate: kage-store
// limit: 5m
//! Three databases on one server: 0001 to 0024 of `v2.2.1`, 0001 to 0036 of
//! the commit before the squash (both read with git) and what the store
//! applies now. Their catalogs are compared, comments left out, columns in
//! any order. The message of the squash says "the same schema at the end", so
//! between the 36 and the one nothing may differ.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::too_many_lines,
    missing_docs
)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use common::TestDb;
use kage_store::Store;
use sqlx::migrate::Migrator;
use sqlx::{AssertSqlSafe, PgPool};

/// The commit that made one migration of the 36.
const SQUASH: &str = "58ead5ec5512fec60e164e831b4f243c08f23fb6";

/// Every table spec §18 names.
const SPEC_TABLES: [&str; 26] = [
    "api_keys",
    "artifacts",
    "attempts",
    "audit_events",
    "bandwidth_usage",
    "crawl_frontier",
    "domain_breakers",
    "health_events",
    "http_assets",
    "http_cookie_changes",
    "http_cookies",
    "job_items",
    "jobs",
    "persona_domain_state",
    "personas",
    "plain_exit_sites",
    "proxies",
    "requests",
    "response_cache",
    "results",
    "selftest_runs",
    "sessions",
    "site_exits",
    "site_scouts",
    "webhook_attempts",
    "webhook_deliveries",
];

/// Everything of a database's schema, one row per thing: its kind, what it
/// belongs to, its name, and what it is. sqlx's own table is left out.
const CATALOG: &str = r"
SELECT 'relation', c.relname::text, '',
       format('kind=%s persistence=%s options=%s toast_options=%s tablespace=%s rowsecurity=%s/%s replica_identity=%s access_method=%s owner=%s acl=%s',
              c.relkind, c.relpersistence, c.reloptions::text, t.reloptions::text, c.reltablespace,
              c.relrowsecurity, c.relforcerowsecurity, c.relreplident, am.amname,
              pg_get_userbyid(c.relowner), c.relacl::text)
  FROM pg_class c
  JOIN pg_namespace n ON n.oid = c.relnamespace AND n.nspname = 'public'
  LEFT JOIN pg_class t ON t.oid = c.reltoastrelid
  LEFT JOIN pg_am am ON am.oid = c.relam
 WHERE c.relkind NOT IN ('i', 'I') AND c.relname <> '_sqlx_migrations'
UNION ALL
SELECT 'column', c.relname::text, a.attname::text,
       format('type=%s notnull=%s default=%s identity=%s generated=%s collation=%s storage=%s compression=%s stattarget=%s options=%s acl=%s',
              format_type(a.atttypid, a.atttypmod), a.attnotnull, pg_get_expr(d.adbin, d.adrelid),
              a.attidentity, a.attgenerated, co.collname, a.attstorage, a.attcompression,
              a.attstattarget, a.attoptions::text, a.attacl::text)
  FROM pg_attribute a
  JOIN pg_class c ON c.oid = a.attrelid
  JOIN pg_namespace n ON n.oid = c.relnamespace AND n.nspname = 'public'
  LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
  LEFT JOIN pg_collation co ON co.oid = a.attcollation
 WHERE a.attnum > 0 AND NOT a.attisdropped AND c.relkind IN ('r', 'p', 'v', 'm', 'f', 'c')
   AND c.relname <> '_sqlx_migrations'
UNION ALL
SELECT 'constraint', coalesce(c.relname, y.typname)::text, k.conname::text,
       format('type=%s def=%s deferrable=%s deferred=%s validated=%s no_inherit=%s',
              k.contype, pg_get_constraintdef(k.oid), k.condeferrable, k.condeferred,
              k.convalidated, k.connoinherit)
  FROM pg_constraint k
  JOIN pg_namespace n ON n.oid = k.connamespace AND n.nspname = 'public'
  LEFT JOIN pg_class c ON c.oid = k.conrelid
  LEFT JOIN pg_type y ON y.oid = k.contypid
 WHERE c.relname IS DISTINCT FROM '_sqlx_migrations'
UNION ALL
SELECT 'index', t.relname::text, i.relname::text,
       format('unique=%s primary=%s exclusion=%s valid=%s ready=%s replica_identity=%s clustered=%s options=%s def=%s',
              x.indisunique, x.indisprimary, x.indisexclusion, x.indisvalid, x.indisready,
              x.indisreplident, x.indisclustered, i.reloptions::text,
              replace(pg_get_indexdef(x.indexrelid), ' INDEX ' || quote_ident(i.relname) || ' ON ',
                      ' INDEX <name> ON '))
  FROM pg_index x
  JOIN pg_class i ON i.oid = x.indexrelid
  JOIN pg_class t ON t.oid = x.indrelid
  JOIN pg_namespace n ON n.oid = t.relnamespace AND n.nspname = 'public'
 WHERE t.relname <> '_sqlx_migrations'
UNION ALL
SELECT 'sequence', c.relname::text, '',
       format('type=%s start=%s increment=%s min=%s max=%s cache=%s cycle=%s owned_by=%s',
              format_type(s.seqtypid, NULL), s.seqstart, s.seqincrement, s.seqmin, s.seqmax,
              s.seqcache, s.seqcycle,
              (SELECT string_agg(format('%s.%s', r.relname, a.attname), ',')
                 FROM pg_depend d
                 JOIN pg_class r ON r.oid = d.refobjid
                 JOIN pg_attribute a ON a.attrelid = r.oid AND a.attnum = d.refobjsubid
                WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype IN ('a', 'i')))
  FROM pg_sequence s
  JOIN pg_class c ON c.oid = s.seqrelid
  JOIN pg_namespace n ON n.oid = c.relnamespace AND n.nspname = 'public'
UNION ALL
SELECT 'type', y.typname::text, '',
       format('kind=%s labels=%s base=%s notnull=%s default=%s', y.typtype,
              (SELECT string_agg(e.enumlabel::text, ',' ORDER BY e.enumsortorder)
                 FROM pg_enum e WHERE e.enumtypid = y.oid),
              format_type(y.typbasetype, y.typtypmod), y.typnotnull, y.typdefault)
  FROM pg_type y
  JOIN pg_namespace n ON n.oid = y.typnamespace AND n.nspname = 'public'
 WHERE y.typtype IN ('e', 'd', 'r', 'm')
UNION ALL
SELECT 'function', p.proname::text, pg_get_function_identity_arguments(p.oid), pg_get_functiondef(p.oid)
  FROM pg_proc p
  JOIN pg_namespace n ON n.oid = p.pronamespace AND n.nspname = 'public'
 WHERE p.prokind IN ('f', 'p')
   AND NOT EXISTS (SELECT 1 FROM pg_depend d
                    WHERE d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'e')
UNION ALL
SELECT 'trigger', c.relname::text, g.tgname::text,
       format('enabled=%s def=%s', g.tgenabled, pg_get_triggerdef(g.oid))
  FROM pg_trigger g
  JOIN pg_class c ON c.oid = g.tgrelid
  JOIN pg_namespace n ON n.oid = c.relnamespace AND n.nspname = 'public'
 WHERE NOT g.tgisinternal
UNION ALL
SELECT 'view', c.relname::text, '', pg_get_viewdef(c.oid)
  FROM pg_class c
  JOIN pg_namespace n ON n.oid = c.relnamespace AND n.nspname = 'public'
 WHERE c.relkind IN ('v', 'm')
UNION ALL
SELECT 'rule', tablename::text, rulename::text, definition
  FROM pg_rules WHERE schemaname = 'public'
UNION ALL
SELECT 'policy', tablename::text, policyname::text,
       format('%s %s %s %s %s', permissive, roles::text, cmd, qual, with_check)
  FROM pg_policies WHERE schemaname = 'public'
UNION ALL
SELECT 'statistics', '', s.stxname::text, pg_get_statisticsobjdef(s.oid)
  FROM pg_statistic_ext s
  JOIN pg_namespace n ON n.oid = s.stxnamespace AND n.nspname = 'public'
UNION ALL
SELECT 'extension', extname::text, '', extversion::text FROM pg_extension
UNION ALL
SELECT 'schema', nspname::text, '', format('acl=%s', nspacl::text)
  FROM pg_namespace WHERE left(nspname::text, 3) <> 'pg_' AND nspname <> 'information_schema'
UNION ALL
SELECT 'setting', coalesce(r.rolname::text, ''), '', s.setconfig::text
  FROM pg_db_role_setting s LEFT JOIN pg_roles r ON r.oid = s.setrole
UNION ALL
SELECT 'collation', '', o.collname::text, ''
  FROM pg_collation o
  JOIN pg_namespace n ON n.oid = o.collnamespace AND n.nspname = 'public'
UNION ALL
SELECT 'operator', '', o.oprname::text, ''
  FROM pg_operator o
  JOIN pg_namespace n ON n.oid = o.oprnamespace AND n.nspname = 'public'
UNION ALL
SELECT 'publication', '', pubname::text, '' FROM pg_publication
UNION ALL
SELECT 'event_trigger', '', evtname::text, '' FROM pg_event_trigger
UNION ALL
SELECT 'default_acl', '', defaclobjtype::text, defaclacl::text FROM pg_default_acl
";

/// Kind, what it belongs to, name, what it is.
type Fact = (String, String, String, String);

/// One of the three databases, as it came out.
struct Built {
    applied: Vec<(i64, bool)>,
    facts: BTreeSet<Fact>,
    tables: Vec<String>,
    rows: BTreeMap<String, i64>,
    sequences: Vec<(String, Option<i64>)>,
}

impl Built {
    fn versions(&self) -> Vec<i64> {
        self.applied.iter().map(|(version, _)| *version).collect()
    }

    fn column(&self, table: &str, column: &str) -> Option<&str> {
        self.facts
            .iter()
            .find(|fact| fact.0 == "column" && fact.1 == table && fact.2 == column)
            .map(|fact| fact.3.as_str())
    }

    fn has_table(&self, table: &str) -> bool {
        self.tables.iter().any(|each| each == table)
    }

    fn filled(&self) -> Vec<(&String, &i64)> {
        self.rows.iter().filter(|(_, count)| **count != 0).collect()
    }
}

/// The repository's git, at its root. A try that cannot read the old
/// migrations fails and says so.
fn git(args: &[&str]) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("THE TRY COULD NOT RUN: git did not start: {error}"));
    assert!(
        out.status.success(),
        "THE TRY COULD NOT RUN: git {args:?} was refused ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Applies the `count` migrations `commit` had, by sqlx's own migrator, which
/// reads `-- no-transaction` from the files as that release's did.
async fn migrate_as(commit: &str, count: usize, pool: &PgPool) {
    let listed = git(&[
        "ls-tree",
        "-r",
        "--name-only",
        "--full-tree",
        commit,
        "--",
        "crates/kage-store/migrations",
    ]);
    let files: Vec<&str> = listed
        .lines()
        .filter(|path| {
            Path::new(path)
                .extension()
                .is_some_and(|extension| extension == "sql")
        })
        .collect();
    assert_eq!(
        files.len(),
        count,
        "THE TRY IS WRONG: the migrations of {commit}: {files:?}"
    );
    let dir = tempfile::tempdir().unwrap();
    for path in files {
        let sql = git(&["show", &format!("{commit}:{path}")]);
        std::fs::write(dir.path().join(Path::new(path).file_name().unwrap()), sql).unwrap();
    }
    let migrator = Migrator::new(dir.path()).await.unwrap();
    migrator
        .run(pool)
        .await
        .unwrap_or_else(|error| panic!("the migrations of {commit} did not apply: {error}"));
}

async fn read(pool: &PgPool) -> Built {
    let applied: Vec<(i64, bool)> =
        sqlx::query_as("SELECT version, success FROM _sqlx_migrations ORDER BY version")
            .fetch_all(pool)
            .await
            .unwrap();
    let facts: Vec<Fact> = sqlx::query_as(CATALOG).fetch_all(pool).await.unwrap();
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename::text FROM pg_tables
         WHERE schemaname = 'public' AND tablename <> '_sqlx_migrations'
         ORDER BY tablename::text COLLATE \"C\"",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let mut rows = BTreeMap::new();
    for table in &tables {
        // A name out of the catalog of a database this test made.
        let count: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT count(*) FROM public.\"{table}\""
        )))
        .fetch_one(pool)
        .await
        .unwrap();
        rows.insert(table.clone(), count);
    }
    let sequences: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT sequencename::text, last_value FROM pg_sequences
         WHERE schemaname = 'public' ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    Built {
        applied,
        facts: facts.into_iter().collect(),
        tables,
        rows,
        sequences,
    }
}

fn said(fact: &Fact) -> String {
    let dot = if fact.1.is_empty() || fact.2.is_empty() {
        ""
    } else {
        "."
    };
    format!("{} {}{dot}{}: {}", fact.0, fact.1, fact.2, fact.3)
}

/// Every difference of two schemas, one line each. What differs in its name
/// only is told apart.
fn differences(old_name: &str, old: &Built, new_name: &str, new: &Built) -> Vec<String> {
    let gone = old.facts.difference(&new.facts);
    let mut came: Vec<&Fact> = new.facts.difference(&old.facts).collect();
    let mut lines = Vec::new();
    for fact in gone {
        let renamed = came.iter().position(|other| {
            !fact.2.is_empty() && other.0 == fact.0 && other.1 == fact.1 && other.3 == fact.3
        });
        match renamed {
            Some(at) => {
                let other = came.remove(at);
                lines.push(format!(
                    "renamed: {} of {}, `{}` in {old_name} is `{}` in {new_name}: {}",
                    fact.0, fact.1, fact.2, other.2, fact.3
                ));
            }
            None => lines.push(format!("only in {old_name}: {}", said(fact))),
        }
    }
    lines.extend(
        came.into_iter()
            .map(|fact| format!("only in {new_name}: {}", said(fact))),
    );
    lines
}

fn kinds(built: &Built) -> BTreeMap<&str, usize> {
    let mut count = BTreeMap::new();
    for fact in &built.facts {
        *count.entry(fact.0.as_str()).or_insert(0) += 1;
    }
    count
}

/// "migration 00NN" in a text, for every NN but the one there is.
fn gone_migrations(file: &str, text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (at, word) in text.match_indices("igration") {
        let rest = text[at + word.len()..]
            .trim_start_matches(|c: char| c == 's' || c == '`' || c.is_whitespace());
        let number: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if number.len() == 4 && number.starts_with("00") && number != "0037" {
            let line = text[..at].matches('\n').count() + 1;
            found.push(format!("{file}:{line} names migration {number}"));
        }
    }
    found
}

/// The texts of 3.0.0 a user reads: the notes of the release, the README, the
/// spec and the runbooks. Plan, decisions and ADRs are history and left out.
fn texts_naming_gone_migrations() -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = |file: &str| std::fs::read_to_string(root.join(file)).unwrap();

    let log = text("CHANGELOG.md");
    let start = log.find("## [Unreleased]").expect("an Unreleased section");
    let end = log[start + 1..]
        .find("\n## [")
        .map_or(log.len(), |at| start + 1 + at);
    let mut found = gone_migrations("CHANGELOG.md (Unreleased)", &log[..end]);

    let mut files = vec!["README.md".to_owned(), "docs/01-spec.md".to_owned()];
    let mut runbooks: Vec<String> = std::fs::read_dir(root.join("docs/runbooks"))
        .unwrap()
        .map(|entry| {
            format!(
                "docs/runbooks/{}",
                entry.unwrap().file_name().into_string().unwrap()
            )
        })
        .collect();
    runbooks.sort();
    files.append(&mut runbooks);
    for file in &files {
        found.extend(gone_migrations(file, &text(file)));
    }
    found
}

fn check(failed: &mut Vec<String>, number: u32, held: bool, what: &str, seen: &str) {
    if held {
        println!("CHECK {number} PASS: {what}; seen: {seen}");
    } else {
        println!("CHECK {number} FAIL: expected: {what}; seen: {seen}");
        failed.push(format!("{number}: {what}"));
    }
}

#[tokio::test]
async fn the_one_migration_builds_the_schema_of_the_36() {
    let db = TestDb::empty().await;
    for create in [
        "CREATE DATABASE of_2_2_1",
        "CREATE DATABASE of_36",
        "CREATE DATABASE of_37",
    ] {
        sqlx::raw_sql(create)
            .execute(db.store.pool())
            .await
            .unwrap();
    }
    let server = db.url.strip_suffix("/postgres").unwrap();
    let connect = async |name: &str| PgPool::connect(&format!("{server}/{name}")).await.unwrap();

    println!();
    let pool = connect("of_2_2_1").await;
    migrate_as("v2.2.1", 24, &pool).await;
    let released = read(&pool).await;

    let pool = connect("of_36").await;
    migrate_as(&format!("{SQUASH}^"), 36, &pool).await;
    let before = read(&pool).await;

    let pool = connect("of_37").await;
    Store::from_pool(pool.clone()).migrate().await.unwrap();
    let now = read(&pool).await;

    for (name, built) in [
        ("0001..0024 of v2.2.1", &released),
        ("0001..0036", &before),
        ("3.0.0", &now),
    ] {
        println!(
            "{name}: versions {:?}; {} tables; things {:?}",
            built.versions(),
            built.tables.len(),
            kinds(built)
        );
    }
    assert_eq!(released.versions(), (1..=24).collect::<Vec<i64>>());
    assert_eq!(before.versions(), (1..=36).collect::<Vec<i64>>());
    for built in [&released, &before, &now] {
        assert!(
            built.column("jobs", "id").is_some() && kinds(built).contains_key("constraint"),
            "THE TRY IS WRONG: the catalog query read next to nothing"
        );
    }

    // For the judge, and for no check: all that 3.0.0 changed since 2.2.1.
    let since_release = differences("2.2.1", &released, "3.0.0", &now);
    println!("--- 2.2.1 against 3.0.0: {} lines", since_release.len());
    for line in &since_release {
        println!("  {line}");
    }

    let between = differences("0001..0036", &before, "0037", &now);
    println!("--- 0001..0036 against 0037: {} lines", between.len());
    for line in &between {
        println!("  {line}");
    }

    let mut failed = Vec::new();
    check(
        &mut failed,
        1,
        now.applied == [(37, true)]
            && released.versions().iter().all(|version| *version < 37)
            && before.versions().iter().all(|version| *version < 37),
        "3.0.0 applies one migration, 37, above every earlier number",
        &format!("applied {:?}", now.applied),
    );
    check(
        &mut failed,
        2,
        between.is_empty(),
        "0037 builds the schema of 0001..0036, no difference",
        &format!("{} differences (listed above)", between.len()),
    );
    check(
        &mut failed,
        3,
        before.filled().is_empty()
            && now.filled().is_empty()
            && before.sequences == now.sequences,
        "an empty database keeps no row of either, and the sequences stand the same",
        &format!(
            "rows of 0036 {:?}, of 0037 {:?}; sequences of 0036 {:?}, of 0037 {:?}",
            before.filled(),
            now.filled(),
            before.sequences,
            now.sequences
        ),
    );
    check(
        &mut failed,
        4,
        now.tables == SPEC_TABLES,
        "the tables are the 26 of spec §18",
        &format!("{:?}", now.tables),
    );
    check(
        &mut failed,
        5,
        released.column("requests", "render").is_some()
            && now.column("requests", "render").is_none()
            && now
                .column("requests", "level")
                .is_some_and(|level| level.contains(" notnull=t ")),
        "requests.render of 2.2.1 is gone and requests.level cannot be NULL",
        &format!(
            "render in 2.2.1 {:?}, in 3.0.0 {:?}; level in 3.0.0 {:?}",
            released.column("requests", "render"),
            now.column("requests", "render"),
            now.column("requests", "level")
        ),
    );
    check(
        &mut failed,
        6,
        released.has_table("robots_cache")
            && !now.has_table("robots_cache")
            && !released.has_table("http_assets")
            && now.has_table("http_assets"),
        "robots_cache of 2.2.1 is gone and http_assets is new",
        &format!("2.2.1 {:?}; 3.0.0 {:?}", released.tables, now.tables),
    );
    let named = texts_naming_gone_migrations();
    check(
        &mut failed,
        7,
        named.is_empty(),
        "no text of the release names a migration that is gone",
        &format!("{named:?}"),
    );

    assert!(failed.is_empty(), "did not hold: {failed:#?}");
}
