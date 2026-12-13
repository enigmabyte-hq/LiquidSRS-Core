use laravel::db::{self, Transaction};

/// What a learner answered in a tutoring session, kept with the subskill it was asked about, and
/// the learner's choice of whether to keep answers at all. `keeps_answers` is empty until they
/// have been asked.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("learner_choices", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.boolean("keeps_answers").nullable();
            table.timestamps();

            table.unique(["user_id"]);
        })
        .await?;

    tx.schema()
        .create("subskill_answers", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.foreign_id("skill_map_id").constrained().cascade_on_delete();
            table.foreign_id("subskill_id");
            table.text("question");
            table.text("answer");
            table.string("result");
            table.timestamp("created_at").nullable();

            table.index(["subskill_id", "id"]);
        })
        .await?;

    db::query!(
        r"
        ALTER TABLE subskill_answers
            ADD CONSTRAINT subskill_answers_subskill FOREIGN KEY (subskill_id, skill_map_id)
                REFERENCES subskills (id, skill_map_id) ON DELETE CASCADE,
            ADD CONSTRAINT subskill_answers_result CHECK (result IN ('right', 'partly', 'wrong')),
            ADD CONSTRAINT subskill_answers_question_length CHECK (char_length(question) BETWEEN 1 AND 500),
            ADD CONSTRAINT subskill_answers_answer_length CHECK (char_length(answer) <= 1000);

        GRANT SELECT, INSERT, UPDATE ON learner_choices TO app_liquidsrs;
        GRANT SELECT, INSERT, DELETE ON subskill_answers TO app_liquidsrs;
        GRANT USAGE, SELECT ON SEQUENCE learner_choices_id_seq, subskill_answers_id_seq TO app_liquidsrs;

        ALTER TABLE learner_choices ENABLE ROW LEVEL SECURITY;
        ALTER TABLE subskill_answers ENABLE ROW LEVEL SECURITY;

        CREATE POLICY owner ON learner_choices TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id());

        CREATE POLICY owner ON subskill_answers TO app_liquidsrs
            USING (user_id = app_user_id())
            WITH CHECK (user_id = app_user_id() AND EXISTS (SELECT 1 FROM subskills WHERE subskills.id = subskill_id));
        "
    )
    .unprepared()
    .await?;

    Ok(())
}
