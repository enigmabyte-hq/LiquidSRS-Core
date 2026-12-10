use laravel::context::Context;
use laravel::http::StatusCode;
use rmcp::handler::server::tool::{IntoCallToolResult, ToolCallContext};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ExtensionCapabilities, Implementation,
    ListResourcesResult, PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse, ServerCapabilities,
    ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::study_app;
use crate::actions::cards::{self, NewCard};
use crate::actions::tutor::{self, Progress};
use crate::actions::{decks, feedback, reviews, study};
use crate::models::{Card, CardSource, Deck, SkillMap, User};
use crate::support::database_scope::{self, Outcome};
use crate::support::names::{Name, NameError};
use crate::support::scheduling::Grade;

const MOST_CARDS_PER_CALL: usize = 100;
const LONGEST_NAME: usize = Name::LONGEST;
const DEFAULT_BATCH: u64 = 10;
const LARGEST_BATCH: u64 = 50;
const LONGEST_QUERY: usize = 500;
const LONGEST_REQUEST_ID: usize = 100;

const INSTRUCTIONS: &str = "LiquidSRS is the user's spaced-repetition study app. Use create_cards to save \
what they are learning, get_due_cards to quiz them one card at a time (show the question, wait for their \
answer, then reveal), and record_reviews with only the grades they actually earned. Check search_cards \
before creating cards to avoid duplicates. Use tutor_state to resume or save a tutoring session.";

/// The tools one signed-in learner's assistant may call.
#[derive(Clone)]
pub struct Server {
    user: User,
    application: Context,
}

impl Server {
    /// Must be called while the application is handling a request.
    pub fn new(user: User) -> laravel::Result<Self> {
        let application = Context::current()
            .ok_or_else(|| laravel::Error::msg("an MCP server is created while handling a request"))?;

        Ok(Self { user, application })
    }
}

#[tool_handler]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut extensions = ExtensionCapabilities::new();
        extensions.insert(
            study_app::EXTENSION.to_owned(),
            [("mimeTypes".to_owned(), json!([study_app::MIME_TYPE]))]
                .into_iter()
                .collect(),
        );

        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .enable_extensions_with(extensions)
            .build();

        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new("liquidsrs", env!("CARGO_PKG_VERSION")).with_title("LiquidSRS"))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::with_all_items(vec![study_app::resource()]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        if request.uri == study_app::URI {
            Ok(study_app::contents().into())
        } else {
            Err(ErrorData::resource_not_found(
                format!("There is no resource `{}`.", request.uri),
                None,
            ))
        }
    }

    /// The SDK runs each call on its own Tokio task, where the framework's database and
    /// configuration helpers only work inside the application context of the request. The call
    /// gets its own transaction there, limited to this learner's rows.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let call = ToolCallContext::new(self, request, context);

        self.application
            .clone()
            .scope(async {
                database_scope::deciding(Some(&self.user), async || {
                    let result = Self::tool_router().call(call).await;

                    Ok(if succeeded(&result) {
                        Outcome::Keep(result)
                    } else {
                        Outcome::Discard(result)
                    })
                })
                .await
                .unwrap_or_else(|error| {
                    tracing::error!(error = ?error, "an MCP tool call could not use the database");

                    Err(ErrorData::internal_error(
                        "LiquidSRS could not complete this request.",
                        None,
                    ))
                })
            })
            .await
    }
}

fn succeeded(result: &Result<CallToolResponse, ErrorData>) -> bool {
    match result {
        Ok(CallToolResponse::Complete(result)) => result.is_error != Some(true),
        Ok(_) => true,
        Err(_) => false,
    }
}

/// What went wrong in a tool call. The assistant reads an invalid call's message and corrects
/// itself, while an internal failure is reported and kept from the assistant.
pub enum ToolError {
    Invalid(String),
    Internal(laravel::Error),
}

/// An action refuses input it can't take with a 422 and a message meant for whoever sent it.
impl From<laravel::Error> for ToolError {
    fn from(error: laravel::Error) -> Self {
        if error.status() == StatusCode::UNPROCESSABLE_ENTITY {
            Self::Invalid(error.to_string())
        } else {
            Self::Internal(error)
        }
    }
}

impl IntoCallToolResult for ToolError {
    fn into_call_tool_result(self) -> Result<CallToolResponse, ErrorData> {
        let message = match self {
            Self::Invalid(message) => message,
            Self::Internal(error) => {
                tracing::error!(error = ?error, "an MCP tool failed");
                "LiquidSRS could not complete this request. Try again shortly.".to_owned()
            }
        };

        Ok(CallToolResult::error(vec![ContentBlock::text(message)]).into())
    }
}

type ToolResult = Result<CallToolResult, ToolError>;

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::Invalid(message.into())
}

fn output(value: impl serde::Serialize) -> ToolResult {
    let value = serde_json::to_value(value).map_err(|error| ToolError::Internal(error.into()))?;

    Ok(CallToolResult::structured(value))
}

#[derive(Deserialize, JsonSchema)]
struct CreateCards {
    deck: String,
    cards: Vec<NewCard>,
}

#[derive(Deserialize, JsonSchema)]
struct GetDueCards {
    #[serde(default)]
    deck: Option<String>,
    /// How many due reviews the learner wants. Leave it out for all of them.
    #[serde(default)]
    limit: Option<u64>,
    /// How many new cards the learner wants. Leave it out for what's left of their daily allowance.
    #[serde(default)]
    new_cards: Option<u64>,
    /// Only cards for this tutor subskill, from tutor_state.
    #[serde(default)]
    subskill_id: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
struct RecordReviews {
    reviews: Vec<ReviewInput>,
}

#[derive(Deserialize, JsonSchema)]
struct ReviewInput {
    card_id: u64,
    grade: Grade,
    /// Any unique string. A review sent again with the same id is recorded once.
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct SendFeedback {
    /// The learner's own words about what went wrong or what they'd like.
    message: String,
    /// Where it happened, such as the tool or screen. Never the learner's cards or personal details.
    #[serde(default)]
    context: Option<serde_json::Map<String, serde_json::Value>>,
    /// The learner's answer to whether this may go to the LiquidSRS team. Leave it out unless they answered.
    #[serde(default)]
    share_with_liquidsrs: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct SearchCards {
    query: String,
    #[serde(default)]
    deck: Option<String>,
    #[serde(default)]
    limit: Option<u64>,
}

// TODO: used by add_public_deck, see below.
// #[derive(Deserialize, JsonSchema)]
// struct AddPublicDeck {
//     slug: String,
// }

#[derive(Deserialize, JsonSchema)]
struct TutorState {
    #[serde(default)]
    topic: Option<String>,
    #[serde(flatten)]
    progress: Progress,
}

#[tool_router]
impl Server {
    #[tool(
        description = "Make flashcards from material in this conversation and save them to a named deck, creating the deck if needed.",
        annotations(read_only_hint = false, destructive_hint = false, open_world_hint = false)
    )]
    async fn create_cards(&self, Parameters(input): Parameters<CreateCards>) -> ToolResult {
        let name = Name::new(&input.deck).map_err(|error| {
            invalid(match error {
                NameError::Empty => "Name the deck the cards go into.".to_owned(),
                NameError::TooLong => format!("A deck name may be up to {} characters.", Name::LONGEST),
            })
        })?;
        if input.cards.is_empty() || input.cards.len() > MOST_CARDS_PER_CALL {
            return Err(invalid(format!(
                "Send between 1 and {MOST_CARDS_PER_CALL} cards per call."
            )));
        }
        let notes = cards::checked(input.cards).map_err(invalid)?;

        let deck = decks::find_or_create(&self.user, &name).await?;
        let created = cards::create(&deck, notes, CardSource::Mcp).await?;

        output(json!({
            "deck": { "id": deck.id, "name": deck.name },
            "created": created.len(),
            "card_ids": created.iter().map(|card| card.id).collect::<Vec<_>>(),
        }))
    }

    #[tool(
        description = "List the user's decks with how many cards each has and how many are due now.",
        annotations(read_only_hint = true, destructive_hint = false, open_world_hint = false),
        meta = study_app::tool_meta()
    )]
    async fn list_decks(&self) -> ToolResult {
        output(json!({ "decks": study::decks(&self.user).await? }))
    }

    #[tool(
        description = "Get a study round: every card due for review, then new cards up to the learner's daily allowance. Pass `limit` or `new_cards` only when the learner asks for a number.",
        annotations(read_only_hint = true, destructive_hint = false, open_world_hint = false),
        meta = study_app::tool_meta()
    )]
    async fn get_due_cards(&self, Parameters(input): Parameters<GetDueCards>) -> ToolResult {
        let deck = match &input.deck {
            Some(name) => Some(find_deck(&self.user, name).await?),
            None => None,
        };
        let size = study::RoundSize {
            reviews: input.limit.map(|limit| limit.clamp(1, study::MOST_CARDS_PER_ROUND)),
            new_cards: input.new_cards.map(|count| count.min(study::MOST_CARDS_PER_ROUND)),
        };
        let scope = study::Scope {
            deck: deck.as_ref(),
            subskill_id: input.subskill_id,
        };
        let round = study::round(&self.user, scope, size).await?;

        output(json!({
            "cards": round.cards,
            "reviews_due": round.reviews_due,
            "new_cards_left_today": round.new_cards_left_today,
            "more_waiting": round.more_waiting,
            "instructions": "Ask one card at a time and show only `question`. Reveal `answer` after the learner replies, then grade with record_reviews.",
        }))
    }

    #[tool(
        description = "Record how the user did on cards they just reviewed and reschedule them with FSRS. Send only grades the user actually earned.",
        annotations(read_only_hint = false, destructive_hint = false, open_world_hint = false)
    )]
    async fn record_reviews(&self, Parameters(input): Parameters<RecordReviews>) -> ToolResult {
        if input.reviews.is_empty() || input.reviews.len() > MOST_CARDS_PER_CALL {
            return Err(invalid(format!(
                "Send between 1 and {MOST_CARDS_PER_CALL} reviews per call."
            )));
        }

        if input
            .reviews
            .iter()
            .filter_map(|review| review.request_id.as_deref())
            .any(|id| id.trim().chars().count() > LONGEST_REQUEST_ID)
        {
            return Err(invalid(format!(
                "A request_id may be up to {LONGEST_REQUEST_ID} characters."
            )));
        }

        let mut recorded = Vec::new();
        let mut unknown_card_ids = Vec::new();

        for review in input.reviews {
            let request_id = review.request_id.as_deref().map(str::trim).filter(|id| !id.is_empty());

            match reviews::record_once(&self.user, review.card_id, review.grade, CardSource::Mcp, request_id).await? {
                Some(result) => recorded.push(result),
                None => unknown_card_ids.push(review.card_id),
            }
        }

        output(json!({ "recorded": recorded, "unknown_card_ids": unknown_card_ids }))
    }

    #[tool(
        description = "Find the user's existing cards by text, to avoid duplicates before creating cards.",
        annotations(read_only_hint = true, destructive_hint = false, open_world_hint = false)
    )]
    async fn search_cards(&self, Parameters(input): Parameters<SearchCards>) -> ToolResult {
        let text = input.query.trim();

        if text.is_empty() {
            return Err(invalid("Say what to search for."));
        }
        if text.chars().count() > LONGEST_QUERY {
            return Err(invalid(format!("A search may be up to {LONGEST_QUERY} characters.")));
        }

        let mut query = Card::query()
            .filter(Card::user_id.eq(self.user.id))
            .filter(Card::front.contains(text) | Card::back.contains(text))
            .order_by(Card::id.desc())
            .limit(input.limit.unwrap_or(DEFAULT_BATCH).clamp(1, LARGEST_BATCH));

        if let Some(name) = &input.deck {
            query = query.filter(Card::deck_id.eq(find_deck(&self.user, name).await?.id));
        }

        let cards = query.get().await?;

        output(json!({ "cards": cards }))
    }

    // TODO: add_public_deck is off in core: one learner has no one to share decks with. Bring it back
    // pulling decks from the liquidsrs.com library.
    // #[tool(
    //     description = "Copy a pre-built public deck into the user's account.",
    //     annotations(read_only_hint = false, destructive_hint = false, open_world_hint = false)
    // )]
    // async fn add_public_deck(&self, Parameters(input): Parameters<AddPublicDeck>) -> ToolResult {
    //     let Some(public_deck) = PublicDeck::first_where(PublicDeck::slug.eq(input.slug.trim())).await? else {
    //         let available = PublicDeck::query()
    //             .order_by(PublicDeck::slug)
    //             .limit(LARGEST_BATCH)
    //             .pluck(PublicDeck::slug)
    //             .await?;
    //
    //         return Err(invalid(format!(
    //             "There is no public deck `{}`. Available: {}.",
    //             input.slug,
    //             available.join(", ")
    //         )));
    //     };
    //
    //     let deck = public_decks::add_to_account(&self.user, &public_deck).await?;
    //     let cards = deck.cards().count().await?;
    //
    //     output(json!({ "deck": { "id": deck.id, "name": deck.name }, "cards": cards }))
    // }

    #[tool(
        description = "Send the learner's feedback about LiquidSRS, such as a bug or an idea, to whoever runs it. Only send what the learner asked to send. If the result's status is `choose`, nothing was saved yet: ask whether it may go to the LiquidSRS team, mention they can instead open an issue at https://github.com/enigmabyte-hq/LiquidSRS-Core/issues or email hey@liquidsrs.com, then call again with `share_with_liquidsrs`.",
        annotations(read_only_hint = false, destructive_hint = false, open_world_hint = true)
    )]
    async fn send_feedback(&self, Parameters(input): Parameters<SendFeedback>) -> ToolResult {
        output(
            feedback::send(
                &self.user,
                &input.message,
                input.context.map(serde_json::Value::Object),
                input.share_with_liquidsrs,
            )
            .await?,
        )
    }

    #[tool(
        description = "Summarize the user's study: streak, retention, reviews, what is due and which cards are slipping.",
        annotations(read_only_hint = true, destructive_hint = false, open_world_hint = false),
        meta = study_app::tool_meta()
    )]
    async fn study_summary(&self) -> ToolResult {
        output(study::summary(&self.user).await?)
    }

    #[tool(
        description = "Read or update the tutor skill map for a topic. With no arguments it lists every topic with its areas. With only `topic` it returns the saved map: each subskill's level, diagnostic level, history and card stats, the same concepts in other topics, and related topics and concepts to start a diagnostic from. Send `areas` when starting a topic, `subskills` to save levels (with `concept` and `source`), and `cards` to turn misses or newly mastered subskills into flashcards, each with its `subskill` and `level`. Raising a level, or placing one by diagnostic or review, credits that subskill's new or due cards at or below it.",
        annotations(read_only_hint = false, destructive_hint = false, open_world_hint = false),
        meta = study_app::tool_meta()
    )]
    async fn tutor_state(&self, Parameters(input): Parameters<TutorState>) -> ToolResult {
        let Some(topic) = input.topic.as_deref().map(str::trim).filter(|topic| !topic.is_empty()) else {
            let skill_maps = self
                .user
                .skill_maps()
                .order_by(SkillMap::updated_at.desc())
                .get()
                .await?;

            return output(json!({
                "skill_maps": skill_maps,
                "topics": tutor::topics(&self.user).await?,
            }));
        };

        let progress = input.progress;
        let is_read = progress.subskills.is_empty()
            && progress.cards.is_empty()
            && progress.notes.is_none()
            && progress.target_level.is_none()
            && progress.areas.is_none();

        if is_read {
            let skill_map = tutor::find(&self.user, topic).await?;
            let overview = match &skill_map {
                Some(skill_map) => tutor::overview(&self.user, skill_map).await?,
                None => tutor::Overview {
                    subskills: Vec::new(),
                    related: tutor::related(&self.user, &[], None).await?,
                },
            };

            return output(json!({
                "skill_map": skill_map,
                "subskills": overview.subskills,
                "related": overview.related,
            }));
        }
        if progress.cards.len() > MOST_CARDS_PER_CALL || progress.subskills.len() > MOST_CARDS_PER_CALL {
            return Err(invalid(format!(
                "Send at most {MOST_CARDS_PER_CALL} cards and {MOST_CARDS_PER_CALL} subskills."
            )));
        }
        let notes: Vec<_> = progress.cards.iter().map(|card| card.card.clone()).collect();
        cards::check(&notes).map_err(invalid)?;

        let areas = progress.areas.as_deref().unwrap_or_default();
        let too_long_name = |name: &str| name.chars().count() > LONGEST_NAME;
        let too_long = too_long_name(topic)
            || areas.iter().any(|area| too_long_name(area))
            || progress
                .notes
                .as_ref()
                .is_some_and(|notes| notes.chars().count() > cards::LONGEST_TEXT)
            || progress.subskills.iter().any(|subskill| {
                too_long_name(&subskill.name)
                    || subskill.concept.as_deref().is_some_and(too_long_name)
                    || subskill
                        .notes
                        .as_ref()
                        .is_some_and(|notes| notes.chars().count() > cards::LONGEST_TEXT)
            });

        if too_long {
            return Err(invalid(format!(
                "Topics, areas, subskill and concept names may be up to {LONGEST_NAME} characters, and notes up to {} characters.",
                cards::LONGEST_TEXT
            )));
        }
        if areas.len() > tutor::MOST_AREAS {
            return Err(invalid(format!("A topic may be in up to {} areas.", tutor::MOST_AREAS)));
        }
        if progress
            .subskills
            .iter()
            .any(|subskill| subskill.name.trim().is_empty())
        {
            return Err(invalid("Every subskill needs a name."));
        }

        output(tutor::save(&self.user, topic, progress).await?)
    }
}

async fn find_deck(user: &User, name: &str) -> Result<Deck, ToolError> {
    Deck::first_where(Deck::user_id.eq(user.id) & Deck::name.eq(name.trim()))
        .await?
        .ok_or_else(|| {
            invalid(format!(
                "The user has no deck named `{name}`. Call list_decks to see their decks."
            ))
        })
}
