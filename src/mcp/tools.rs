use laravel::context::Context;
use laravel::http::StatusCode;
use laravel::rate_limit::{self, Limit};
use rmcp::handler::server::tool::{IntoCallToolResult, ToolCallContext};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ExtensionCapabilities,
    GetPromptRequestParams, GetPromptResponse, Icon, IconTheme, Implementation, ListPromptsResult, ListResourcesResult,
    PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{prompts, study_app};
use crate::actions::cards::{self, NewCard};
use crate::actions::deck_review::{self, MadeBy};
use crate::actions::origins::{self, Maker};
use crate::actions::reviews::{self, RequestId};
use crate::actions::revisions::{self, Change};
use crate::actions::topic_revisions::{self, TopicChange};
use crate::actions::tutor::{self, OtherTopics, Progress, Related};
use crate::actions::{decks, feedback, study};
use crate::models::{ApiToken, CardSource, Deck, User};
use crate::support::database_scope::{self, Outcome};
use crate::support::limits;
use crate::support::names::{Name, NameError};
use crate::support::scheduling::Grade;

const MOST_CARDS_PER_CALL: usize = 100;
const DEFAULT_BATCH: u64 = 10;
const REVIEW_PAGE: u64 = 50;

const INSTRUCTIONS: &str = "LiquidSRS is the user's spaced-repetition study app: it keeps what they learn \
and brings it back in reviews before they forget it. It applies when the user asks to learn, be taught or be \
tutored in a subject, at any depth, a short overview included, and when they want to review, be quizzed on or \
keep cards. A question asked in passing for an answer they need now is not a request to learn. A subject they \
learn is a topic: a skill map of its subskills, and the cards made from what was covered, saved on those \
subskills. get_topics reads topics and tutor_state saves to them. create_cards saves cards to a deck outside \
any topic, such as a list the user supplies. \
get_due_cards returns the cards due now, and record_reviews reschedules them by the grades the user earned. \
Cards and skill maps record the `model` that made them.";

const MODEL: &str = "The full id of the model making this call, version included, such as claude-haiku-5-5 \
rather than Haiku, so a later review knows what made this.";

const NO_SKILL_MAP: &str = "This topic has no skill map yet.";

const START_NOW: &str = "The learner's request to learn it is their go-ahead to start one.";

const SAME_SUBJECT: &str = "A subject that is one of them under another name, or a part of one, belongs in \
that topic rather than a new one: get_topics with that topic's saved name reads it, and what is missing goes \
in as subskills, or as parts of the subskill it belongs to. A subject of its own starts here, and the \
learner's request to learn it is their go-ahead.";

const HOW_TO_START: &str = "A topic starts with `topic` and `areas`, and subskills that cover all of it, \
foundations included. A subskill's level comes from diagnostic questions, saved with `source: \"diagnostic\"`; \
one no question has covered yet is saved at level 0 without a source. When the learner asked for an overview, \
the overview is their first lesson: its main points are saved with `cards` on the subskills they belong to, \
and the levels wait for a question. Each idea the learner settles later in the session is saved with `cards` \
too.";

const CARRY_OVER: &str = "`related.concepts` holds the general ideas the learner already has from other topics. \
A subskill here that teaches the same idea under another name takes that concept, even when this topic calls \
the idea something else, so what they know carries over. A concept with `tested: false` was never checked, so \
its level says nothing. Knowledge carries over only partly, so a concept they have at level 3 or above is \
something to ask about here, not a level to copy.";

/// What to do about a topic that has no map: first whether it belongs in a topic the learner
/// already has, then how to start it, then what carries over from their other topics.
fn start_of(others: &OtherTopics, related: &Related) -> String {
    let mut steps = vec![NO_SKILL_MAP.to_owned()];

    if others.names.is_empty() {
        steps.push(START_NOW.to_owned());
    } else if others.similar.is_empty() {
        steps.push(format!(
            "`other_topics` names the topics the learner already has. {SAME_SUBJECT}"
        ));
    } else {
        let named: Vec<String> = others.similar.iter().map(|topic| format!("\"{topic}\"")).collect();
        steps.push(format!(
            "The learner already has {}, named much like it, and `other_topics` names the rest. {SAME_SUBJECT}",
            named.join(", ")
        ));
    }
    steps.push(HOW_TO_START.to_owned());
    if !related.concepts.is_empty() {
        steps.push(CARRY_OVER.to_owned());
    }

    steps.join(" ")
}

/// The tools one signed-in learner's assistant may call.
#[derive(Clone)]
pub struct Server {
    user: User,
    token_hash: String,
    application: Context,
}

impl Server {
    /// Must be called while the application is handling a request.
    pub fn new(user: User, token_hash: String) -> laravel::Result<Self> {
        let application = Context::current()
            .ok_or_else(|| laravel::Error::msg("an MCP server is created while handling a request"))?;

        Ok(Self {
            user,
            token_hash,
            application,
        })
    }

    /// What made the call: the model the assistant reported, and the client its token was issued
    /// to when it signed in.
    async fn maker(&self, model: Option<&str>) -> Result<Maker, ToolError> {
        let token = ApiToken::query()
            .filter(
                ApiToken::user_id.eq(self.user.id)
                    & ApiToken::token_hash.eq(self.token_hash.as_str())
                    & ApiToken::oauth_client_id.is_not_null(),
            )
            .first()
            .await?;

        Maker::new(model, token.map(|token| token.name)).map_err(invalid)
    }

    /// Counts a tool call against the learner's calls for this minute. Past their limit it gives
    /// what to tell the assistant instead of running the tool.
    async fn too_many_calls(&self) -> laravel::Result<Option<String>> {
        let Some(most) = limits::of(self.user.id).await?.most_mcp_calls_per_minute else {
            return Ok(None);
        };
        let limit = Limit::per_minute(u32::try_from(most.get()).unwrap_or(u32::MAX));

        Ok(rate_limit::attempt(&format!("mcp-calls:{}", self.user.id), limit)
            .await?
            .err()
            .map(|too_many| wait_message(most.get(), too_many.retry_after().as_secs())))
    }
}

/// What a tool answers past the learner's calls for a minute, for the assistant to act on or pass on.
fn wait_message(most: u64, seconds: u64) -> String {
    let (calls, seconds) = (plural(most, "call"), plural(seconds.max(1), "second"));

    format!(
        "This account can make {calls} to LiquidSRS a minute and has used them. \
         Nothing was changed. Wait {seconds}, then make this call again."
    )
}

fn plural(count: u64, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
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
            .enable_prompts()
            .enable_extensions_with(extensions)
            .build();

        ServerConfig::new(capabilities)
            .with_server_info(
                Implementation::new("liquidsrs", env!("CARGO_PKG_VERSION"))
                    .with_title("LiquidSRS")
                    .with_icons(vec![
                        drop_icon("#0e7490", IconTheme::Light),
                        drop_icon("#5cc8dd", IconTheme::Dark),
                    ]),
            )
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        Ok(ListPromptsResult::with_all_items(prompts::list()))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        Ok(prompts::get(&request.name, request.arguments.as_ref())?.into())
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
        if study_app::is_view(&request.uri) {
            Ok(study_app::contents(&request.uri).into())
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
                match self.too_many_calls().await {
                    Ok(None) => {}
                    Ok(Some(wait)) => return Ok(CallToolResult::error(vec![ContentBlock::text(wait)]).into()),
                    Err(error) => {
                        tracing::error!(error = ?error, "an MCP tool call could not be counted");

                        return Err(ErrorData::internal_error(
                            "LiquidSRS could not complete this request.",
                            None,
                        ));
                    }
                }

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
        Ok(match self {
            Self::Invalid(message) => {
                let mut refused = CallToolResult::error(vec![ContentBlock::text(message)]);
                refused.meta = Some(study_app::refused_meta());

                refused.into()
            }
            Self::Internal(error) => {
                tracing::error!(error = ?error, "an MCP tool failed");
                let message = "LiquidSRS could not complete this request. Try again shortly.";

                CallToolResult::error(vec![ContentBlock::text(message)]).into()
            }
        })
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

const SHOWN_IN_CARD: &str = "Hosts with MCP Apps show this result in the LiquidSRS card: \
     the topic's progress, the next subskill, what a save changed, and the whole skill map.";

/// A result with a skill map, which the study view draws, told so ahead of its JSON.
fn skill_map_output(value: impl serde::Serialize) -> ToolResult {
    let mut result = output(value)?;
    result.content.insert(0, ContentBlock::text(SHOWN_IN_CARD));

    Ok(result)
}

#[derive(Deserialize, JsonSchema)]
struct CreateCards {
    deck: String,
    cards: Vec<NewCard>,
    #[serde(default)]
    #[schemars(description = MODEL)]
    model: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct GetDueCards {
    /// Only this deck's cards, by name. Every deck when left out.
    #[serde(default)]
    deck: Option<String>,
    /// How many due reviews the learner wants. All of them when left out.
    #[serde(default)]
    limit: Option<u64>,
    /// How many new cards the learner wants. What's left of their daily allowance when left out.
    #[serde(default)]
    new_cards: Option<u64>,
    /// Only cards for this tutor subskill, from get_topics.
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
    /// Where it happened, such as the tool or screen. Not the learner's cards or personal details.
    #[serde(default)]
    context: Option<serde_json::Map<String, serde_json::Value>>,
    /// The learner's answer to whether this may go to the LiquidSRS team, once they have answered.
    #[serde(default)]
    share_with_liquidsrs: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct SearchCards {
    query: String,
    /// Only this deck's cards, by name. Every deck when left out.
    #[serde(default)]
    deck: Option<String>,
    #[serde(default)]
    limit: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
struct StudySummary {
    /// Only this deck's cards, by name. Every deck when left out.
    #[serde(default)]
    deck: Option<String>,
    /// The learner's IANA time zone, such as `Europe/Paris`, to count today and the streak in for
    /// this call. The one they chose, or UTC, when left out.
    #[serde(default)]
    time_zone: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ReviewDecks {
    #[serde(default)]
    deck: Option<String>,
    /// Only cards made by this full model id, or `unknown` for cards with no recorded model.
    #[serde(default)]
    model: Option<String>,
    /// The `next_after` of the previous page.
    #[serde(default)]
    after: Option<u64>,
    /// How many cards per page, up to 100. 50 when left out.
    #[serde(default)]
    limit: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
struct ReviseDecks {
    /// Up to 100 changes, made in order. If one can't be made, none are.
    changes: Vec<Change>,
    #[serde(default)]
    #[schemars(description = MODEL)]
    model: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ReviseTopics {
    /// Up to 100 changes, made in order. If one can't be made, none are.
    changes: Vec<TopicChange>,
    /// Return the whole map of each topic the changes touched, instead of only the counts.
    #[serde(default)]
    full: bool,
}

#[derive(serde::Serialize)]
struct RevisedWithMaps {
    #[serde(flatten)]
    revised: topic_revisions::RevisedTopics,
    maps: Vec<serde_json::Value>,
}

#[derive(Deserialize, JsonSchema)]
struct GetTopics {
    /// The topic to read, by name. A list of every topic when left out.
    #[serde(default)]
    topic: Option<String>,
    /// Return each subskill's name, level, parent and prerequisites only.
    #[serde(default)]
    brief: bool,
}

#[derive(Deserialize, JsonSchema)]
struct TutorState {
    #[serde(default)]
    topic: Option<String>,
    #[serde(default)]
    #[schemars(description = MODEL)]
    model: Option<String>,
    /// Return the whole map, as get_topics does, instead of only what changed.
    #[serde(default)]
    full: bool,
    // Assistants set up before get_topics read topics with this tool.
    #[serde(default)]
    #[schemars(skip)]
    brief: bool,
    #[serde(flatten)]
    progress: Progress,
}

#[tool_router]
impl Server {
    #[tool(
        title = "Create flashcards",
        description = "Saves flashcards to a named deck, creating the deck if needed. These cards belong to no topic or subskill: they suit material the user wants kept as it is, such as a list or notes they supply. Cards about a subject the user is learning are saved with tutor_state `cards`, on the subskills of its topic.",
        annotations(
            title = "Create flashcards",
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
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
        let maker = self.maker(input.model.as_deref()).await?;

        let deck = decks::find_or_create(&self.user, &name).await?;
        let created = cards::create_by(&deck, notes, CardSource::Mcp, &maker).await?;

        output(json!({
            "deck": { "id": deck.id, "name": deck.name },
            "created": created.len(),
            "card_ids": created.iter().map(|card| card.id).collect::<Vec<_>>(),
        }))
    }

    #[tool(
        title = "List decks",
        description = "Lists the user's decks with how many cards each has, how many reviews are `due` now and how many cards are `new`, never studied.",
        annotations(
            title = "List decks",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        ),
        meta = study_app::tool_meta()
    )]
    async fn list_decks(&self) -> ToolResult {
        output(json!({ "decks": study::decks(&self.user).await? }))
    }

    #[tool(
        title = "Get due cards",
        description = "Gets a study round: every card due for review, then new cards up to the learner's daily allowance. Each card is a `question` and its `answer`, which the learner sees after they reply. `limit` and `new_cards` are for when the learner asks for a number.",
        annotations(
            title = "Get due cards",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        ),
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
            "instructions": "A card is reviewed one at a time: the learner sees `question`, replies, and then sees `answer`. record_reviews saves the grade they earned.",
        }))
    }

    #[tool(
        title = "Record reviews",
        description = "Records how the user did on cards they just reviewed and reschedules them with FSRS. Each grade is the one the user earned on that card.",
        annotations(
            title = "Record reviews",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        )
    )]
    async fn record_reviews(&self, Parameters(input): Parameters<RecordReviews>) -> ToolResult {
        if input.reviews.is_empty() || input.reviews.len() > MOST_CARDS_PER_CALL {
            return Err(invalid(format!(
                "Send between 1 and {MOST_CARDS_PER_CALL} reviews per call."
            )));
        }

        let mut graded = Vec::new();

        for review in input.reviews {
            let request_id =
                match review.request_id.as_deref().map(str::trim) {
                    None | Some("") => None,
                    Some(id) => Some(RequestId::new(id).ok_or_else(|| {
                        invalid(format!("A request_id may be up to {} characters.", RequestId::LONGEST))
                    })?),
                };

            graded.push((review.card_id, review.grade, request_id));
        }

        let mut recorded = Vec::new();
        let mut unknown_card_ids = Vec::new();

        for (card_id, grade, request_id) in graded {
            match reviews::record_once(&self.user, card_id, grade, CardSource::Mcp, request_id.as_ref()).await? {
                Some(result) => recorded.push(result),
                None => unknown_card_ids.push(card_id),
            }
        }

        output(json!({ "recorded": recorded, "unknown_card_ids": unknown_card_ids }))
    }

    #[tool(
        title = "Search cards",
        description = "Finds the user's existing cards by text, such as to see whether a card already exists before making it.",
        annotations(
            title = "Search cards",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn search_cards(&self, Parameters(input): Parameters<SearchCards>) -> ToolResult {
        let deck = match &input.deck {
            Some(name) => Some(find_deck(&self.user, name).await?),
            None => None,
        };
        let limit = input.limit.unwrap_or(DEFAULT_BATCH);
        let cards = cards::search(&self.user, &input.query, deck.as_ref(), limit).await?;

        output(json!({ "cards": cards }))
    }

    #[tool(
        title = "Review deck quality",
        description = "Reviews the learner's cards, to clean them up or bring them up to date. Returns which Core version and model made the cards of each deck, the upgrade guide for every release since the oldest of them, duplicates, leeches and long cards, and a page of cards with their stamps and history. `model` narrows it to what one model made, such as an older or weaker one, or `unknown`. It changes nothing: revise_decks makes the changes the learner agrees to.",
        annotations(
            title = "Review deck quality",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn review_decks(&self, Parameters(input): Parameters<ReviewDecks>) -> ToolResult {
        let deck = match &input.deck {
            Some(name) => Some(find_deck(&self.user, name).await?),
            None => None,
        };
        let made_by = input.model.as_deref().map(MadeBy::parse);
        let filter = deck_review::Filter {
            deck: deck.as_ref(),
            made_by: made_by.as_ref(),
        };
        let limit = input
            .limit
            .unwrap_or(REVIEW_PAGE)
            .clamp(1, deck_review::MOST_CARDS_PER_PAGE);
        let cards = deck_review::cards(&self.user, filter, input.after.unwrap_or(0), limit).await?;
        let next_after = (cards.len() as u64 == limit)
            .then(|| cards.last().map(|card| card.id))
            .flatten();

        if input.after.is_some() {
            return output(json!({ "cards": cards, "next_after": next_after }));
        }

        let origins = deck_review::origins(&self.user, filter).await?;
        let oldest = deck_review::oldest_version(&origins);

        output(json!({
            "core_version": origins::CORE_VERSION,
            "core_commit": origins::CORE_COMMIT,
            "origins": origins,
            "upgrade_guide": deck_review::upgrade_guide(oldest.as_deref()),
            "findings": deck_review::findings(&self.user, filter).await?,
            "cards": cards,
            "next_after": next_after,
            "instructions": "A card's `made` says what wrote its sides; an empty `model` means none was recorded. Cards made by older or unknown models are the likeliest to need changes, and the upgrade guide says what changed since. Deleting and merging can't be undone, so they wait for the learner's yes.",
        }))
    }

    #[tool(
        title = "Edit decks and cards",
        description = "Change the learner's cards and decks, such as after review_decks: `edit` a card's front, back or both, keeping the side left out, `move` cards to a deck, `delete` cards, `keep` cards that were checked and left as they are, so the next review can skip them, `create_deck`, `rename_deck` (a new name, a description, or both), `merge_decks`, or `delete_deck` with all of its cards. Edited and moved cards keep their schedule and history, which deleting and recreating a card loses. Deleting and merging can't be undone, so they are for changes the learner said yes to.",
        annotations(
            title = "Edit decks and cards",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn revise_decks(&self, Parameters(input): Parameters<ReviseDecks>) -> ToolResult {
        revisions::check(&input.changes).map_err(invalid)?;
        let maker = self.maker(input.model.as_deref()).await?;

        output(revisions::apply(&self.user, input.changes, &maker).await?)
    }

    #[tool(
        title = "Edit topics and subskills",
        description = "Rearranges the learner's tutoring topics and subskills without changing a level: `rename_topic`, `delete_topic`, `rename_subskill`, `delete_subskill`, which also deletes its parts, `edit_subskill`, which replaces a subskill's notes, its `concepts`, or what it `requires` first in its topic or, with `requires_elsewhere`, in other topics, and `move`, which puts a subskill with its parts, or a whole topic, at any place in any topic, keeping its levels, history, answers and prerequisites. Moved subskills' cards go to the deck of the topic they join, and a topic moved whole has its deck emptied into that one. `carried_notes` in the result are a moved topic's notes, now on the subskill of its name, written about the topic as it stood. Deleting removes the subskills' levels and history; their cards stay in their decks, and delete_deck in revise_decks removes those. A renamed topic or subskill keeps everything it had. The result counts what changed and names the topics touched, and `full: true` adds each of those topics' whole map. Deleting can't be undone, so it is for changes the learner said yes to. tutor_state adds subskills and changes their levels and parents.",
        annotations(
            title = "Edit topics and subskills",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn revise_topics(&self, Parameters(input): Parameters<ReviseTopics>) -> ToolResult {
        topic_revisions::check(&input.changes).map_err(invalid)?;

        let revised = topic_revisions::apply(&self.user, input.changes).await?;

        if !input.full {
            return output(revised);
        }

        let mut maps = Vec::new();
        for topic in &revised.topics {
            if let Some(skill_map) = tutor::find(&self.user, topic).await? {
                let overview = tutor::overview(&self.user, &skill_map).await?;

                maps.push(json!({ "skill_map": skill_map, "subskills": overview.subskills, "next": overview.next }));
            }
        }
        output(RevisedWithMaps { revised, maps })
    }

    // TODO: bring back add_public_deck, pulling decks from the liquidsrs.com library. One learner
    // has no one to share decks with.

    #[tool(
        title = "Send feedback",
        description = "Sends feedback about LiquidSRS that the learner asked to send, such as a bug or an idea, to whoever runs it. A result with status `choose` means nothing was saved yet, because the learner hasn't said whether it may go to the LiquidSRS team; their answer goes in `share_with_liquidsrs`. They can instead open an issue at https://github.com/enigmabyte-hq/LiquidSRS-Core/issues or email hey@liquidsrs.com.",
        annotations(
            title = "Send feedback",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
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
        title = "Show study summary",
        description = "Summarizes the user's study, in all decks or one: the current and longest streak of days with a review and whether today is done, retention, reviews, how many reviews are due and how many cards are new, and which cards are slipping. Days are counted in `time_zone`.",
        annotations(
            title = "Show study summary",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        ),
        meta = study_app::tool_meta()
    )]
    async fn study_summary(&self, Parameters(input): Parameters<StudySummary>) -> ToolResult {
        let deck = match &input.deck {
            Some(name) => Some(find_deck(&self.user, name).await?),
            None => None,
        };

        match &input.time_zone {
            Some(time_zone) => output(study::summary_in(&self.user, deck.as_ref(), time_zone).await?),
            None => output(study::summary(&self.user, deck.as_ref()).await?),
        }
    }

    #[tool(
        title = "Read learning topics",
        description = "Reads the subjects the learner is learning, each kept as a topic: a skill map of subskills with levels 0-5, such as to pick one up where they left off or to see what they already know before a new subject. With no arguments it lists every topic with its areas. With a `topic` it returns the saved map: each subskill's level, diagnostic level, history and card stats, the same concepts in other topics, and related topics and concepts to start a diagnostic from; with `brief: true` it returns each subskill's name, level, parent and prerequisites only. For a topic with no map yet it returns the learner's other topics and a `next_step`: a subject that is one of them under another name, or a part of one, belongs in that topic. Hosts with MCP Apps show the map in a card beside the result, with `overall_progress`, each subskill's level and `next_subskill`. `keep_answers` in the result is the learner's choice about keeping what they answer, and `ask` means they haven't chosen. It changes nothing.",
        annotations(
            title = "Read learning topics",
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        ),
        meta = study_app::tool_meta()
    )]
    async fn get_topics(&self, Parameters(input): Parameters<GetTopics>) -> ToolResult {
        match named(input.topic.as_deref()) {
            Some(topic) => self.saved_topic(topic, input.brief).await,
            None => self.topics().await,
        }
    }

    #[tool(
        title = "Save tutoring progress",
        description = "Saves a subject the learner is learning as a topic: its skill map of subskills with levels 0-5, how each level was found and its history, and the cards made while learning it, saved to the topic's deck on its subskills. A request to learn or be taught a subject, a short overview included, is the learner's go-ahead to keep it here. Hosts with MCP Apps show the map in a card beside the result, with `overall_progress`, each subskill's level and `next_subskill`. `areas` is sent when starting a topic, `subskills` saves levels (a subskill the map doesn't have yet is sent with `new: true`, and any other name the map doesn't have is refused; with `concept`, or `concepts` for a subskill that builds on several general ideas, and `source`), `parent` makes a subskill a part of another (up to 4 levels; a subskill with parts has the average level of its parts, rounded down, and is below 4 until every part is there), `requires` names subskills of the topic to learn first, and `requires_elsewhere` names subskills of other topics. `cards` saves flashcards on the topic's subskills, each with its `subskill` and `level`: the main points of an overview the learner asked for, each idea they settled in the session (a miss they resolved, or new material they then answered right), and each newly mastered subskill. Raising a level, or placing one by diagnostic or review, credits that subskill's new or due cards at or below it. `keep_answers` in the result is the learner's choice about keeping what they answer: `ask` means they haven't chosen, and their choice goes in `keep_answers`; `on` means each subskill's new `answers` (question, the learner's answer, and `right`, `partly` or `wrong`) are kept with its level and read back per subskill; `off` means none are kept. Sending `keep_answers: false` also removes the answers kept so far. A save returns what it changed, how far the topic is and the next subskill, and with `full: true` the whole map. With nothing to save, it returns the topic as it is. Every save records `model`, the full id of the model making it.",
        annotations(
            title = "Save tutoring progress",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        ),
        meta = study_app::tool_meta()
    )]
    async fn tutor_state(&self, Parameters(input): Parameters<TutorState>) -> ToolResult {
        let Some(topic) = named(input.topic.as_deref()) else {
            return self.topics().await;
        };

        let progress = input.progress;
        let is_read = progress.subskills.is_empty()
            && progress.cards.is_empty()
            && progress.notes.is_none()
            && progress.target_level.is_none()
            && progress.areas.is_none()
            && progress.keep_answers.is_none();

        if is_read {
            return self.saved_topic(topic, input.brief).await;
        }
        if progress.cards.len() > MOST_CARDS_PER_CALL || progress.subskills.len() > MOST_CARDS_PER_CALL {
            return Err(invalid(format!(
                "Send at most {MOST_CARDS_PER_CALL} cards and {MOST_CARDS_PER_CALL} subskills."
            )));
        }
        let maker = self.maker(input.model.as_deref()).await?;
        let progress = tutor::checked(topic, progress).map_err(invalid)?.made_by(maker);

        let saved = tutor::save(&self.user, progress).await?;

        if input.full {
            skill_map_output(saved)
        } else {
            skill_map_output(saved.brief())
        }
    }
}

impl Server {
    async fn topics(&self) -> ToolResult {
        output(json!({
            "skill_maps": tutor::latest(&self.user).await?,
            "topics": tutor::topics(&self.user).await?,
        }))
    }

    async fn saved_topic(&self, topic: &str, brief: bool) -> ToolResult {
        let Some(skill_map) = tutor::find(&self.user, topic).await? else {
            let related = tutor::related(&self.user, &[], None).await?;
            let others = tutor::other_topics(&self.user, topic).await?;

            return output(json!({
                "topic": topic,
                "skill_map": null,
                "subskills": [],
                "next_step": start_of(&others, &related),
                "similar_topics": others.similar,
                "other_topics": others.names,
                "related": related,
                "keep_answers": tutor::answer_keeping(&self.user).await?,
            }));
        };
        let overview = tutor::overview(&self.user, &skill_map).await?;

        if brief {
            return skill_map_output(json!({
                "skill_map": tutor::TopicBrief::of(&skill_map),
                "subskills": overview.subskills.iter().map(tutor::SubskillView::outline).collect::<Vec<_>>(),
                "next": overview.next,
                "next_subskill": overview.next_subskill,
                "overall_progress": overview.overall_progress,
                "keep_answers": overview.keep_answers,
            }));
        }

        skill_map_output(json!({
            "skill_map": skill_map,
            "subskills": overview.subskills,
            "related": overview.related,
            "next": overview.next,
            "next_subskill": overview.next_subskill,
            "overall_progress": overview.overall_progress,
            "keep_answers": overview.keep_answers,
        }))
    }
}

fn named(topic: Option<&str>) -> Option<&str> {
    topic.map(str::trim).filter(|topic| !topic.is_empty())
}

async fn find_deck(user: &User, name: &str) -> Result<Deck, ToolError> {
    let deck = match Name::new(name) {
        Ok(name) => decks::find(user, &name).await?,
        Err(_) => None,
    };

    deck.ok_or_else(|| {
        invalid(format!(
            "The user has no deck named `{name}`. Call list_decks to see their decks."
        ))
    })
}

fn drop_icon(fill: &str, theme: IconTheme) -> Icon {
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'>\
         <path fill='{fill}' d='M12 1.2c4 4.7 7.3 8.7 7.3 12.8a7.3 7.3 0 0 1-14.6 0c0-4.1 3.3-8.1 7.3-12.8Z'/>\
         <path fill='none' stroke='#fff' stroke-width='1.8' stroke-linecap='round' d='M8.6 14.6a3.4 3.4 0 0 0 3.4 3.4'/>\
         </svg>"
    );
    let encoded: String = svg
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'/' | b':' | b'=' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect();
    Icon::new(format!("data:image/svg+xml,{encoded}"))
        .with_mime_type("image/svg+xml")
        .with_sizes(vec!["any".to_owned()])
        .with_theme(theme)
}
