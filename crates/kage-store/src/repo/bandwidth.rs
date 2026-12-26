//! The `bandwidth_usage` table: bytes through the forwarder per hour,
//! persona and domain (decision D5).

use jiff::Timestamp;
use jiff_sqlx::ToSqlx as _;
use kage_core::domain::{BandwidthUsage, Exit};
use kage_core::ids::PersonaId;
use uuid::Uuid;

use super::{page_limit, repository};
use crate::StoreError;
use crate::convert::{to_i64, to_u64};

const TABLE: &str = "bandwidth_usage";

repository!(
    /// Bytes through the forwarder.
    BandwidthRepo
);

/// Bytes in both directions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Traffic {
    /// Bytes sent towards the proxy.
    pub bytes_up: u64,
    /// Bytes received from the proxy.
    pub bytes_down: u64,
}

impl Traffic {
    /// Both directions together.
    pub const fn total(&self) -> u64 {
        self.bytes_up.saturating_add(self.bytes_down)
    }
}

fn traffic(up: i64, down: i64) -> Result<Traffic, StoreError> {
    Ok(Traffic {
        bytes_up: to_u64((TABLE, "bytes_up"), up)?,
        bytes_down: to_u64((TABLE, "bytes_down"), down)?,
    })
}

impl BandwidthRepo<'_> {
    /// Adds bytes to what is stored for their hour, persona, domain and
    /// egress. Everything is added in one transaction, or nothing.
    ///
    /// # Errors
    ///
    /// Fails when a query fails (the persona does not exist, the hour is
    /// not the start of one) or a count is out of range.
    pub async fn add(&self, usages: &[BandwidthUsage]) -> Result<(), StoreError> {
        if usages.is_empty() {
            return Ok(());
        }
        let mut transaction = self.pool.begin().await?;
        for usage in usages {
            sqlx::query!(
                "INSERT INTO bandwidth_usage (hour, persona_id, domain, egress, bytes_up, bytes_down)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (hour, persona_id, domain, egress) DO UPDATE
                 SET bytes_up = bandwidth_usage.bytes_up + EXCLUDED.bytes_up,
                     bytes_down = bandwidth_usage.bytes_down + EXCLUDED.bytes_down",
                usage.hour.to_sqlx(),
                usage.persona_id.map(|id| id.as_uuid()),
                usage.domain,
                usage.egress.as_str(),
                to_i64((TABLE, "bytes_up"), usage.bytes_up)?,
                to_i64((TABLE, "bytes_down"), usage.bytes_down)?,
            )
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Deletes the counts of the hours before `before` (F595), in batches of
    /// at most `batch` rows, each a statement of its own. Returns how many
    /// rows went.
    ///
    /// # Errors
    ///
    /// Fails when a query fails; what earlier batches deleted stays deleted.
    pub async fn delete_before(&self, before: Timestamp, batch: u32) -> Result<u64, StoreError> {
        let batch = i64::from(batch.max(1));
        let mut deleted = 0;
        loop {
            let done = sqlx::query!(
                "DELETE FROM bandwidth_usage WHERE ctid = ANY (ARRAY(
                     SELECT ctid FROM bandwidth_usage WHERE hour < $1 LIMIT $2
                 ))",
                before.to_sqlx(),
                batch,
            )
            .execute(self.pool)
            .await?;
            deleted += done.rows_affected();
            if done.rows_affected() < batch.unsigned_abs() {
                return Ok(deleted);
            }
        }
    }

    /// Everything counted from `since` on that left through `egress`:
    /// the pool's is what the proxy plan's budget is judged on.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn total_since(&self, since: Timestamp, egress: Exit) -> Result<Traffic, StoreError> {
        let row = sqlx::query!(
            r#"SELECT COALESCE(SUM(bytes_up), 0)::bigint AS "up!",
                      COALESCE(SUM(bytes_down), 0)::bigint AS "down!"
               FROM bandwidth_usage WHERE hour >= $1 AND egress = $2"#,
            since.to_sqlx(),
            egress.as_str(),
        )
        .fetch_one(self.pool)
        .await?;
        traffic(row.up, row.down)
    }

    /// What each persona exchanged from `since` on, the heaviest first; a
    /// plain client's bytes are no persona's.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn by_persona_since(
        &self,
        since: Timestamp,
    ) -> Result<Vec<(PersonaId, Traffic)>, StoreError> {
        struct Row {
            persona_id: Option<Uuid>,
            up: i64,
            down: i64,
        }
        sqlx::query_as!(
            Row,
            r#"SELECT persona_id,
                      SUM(bytes_up)::bigint AS "up!",
                      SUM(bytes_down)::bigint AS "down!"
               FROM bandwidth_usage WHERE hour >= $1 AND persona_id IS NOT NULL
               GROUP BY persona_id
               ORDER BY SUM(bytes_up) + SUM(bytes_down) DESC, persona_id"#,
            since.to_sqlx(),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .filter_map(|row| {
            let persona = row.persona_id.map(PersonaId::from_uuid)?;
            Some(traffic(row.up, row.down).map(|traffic| (persona, traffic)))
        })
        .collect()
    }

    /// What was exchanged per domain from `since` on, the heaviest first,
    /// at most `limit` domains.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn by_domain_since(
        &self,
        since: Timestamp,
        limit: u32,
    ) -> Result<Vec<(String, Traffic)>, StoreError> {
        struct Row {
            domain: String,
            up: i64,
            down: i64,
        }
        sqlx::query_as!(
            Row,
            r#"SELECT domain,
                      SUM(bytes_up)::bigint AS "up!",
                      SUM(bytes_down)::bigint AS "down!"
               FROM bandwidth_usage WHERE hour >= $1
               GROUP BY domain
               ORDER BY SUM(bytes_up) + SUM(bytes_down) DESC, domain
               LIMIT $2"#,
            since.to_sqlx(),
            page_limit(limit),
        )
        .fetch_all(self.pool)
        .await?
        .into_iter()
        .map(|row| Ok((row.domain, traffic(row.up, row.down)?)))
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::Traffic;

    #[test]
    fn the_total_is_both_directions() {
        let traffic = Traffic {
            bytes_up: 5,
            bytes_down: 7,
        };

        assert_eq!(traffic.total(), 12);
        assert_eq!(Traffic::default().total(), 0);
        let huge = Traffic {
            bytes_up: u64::MAX,
            bytes_down: 1,
        };
        assert_eq!(huge.total(), u64::MAX);
    }
}
