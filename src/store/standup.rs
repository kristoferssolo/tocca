use crate::{
    api::SavedStandup,
    store::{
        Result, Store,
        time::{format_timestamp, parse_timestamp},
    },
};

impl Store {
    /// Load the standup draft the user last saved, if any
    ///
    /// # Errors
    ///
    /// Returns an error if the query fails or the stored time is malformed.
    pub async fn load_standup(&self) -> Result<Option<SavedStandup>> {
        let row = sqlx::query!(
            r#"
            SELECT
                text,
                saved_at
            FROM
                standup_draft
            WHERE
                id = 1
            "#
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(SavedStandup {
                text: row.text,
                saved_at: parse_timestamp("standup_draft.saved_at", &row.saved_at)?,
            })
        })
        .transpose()
    }

    /// Save `standup`, replacing the one saved before
    ///
    /// # Errors
    ///
    /// Returns an error if the database write fails.
    pub async fn save_standup(&self, standup: &SavedStandup) -> Result<()> {
        let saved_at = format_timestamp(standup.saved_at);
        sqlx::query!(
            r#"
            INSERT INTO
                standup_draft (id, text, saved_at)
            VALUES
                (1, ?1, ?2) ON CONFLICT (id) DO
            UPDATE
            SET
                text = excluded.text,
                saved_at = excluded.saved_at
            "#,
            standup.text,
            saved_at,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::open_temp_store;
    use claims::{assert_ok, assert_ok_eq};

    fn standup(text: &str, saved_at: &str) -> SavedStandup {
        SavedStandup {
            text: text.to_owned(),
            saved_at: assert_ok!(saved_at.parse()),
        }
    }

    #[tokio::test]
    async fn the_last_saved_standup_survives_a_restart() {
        let db = open_temp_store().await;
        assert_ok_eq!(db.store.load_standup().await, None);

        let first = standup("1. Shipped", "2026-12-10T07:30:00Z");
        let second = standup("1. Shipped\n2. Tests", "2026-12-14T07:45:00Z");
        assert_ok!(db.store.save_standup(&first).await);
        assert_ok!(db.store.save_standup(&second).await);
        db.store.close().await;

        let reopened = assert_ok!(Store::open(&db.path).await);
        assert_ok_eq!(reopened.load_standup().await, Some(second));
    }
}
