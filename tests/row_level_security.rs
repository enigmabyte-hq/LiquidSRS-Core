mod common;

use app::models::{
    ApiToken, Card, Deck, Feedback, PublicDeck, SkillMap, Subskill, SubskillLevel, SubskillPrerequisite, User,
};
use app::support::{accounts, database_scope};
use laravel::db;
use laravel::http::StatusCode;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::json;

async fn learner_with_a_deck(name: &str) -> laravel::Result<(User, Deck)> {
    let user = User::factory().create().await?;
    let deck = create!(Deck { user: &user, name }).await?;

    Ok((user, deck))
}

#[laravel::test]
async fn a_query_without_an_ownership_check_sees_only_the_learners_rows(_app: Application) -> laravel::Result<()> {
    let (ada, _) = learner_with_a_deck("Ada's deck").await?;
    learner_with_a_deck("Grace's deck").await?;

    let seen = database_scope::within(Some(&ada), async || Deck::all().await).await?;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].name, "Ada's deck");

    let seen_by_nobody = database_scope::within(None, async || Deck::all().await).await?;
    assert!(seen_by_nobody.is_empty());

    Ok(())
}

#[laravel::test]
async fn a_learner_cannot_write_into_another_learners_deck(_app: Application) -> laravel::Result<()> {
    let (ada, own) = learner_with_a_deck("Ada's deck").await?;
    let (grace, other) = learner_with_a_deck("Grace's deck").await?;

    let as_someone_else = database_scope::within(Some(&ada), async || {
        create!(Card {
            deck_id: other.id,
            user_id: grace.id,
            front: "Q",
            back: "A"
        })
        .await
    })
    .await;
    assert!(as_someone_else.is_err());

    let into_their_deck = database_scope::within(Some(&ada), async || {
        create!(Card {
            deck_id: other.id,
            user_id: ada.id,
            front: "Q",
            back: "A"
        })
        .await
    })
    .await;
    assert!(into_their_deck.is_err());

    let deleted = database_scope::within(Some(&ada), async || {
        let other_id = other.id;

        db::query!("DELETE FROM decks WHERE id = {other_id}").delete().await
    })
    .await?;
    assert_eq!(deleted, 0);

    database_scope::within(Some(&ada), async || {
        create!(Card {
            deck_id: own.id,
            user_id: ada.id,
            front: "Q",
            back: "A"
        })
        .await
    })
    .await?;

    Ok(())
}

#[laravel::test]
async fn feedback_is_seen_and_written_only_by_its_learner(_app: Application) -> laravel::Result<()> {
    let (ada, _) = learner_with_a_deck("Ada's deck").await?;
    let (grace, _) = learner_with_a_deck("Grace's deck").await?;

    database_scope::within(Some(&grace), async || {
        create!(Feedback {
            user_id: grace.id,
            message: "Grace's note"
        })
        .await
    })
    .await?;

    let forged = database_scope::within(Some(&ada), async || {
        create!(Feedback {
            user_id: grace.id,
            message: "Not from Grace"
        })
        .await
    })
    .await;
    assert!(forged.is_err());

    let seen = database_scope::within(Some(&ada), async || Feedback::all().await).await?;
    assert!(seen.is_empty());

    let changed = database_scope::within(Some(&grace), async || {
        db::query!("UPDATE feedback SET message = 'changed'").update().await
    })
    .await;
    assert!(changed.is_err(), "feedback can't be edited once sent");

    Ok(())
}

#[laravel::test]
async fn subskills_and_their_levels_stay_with_their_learner(_app: Application) -> laravel::Result<()> {
    let (ada, own_deck) = learner_with_a_deck("Ada's deck").await?;
    let (grace, _) = learner_with_a_deck("Grace's deck").await?;

    let (graces_map, graces_subskill) = database_scope::within(Some(&grace), async || {
        let skill_map = create!(SkillMap {
            user_id: grace.id,
            topic: "Rust"
        })
        .await?;
        let subskill = create!(Subskill {
            user_id: grace.id,
            skill_map_id: skill_map.id,
            name: "Traits",
            key: "traits"
        })
        .await?;

        Ok((skill_map, subskill))
    })
    .await?;

    let seen = database_scope::within(Some(&ada), async || Subskill::all().await).await?;
    assert!(seen.is_empty());

    let under_their_map = database_scope::within(Some(&ada), async || {
        create!(Subskill {
            user_id: ada.id,
            skill_map_id: graces_map.id,
            name: "Traits",
            key: "traits"
        })
        .await
    })
    .await;
    assert!(under_their_map.is_err());

    let on_their_subskill = database_scope::within(Some(&ada), async || {
        create!(SubskillLevel {
            user_id: ada.id,
            subskill_id: graces_subskill.id,
            level: 5_i16,
            created_at: laravel::now().timestamp()
        })
        .await
    })
    .await;
    assert!(on_their_subskill.is_err());

    let linked_to_theirs = database_scope::within(Some(&ada), async || {
        create!(Card {
            deck_id: own_deck.id,
            user_id: ada.id,
            front: "Q",
            back: "A",
            subskill_id: graces_subskill.id
        })
        .await
    })
    .await;
    assert!(linked_to_theirs.is_err());

    Ok(())
}

#[laravel::test]
async fn parts_and_prerequisites_stay_with_their_learner_and_topic(_app: Application) -> laravel::Result<()> {
    let ada = User::factory().create().await?;
    let grace = User::factory().create().await?;
    let subskill_on = async |user: &User, topic: &'static str, name: &'static str| {
        database_scope::within(Some(user), async || {
            let skill_map = SkillMap::first_or_create(
                SkillMap::user_id.eq(user.id) & SkillMap::topic.eq(topic),
                create!(SkillMap { .. }),
            )
            .await?;

            create!(Subskill {
                user_id: user.id,
                skill_map_id: skill_map.id,
                name,
                key: name
            })
            .await
        })
        .await
    };
    let graces = subskill_on(&grace, "Rust", "traits").await?;
    let moves = subskill_on(&ada, "Rust", "moves").await?;
    let borrowing = subskill_on(&ada, "Rust", "borrowing").await?;
    let closures = subskill_on(&ada, "PHP", "closures").await?;

    let part_of = async |parent_id: u64| {
        database_scope::within(Some(&ada), async || {
            create!(Subskill {
                user_id: ada.id,
                skill_map_id: moves.skill_map_id,
                parent_id,
                name: "part",
                key: "part"
            })
            .await
        })
        .await
    };
    assert!(part_of(graces.id).await.is_err(), "under another learner's subskill");
    assert!(part_of(closures.id).await.is_err(), "under another topic's subskill");

    let needing = async |subskill_id: u64, required_id: u64| {
        database_scope::within(Some(&ada), async || {
            create!(SubskillPrerequisite {
                user_id: ada.id,
                skill_map_id: moves.skill_map_id,
                subskill_id,
                required_id,
                created_at: laravel::now().timestamp()
            })
            .await
        })
        .await
    };
    assert!(
        needing(borrowing.id, graces.id).await.is_err(),
        "another learner's subskill first"
    );
    assert!(
        needing(graces.id, borrowing.id).await.is_err(),
        "before another learner's subskill"
    );
    assert!(
        needing(borrowing.id, closures.id).await.is_err(),
        "another topic's subskill first"
    );
    assert!(needing(borrowing.id, borrowing.id).await.is_err(), "itself first");
    needing(borrowing.id, moves.id).await?;

    let seen = database_scope::within(Some(&grace), async || SubskillPrerequisite::all().await).await?;
    assert!(seen.is_empty());

    let for_another = database_scope::within(Some(&grace), async || {
        create!(SubskillPrerequisite {
            user_id: ada.id,
            skill_map_id: moves.skill_map_id,
            subskill_id: moves.id,
            required_id: borrowing.id,
            created_at: laravel::now().timestamp()
        })
        .await
    })
    .await;
    assert!(for_another.is_err());

    Ok(())
}

#[laravel::test]
async fn tokens_are_hidden_and_public_decks_are_read_only(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let (_, plain_text) =
        app::actions::tokens::issue(&user, &app::support::names::Name::new("Claude").unwrap()).await?;
    let hash = ApiToken::hash(&plain_text);

    let visible = database_scope::within(None, async || ApiToken::all().await).await?;
    assert!(visible.is_empty());

    let owner = database_scope::within(None, async || {
        db::query!("SELECT authenticate_api_token({hash})")
            .select_as::<Option<i64>>()
            .await
    })
    .await?;
    assert_eq!(owner, [Some(i64::try_from(user.id).unwrap())]);

    let forged = database_scope::within(Some(&user), async || {
        db::query!("UPDATE api_tokens SET token_hash = 'x'").update().await
    })
    .await;
    assert!(forged.is_err());

    let published = database_scope::within(Some(&user), async || {
        create!(PublicDeck {
            slug: "mine",
            title: "Mine",
            description: "Not allowed"
        })
        .await
    })
    .await;
    assert!(published.is_err());

    Ok(())
}

#[laravel::test]
async fn accounts_and_learners_data_are_out_of_each_others_reach(_app: Application) -> laravel::Result<()> {
    let (ada, _) = learner_with_a_deck("Ada's deck").await?;

    for table in ["users", "sessions", "cache", "jobs", "email_code_challenges"] {
        let read = database_scope::within(Some(&ada), async || db::table(table).count().await).await;
        assert!(read.is_err(), "the learners' role read {table}");
    }

    let found = accounts::within(async || User::find(ada.id).await).await??;
    assert_eq!(found.map(|user| user.email), Some(ada.email.clone()));

    let decks = accounts::within(async || Deck::all().await).await?;
    assert!(decks.is_err());

    Ok(())
}

/// A route an application adds to the API, reporting the database role it runs as.
async fn role() -> laravel::Result<String> {
    Ok(db::query!("SELECT current_user::text")
        .scalar::<String>()
        .await?
        .unwrap_or_default())
}

fn app_with_an_api_route() -> Application {
    app::testing::configure()
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.get("/role", role);
            });
        })
        .create()
}

#[laravel::test(app = app_with_an_api_route)]
async fn api_routes_run_as_the_restricted_role(app: Application) {
    let response = app.get("/api/v1/role").await;

    response.assert_ok();
    assert_eq!(response.text(), "app_liquidsrs");
}

const WRITER: &str = "writer@example.com";

/// A route an application adds to the API: it makes a deck for the writer, then answers `status`.
async fn write_then(status: u16) -> laravel::Result<Response> {
    let writer = accounts::within(async || User::query().filter(User::email.eq(WRITER)).first().await).await??;
    let writer = writer.expect("the test makes the writer first");

    database_scope::act_as(&writer).await?;
    create!(Deck {
        user_id: writer.id,
        name: format!("Answered {status}")
    })
    .await?;

    Ok(Json(json!({}))
        .with_status(StatusCode::from_u16(status).unwrap())
        .into_response())
}

fn app_with_a_writing_route() -> Application {
    app::testing::configure()
        .with_routing(|routing, _| {
            routing.api(|route| {
                for status in [200, 201, 302, 404, 422, 500, 503] {
                    route.post(&format!("/write/{status}"), async move || write_then(status).await);
                }
            });
        })
        .create()
}

/// What a request wrote is kept when it succeeds or redirects, and dropped when it answers with
/// a client or server error.
#[laravel::test(app = app_with_a_writing_route)]
async fn a_request_keeps_its_writes_only_without_an_error(app: Application) -> laravel::Result<()> {
    let writer = User::factory().state(|user, _| user.email(WRITER)).create().await?;

    for status in [200, 201, 302, 404, 422, 500, 503] {
        let response = app.post(format!("/api/v1/write/{status}")).await;
        assert_eq!(response.status().as_u16(), status);

        let kept = Deck::query()
            .filter(Deck::user_id.eq(writer.id) & Deck::name.eq(format!("Answered {status}")))
            .count()
            .await?;
        assert_eq!(kept, u64::from(status < 400), "answered {status}");
    }

    Ok(())
}

/// A transaction acts as one learner. Acting as the same one again is allowed, and acting as
/// another fails and leaves the first in place.
#[laravel::test]
async fn a_transaction_acts_as_one_learner(_app: Application) -> laravel::Result<()> {
    use app::support::database_scope;

    let ada = User::factory().create().await?;
    let grace = User::factory().create().await?;

    let acting = database_scope::within(Some(&ada), async || {
        database_scope::act_as(&ada).await?;

        let switched = database_scope::act_as(&grace).await;
        assert!(switched.is_err());

        laravel::db::query!("SELECT COALESCE(current_setting('app.user_id', true), '')")
            .scalar::<String>()
            .await
    })
    .await?;

    assert_eq!(acting, Some(ada.id.to_string()));

    // The next transaction starts with no learner, so it may act as another.
    database_scope::within(Some(&grace), async || Ok(())).await?;

    // Outside a scope there is no transaction for the setting to last in.
    let outside = database_scope::act_as(&ada).await;
    assert!(outside.unwrap_err().to_string().contains("database scope"));

    Ok(())
}

/// The check the server makes of its own login: the role the tests log in with owns the tables,
/// and the restricted role the application changes to is still reported by its login.
#[laravel::test]
async fn a_login_that_owns_the_tables_is_reported(_app: Application) -> laravel::Result<()> {
    use app::support::database_scope;

    assert!(database_scope::login_sees_every_row().await?);
    assert!(database_scope::within(None, async || database_scope::login_sees_every_row().await).await?);

    Ok(())
}

/// A server that logs in as the application's own role isn't reported.
#[laravel::test]
async fn a_login_as_the_applications_role_is_not_reported(_app: Application) -> laravel::Result<()> {
    use app::support::database_scope;

    db::query!("SET LOCAL SESSION AUTHORIZATION app_liquidsrs")
        .statement()
        .await?;
    let sees_every_row = database_scope::login_sees_every_row().await;
    db::query!("RESET SESSION AUTHORIZATION").statement().await?;

    assert!(!sees_every_row?);

    Ok(())
}

/// Every table in the schema either holds learners' rows, and then has row-level security with
/// a policy for the application's role, or is named here as one that doesn't. A new table has to
/// be put in one of the two.
#[laravel::test]
async fn every_table_has_a_policy_or_is_listed_as_shared(_app: Application) -> laravel::Result<()> {
    const SHARED: [&str; 13] = [
        // The test framework's own marker table.
        "refreshed_database",
        "cache",
        "cache_locks",
        "failed_jobs",
        "job_batch_jobs",
        "job_batches",
        "jobs",
        "migrations",
        // Assistants that registered for OAuth, which belong to no learner.
        "oauth_clients",
        "public_deck_cards",
        "public_decks",
        "sessions",
        "users",
    ];

    let tables = db::query!(
        "SELECT c.relname::text AS name,
                c.relrowsecurity AND EXISTS (
                    SELECT 1 FROM pg_policies p
                    WHERE p.schemaname = 'public' AND p.tablename = c.relname
                      AND 'app_liquidsrs' = ANY (p.roles)
                      AND p.qual LIKE '%app_user_id()%'
                ) AS has_policy,
                EXISTS (
                    SELECT 1 FROM information_schema.columns col
                    WHERE col.table_schema = 'public' AND col.table_name = c.relname
                      AND col.column_name = 'user_id'
                ) AS has_owner
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public' AND c.relkind = 'r'
         ORDER BY c.relname"
    )
    .select_as::<(String, bool, bool)>()
    .await?;

    assert!(tables.len() > SHARED.len());

    for (name, has_policy, has_owner) in tables {
        if SHARED.contains(&name.as_str()) {
            assert!(!has_policy, "{name} is listed as shared but has a learner policy");
        } else {
            assert!(has_owner, "{name} has no user_id column and isn't listed as shared");
            assert!(
                has_policy,
                "{name} holds learners' rows without a policy for app_liquidsrs"
            );
        }
    }

    Ok(())
}

/// What a scope leaves behind: the role queries run as and the learner whose rows they see.
async fn standing() -> laravel::Result<(String, String)> {
    Ok(
        db::query!("SELECT current_user::text, COALESCE(current_setting('app.user_id', true), '')")
            .select_as::<(String, String)>()
            .await?
            .into_iter()
            .next()
            .unwrap_or_default(),
    )
}

/// A scope opened inside another one ends without ending the outer one: the rest of the outer
/// scope still runs as the restricted role and still sees its learner's rows.
#[laravel::test]
async fn a_scope_inside_another_leaves_the_outer_one_as_it_was(_app: Application) -> laravel::Result<()> {
    let (ada, _) = learner_with_a_deck("Ada's deck").await?;
    let (grace, _) = learner_with_a_deck("Grace's deck").await?;
    let before = standing().await?;

    let (after_inner, seen) = database_scope::within(Some(&ada), async || {
        database_scope::within(None, async || Ok(())).await?;
        database_scope::within(Some(&ada), async || Ok(())).await?;

        let as_another = database_scope::within(Some(&grace), async || Ok(())).await;
        assert!(as_another.is_err());

        let failed: laravel::Result<()> =
            database_scope::within(None, async || Err(laravel::Error::msg("the work failed"))).await;
        assert!(failed.is_err());

        Ok((standing().await?, Deck::all().await?))
    })
    .await?;

    assert_eq!(after_inner, ("app_liquidsrs".to_owned(), ada.id.to_string()));
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].name, "Ada's deck");
    assert_eq!(standing().await?, before);

    Ok(())
}

/// Scopes inside scopes, to any depth: who each one acts as, and whether its work fails.
#[derive(Clone, Debug)]
struct Nested {
    learner: Option<usize>,
    fails: bool,
    inner: Vec<Nested>,
}

fn nested() -> impl proptest::strategy::Strategy<Value = Nested> {
    use proptest::prelude::*;

    let scope = (prop::option::of(0usize..2), prop::bool::weighted(0.2));
    let leaf = scope.clone().prop_map(|(learner, fails)| Nested {
        learner,
        fails,
        inner: Vec::new(),
    });

    leaf.prop_recursive(4, 12, 3, move |inner| {
        (scope.clone(), prop::collection::vec(inner, 0..3)).prop_map(|((learner, fails), inner)| Nested {
            learner,
            fails,
            inner,
        })
    })
}

/// Plays `scope` and checks, at every step, the role and learner against a plain model: a scope
/// acts as its own learner or else the one around it, a second learner is refused, and when a
/// scope ends, whether its work failed or not, what stood before it stands again.
async fn play(scope: &Nested, learners: &[User; 2], acting: Option<usize>) -> laravel::Result<()> {
    let before = standing().await?;
    let refused = matches!((scope.learner, acting), (Some(wanted), Some(already)) if wanted != already);
    let inside = scope.learner.or(acting);

    let outcome = database_scope::within(scope.learner.map(|index| &learners[index]), async || {
        assert!(!refused, "{scope:?} acts as a second learner");

        let expected = (
            "app_liquidsrs".to_owned(),
            inside.map(|index| learners[index].id.to_string()).unwrap_or_default(),
        );
        assert_eq!(standing().await?, expected, "{scope:?}");

        for inner in &scope.inner {
            Box::pin(play(inner, learners, inside)).await?;
            assert_eq!(standing().await?, expected, "{scope:?} after {inner:?}");
        }

        let seen = Deck::all().await?;
        assert_eq!(seen.len(), usize::from(inside.is_some()), "{scope:?}");

        if scope.fails {
            return Err(laravel::Error::msg("the work failed"));
        }

        Ok(())
    })
    .await;

    assert_eq!(outcome.is_err(), refused || scope.fails, "{scope:?}: {outcome:?}");
    assert_eq!(standing().await?, before, "{scope:?}");

    Ok(())
}

#[laravel::test]
async fn nested_scopes_agree_with_the_model(_app: Application) -> laravel::Result<()> {
    let (ada, _) = learner_with_a_deck("Ada's deck").await?;
    let (grace, _) = learner_with_a_deck("Grace's deck").await?;
    let learners = [ada, grace];

    for scope in common::samples(nested()) {
        play(&scope, &learners, None).await?;
    }

    Ok(())
}
