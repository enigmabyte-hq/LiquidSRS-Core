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

const INSTRUCTIONS: &str = "LiquidSRS is the user's spaced-repetition study app. Use create_cards to save \
what they are learning, get_due_cards to quiz them one card at a time (show the question, wait for their \
answer, then reveal), and record_reviews with only the grades they actually earned. Check search_cards \
before creating cards to avoid duplicates. Use tutor_state to resume or save a tutoring session, and when a \
topic has no skill map yet, start one right away without asking, unless it belongs in a topic they already \
have. When you save cards or a skill map, send your full model id, version included, as `model`.";

const MODEL: &str = "Your own full model id, version included, such as claude-haiku-5-5 rather than Haiku, so a \
later review knows what made this.";

const NO_SKILL_MAP: &str = "This topic has no skill map yet.";

const START_NOW: &str = "Start it now, without asking the learner first: asking to be tutored is their go-ahead.";

const SAME_SUBJECT: &str = "If this is one of them under another name, or a part of one, don't start a new \
topic: call tutor_state with that topic's saved name and work there, adding what is missing as subskills, or \
as parts of the subskill it belongs to. If it is a subject of its own, start it now, without asking the \
learner first: asking to be tutored is their go-ahead.";

const HOW_TO_START: &str = "Call tutor_state with `topic` and `areas`, split the topic into subskills that \
cover all of it, foundations included, and ask a few diagnostic questions one at a time. Then save the level \
of each subskill the questions covered with `source: \"diagnostic\"`, and the others at level 0 without a \
source. Don't tell the learner the map was missing; tell them you are setting it up. As you teach, save each \
idea the learner settles as a card with `cards`, without waiting to be asked.";

const CARRY_OVER: &str = "`related.concepts` holds the general ideas the learner already has from other topics. \
Where a subskill here teaches the same idea under another name, give it that concept, even when this topic \
calls the idea something else, so what they know carries over. A concept with `tested: false` was never \
checked, so its level says nothing. Before teaching a subskill whose concept they have at level 3 or \
above, ask about it first: knowledge carries over only partly.";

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
    #[serde(default)]
    #[schemars(description = MODEL)]
    model: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct GetDueCards {
    /// Only this deck's cards, by name. Leave it out for every deck.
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
    /// Only this deck's cards, by name. Leave it out for every deck.
    #[serde(default)]
    deck: Option<String>,
    #[serde(default)]
    limit: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
struct StudySummary {
    /// Only this deck's cards, by name. Leave it out for every deck.
    #[serde(default)]
    deck: Option<String>,
    /// The learner's IANA time zone, such as `Europe/Paris`, to count today and the streak in for
    /// this call. Leave it out for the one they chose, or UTC.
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
struct TutorState {
    #[serde(default)]
    topic: Option<String>,
    #[serde(default)]
    #[schemars(description = MODEL)]
    model: Option<String>,
    /// With a save, return the whole map as a read does, instead of only what changed.
    #[serde(default)]
    full: bool,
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
        description = "List the user's decks with how many cards each has, how many reviews are `due` now and how many cards are `new`, never studied.",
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
        description = "Find the user's existing cards by text, to avoid duplicates before creating cards.",
        annotations(read_only_hint = true, destructive_hint = false, open_world_hint = false)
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
        description = "Review the learner's cards to clean them up or bring them up to date. Returns which Core version and model made the cards of each deck, the upgrade guide for every release since the oldest of them, duplicates, leeches and long cards, and a page of cards with their stamps and history. Pass `model` to look only at what one model made, such as an older or weaker one, or `unknown`. Show the learner what you would change and why before changing anything.",
        annotations(read_only_hint = true, destructive_hint = false, open_world_hint = false)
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
            "instructions": "A card's `made` says what wrote its sides; an empty `model` means none was recorded. Review cards made by older or unknown models first. Follow the upgrade guide, group what you would change, and ask the learner before deleting or merging anything.",
        }))
    }

    #[tool(
        description = "Change the learner's cards and decks, such as after review_decks: `edit` a card's front, back or both, keeping the side left out, `move` cards to a deck, `delete` cards, `keep` cards you checked and left as they are, `create_deck`, `rename_deck` (a new name, a description, or both), `merge_decks`, or `delete_deck` with all of its cards. Edited and moved cards keep their schedule and history, so prefer editing a card to deleting and recreating it. Show the learner the plan first, and only delete or merge with their yes. Send `keep` for cards you reviewed and left alone, so the next review can skip them.",
        annotations(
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
        description = "Rearrange the learner's tutoring topics and subskills without changing a level: `rename_topic`, `delete_topic`, `rename_subskill`, `delete_subskill`, which also deletes its parts, `edit_subskill`, which replaces a subskill's notes, its `concepts`, or what it `requires` first in its topic or, with `requires_elsewhere`, in other topics, and `move`, which puts a subskill with its parts, or a whole topic, at any place in any topic, keeping its levels, history, answers and prerequisites. Moved subskills' cards go to the deck of the topic they join, and a topic moved whole has its deck emptied into that one. `carried_notes` in the result are a moved topic's notes, now on the subskill of its name. Deleting removes the subskills' levels and history; their cards stay in their decks, and delete_deck in revise_decks removes those. A renamed topic or subskill keeps everything it had. The result counts what changed and names the topics touched; `full: true` adds each of those topics' whole map. Show the learner the plan first, and only delete with their yes. Use tutor_state to add subskills or change their levels.",
        annotations(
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
        description = "Summarize the user's study, in all decks or one: the current and longest streak of days with a review and whether today is done, retention, reviews, how many reviews are due and how many cards are new, and which cards are slipping. Days are counted in `time_zone`.",
        annotations(read_only_hint = true, destructive_hint = false, open_world_hint = false),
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
        description = "Read or update the tutor skill map for a topic. With no arguments it lists every topic with its areas. With only `topic` it returns the saved map: each subskill's level, diagnostic level, history and card stats, the same concepts in other topics, and related topics and concepts to start a diagnostic from. When the topic has no map yet, the result names the learner's other topics: if the request is one of them under another name, or a part of one, work in that topic, and otherwise start one right away without asking the learner: their asking to be tutored is the go-ahead. Send `areas` when starting a topic, `subskills` to save levels (with `concept`, or `concepts` when it builds on several general ideas, and `source`), `parent` to make a subskill a part of another (up to 4 levels; a subskill with parts has the average level of its parts, rounded down, and is below 4 until every part is there), `requires` for subskills of the topic to learn first and `requires_elsewhere` for subskills of other topics, and `cards` to save each idea the learner settled in the session (a miss they resolved, or new material they then answered right) and each newly mastered subskill as flashcards, without waiting to be asked, each with its `subskill` and `level`. Raising a level, or placing one by diagnostic or review, credits that subskill's new or due cards at or below it. `keep_answers` in the result is the learner's choice about keeping what they answer: when it is `ask`, ask them once and send their choice as `keep_answers`; when it is `on`, send each subskill's new `answers` (question, the learner's answer, and `right`, `partly` or `wrong`) with its level, and read them back per subskill; when it is `off`, send none. Sending `keep_answers: false` also removes the answers kept so far. A save answers with what it changed, where the topic stands and what comes next; send `full: true` to get the whole map back as a read gives it. With every save, send your full model id, version included, as `model`.",
        annotations(read_only_hint = false, destructive_hint = false, open_world_hint = false),
        meta = study_app::tool_meta()
    )]
    async fn tutor_state(&self, Parameters(input): Parameters<TutorState>) -> ToolResult {
        let Some(topic) = input.topic.as_deref().map(str::trim).filter(|topic| !topic.is_empty()) else {
            let skill_maps = tutor::latest(&self.user).await?;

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
            && progress.areas.is_none()
            && progress.keep_answers.is_none();

        if is_read {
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

            return output(json!({
                "skill_map": skill_map,
                "subskills": overview.subskills,
                "related": overview.related,
                "next": overview.next,
                "keep_answers": overview.keep_answers,
            }));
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
            output(saved)
        } else {
            output(saved.brief())
        }
    }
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
