//! The skills, served as MCP prompts, so a client that shows prompts offers them as commands and
//! always gets the version this server runs.

use rmcp::ErrorData;
use rmcp::model::{GetPromptResult, JsonObject, Prompt, PromptArgument, PromptMessage, Role};

pub(crate) const TUTOR_SKILL: &str = include_str!("../../skills/liquidsrs-tutor/SKILL.md");
pub(crate) const DECK_REVIEW_SKILL: &str = include_str!("../../skills/liquidsrs-deck-review/SKILL.md");

struct Skill {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    text: &'static str,
    argument: &'static str,
    argument_description: &'static str,
}

const SKILLS: [Skill; 2] = [
    Skill {
        name: "liquidsrs-tutor",
        title: "Tutor me",
        description: "Socratic tutoring to mastery that saves its skill map in LiquidSRS and turns what the learner learns into flashcards.",
        text: TUTOR_SKILL,
        argument: "topic",
        argument_description: "What to learn.",
    },
    Skill {
        name: "liquidsrs-deck-review",
        title: "Review my decks",
        description: "Review and clean up the learner's decks, and bring cards made by older models up to date.",
        text: DECK_REVIEW_SKILL,
        argument: "focus",
        argument_description: "A deck, or the model whose cards to review first.",
    },
];

pub(crate) fn list() -> Vec<Prompt> {
    SKILLS
        .iter()
        .map(|skill| {
            let mut prompt = Prompt::new(
                skill.name,
                Some(skill.description),
                Some(vec![
                    PromptArgument::new(skill.argument).with_description(skill.argument_description),
                ]),
            );
            prompt.title = Some(skill.title.to_owned());
            prompt
        })
        .collect()
}

pub(crate) fn get(name: &str, arguments: Option<&JsonObject>) -> Result<GetPromptResult, ErrorData> {
    let skill = SKILLS
        .iter()
        .find(|skill| skill.name == name)
        .ok_or_else(|| ErrorData::invalid_params(format!("There is no prompt `{name}`."), None))?;
    let given = arguments
        .and_then(|arguments| arguments.get(skill.argument))
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let mut text = without_front_matter(skill.text).to_owned();
    if let Some(value) = given {
        text.push_str(&format!("\n\n---\n\n{}: {value}", skill.argument));
    }

    let mut result = GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)]);
    result.description = Some(skill.description.to_owned());

    Ok(result)
}

fn without_front_matter(text: &str) -> &str {
    text.strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map_or(text, |(_, body)| body.trim_start())
}
