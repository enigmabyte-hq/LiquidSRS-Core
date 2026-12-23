use laravel::auth::{Auth, UserProvider};
use laravel::prelude::*;
use laravel::view::Html;
use sha2::{Digest, Sha256};

use crate::actions::login_codes;
use crate::actions::oauth::{self, AuthorizationParams, AuthorizationRequest, Rejection};
use crate::actions::tutor::{self, AnswerKeeping};
use crate::models::User;
use crate::support::{accounts, database_scope};

#[laravel::query]
pub struct AuthorizeQuery {
    pub response_type: Option<String>,
    pub client_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
    pub state: Option<String>,
    pub resource: Option<String>,
    pub scope: Option<String>,
}

#[laravel::input]
pub struct Approval {
    pub response_type: Option<String>,
    pub client_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
    pub state: Option<String>,
    pub resource: Option<String>,
    pub scope: Option<String>,
    pub email: Option<String>,
    pub code: Option<String>,
    pub decision: Option<String>,
    /// `yes` or `no`, from the approval page of a learner who hasn't chosen yet.
    pub keep_answers: Option<String>,
}

/// The approval page an assistant sends the learner to. A learner already signed in to an app
/// built on the core approves as themselves; anyone else signs in with a terminal code.
pub async fn create(Query(query): Query<AuthorizeQuery>, auth: Auth<User>) -> laravel::Result<Response> {
    let params = AuthorizationParams {
        response_type: query.response_type,
        client_id: query.client_id,
        redirect_uri: query.redirect_uri,
        code_challenge: query.code_challenge,
        code_challenge_method: query.code_challenge_method,
        state: query.state,
        resource: query.resource,
        scope: query.scope,
    };

    Ok(match oauth::authorization_request(&params).await? {
        Ok(request) => match auth.user().await? {
            Some(user) => {
                database_scope::act_as(&user).await?;

                approval_page(&request, &params, &user, tutor::answer_keeping(&user).await?)?
            }
            None => page(&request, &params, None, ""),
        },
        // Nobody has pressed anything yet, so the way back to the assistant is a link to follow.
        Err(Rejection::Redirected(to)) => way_back(&to),
        Err(rejection) => rejected(rejection),
    })
}

/// The learner approves or says no, signing in with a code from the server's terminal unless
/// they are signed in already.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let input: Approval = request.parse()?;
    let signed_in: Option<User> = request.user().await?;
    let params = AuthorizationParams {
        response_type: input.response_type,
        client_id: input.client_id,
        redirect_uri: input.redirect_uri,
        code_challenge: input.code_challenge,
        code_challenge_method: input.code_challenge_method,
        state: input.state,
        resource: input.resource,
        scope: input.scope,
    };
    let authorization = match oauth::authorization_request(&params).await? {
        Ok(authorization) => authorization,
        Err(rejection) => return Ok(rejected(rejection)),
    };

    if input.decision.as_deref() != Some("approve") {
        return Ok(Redirect::to(oauth::deny(&authorization)).into_response());
    }

    if let Some(user) = signed_in {
        database_scope::act_as(&user).await?;
        choose_about_answers(&user, input.keep_answers.as_deref()).await?;

        return Ok(Redirect::to(oauth::approve(&user, &authorization).await?).into_response());
    }

    let email = input.email.unwrap_or_default().trim().to_lowercase();
    let code = input.code.unwrap_or_default();
    let user = accounts::Users.find_for_login(&email).await?;
    let signed_in = match &user {
        Some(user) => {
            database_scope::act_as(user).await?;
            login_codes::redeem(user, &code).await?
        }
        None => false,
    };

    match user.filter(|_| signed_in) {
        Some(user) => Ok(Redirect::to(oauth::approve(&user, &authorization).await?).into_response()),
        // Answered as a page rather than an error, so that the wrong try is counted.
        None => Ok(page(
            &authorization,
            &params,
            Some("That email address and code don't match. Run login:code again for a new code."),
            &email,
        )),
    }
}

/// Saves what the approval page asked about keeping answers. The page asks only a learner who
/// hasn't chosen, so a choice already made stays as it is.
async fn choose_about_answers(user: &User, sent: Option<&str>) -> laravel::Result<()> {
    let keep = match sent {
        Some("yes") => true,
        Some("no") => false,
        _ => return Ok(()),
    };

    if tutor::answer_keeping(user).await? == AnswerKeeping::Ask {
        tutor::choose_answer_keeping(user, keep).await?;
    }

    Ok(())
}

fn rejected(rejection: Rejection) -> Response {
    match rejection {
        Rejection::Redirected(to) => Redirect::to(to).into_response(),
        Rejection::Shown(message) => {
            let body = format!("<h1>Can't connect this assistant</h1><p>{}</p>", escape(&message));

            document("Can't connect", &body, None).with_status(StatusCode::BAD_REQUEST)
        }
    }
}

/// A page that says the assistant's request can't be used, with a link that takes the answer back
/// to it.
fn way_back(to: &str) -> Response {
    let rest = to.split_once("://").map_or(to, |(_, rest)| rest);
    let host = rest.split(['/', '?']).next().unwrap_or(rest);
    let body = format!(
        r#"<h1>Can't connect this assistant</h1><p>The assistant asked for something this server doesn't do.</p><p><a href="{to}">Go back to {host}</a></p>"#,
        to = escape(to),
        host = escape(host),
    );

    document("Can't connect", &body, None).with_status(StatusCode::BAD_REQUEST)
}

/// Asked of a learner who hasn't chosen. Neither is picked for them, and connecting without
/// picking leaves the question for their tutor to ask.
const ANSWERS_CHOICE: &str = r#"
<fieldset><legend>Keep what you answer?</legend>
<p class="hint">When an assistant tutors you, your answers can be saved with each subskill, so you can see what you got right and wrong, and your skill map can be rearranged later without testing you again. They stay with your account on this server and are used only for your own skill map. You can change this at any time.</p>
<label class="choice"><input type="radio" name="keep_answers" value="yes"> Keep my answers</label>
<label class="choice"><input type="radio" name="keep_answers" value="no"> Don't keep them</label>
</fieldset>"#;

/// The study card's paper and ink, light or dark as the system is.
const STYLE: &str = ":root{color-scheme:light dark;--paper:#f7f6f2;--surface:#fff;--ink:#1c1917;--soft:#57534e;--line:#e2dfd8;--error:#b42318}\
@media (prefers-color-scheme:dark){:root{--paper:#171614;--surface:#23211f;--ink:#f5f4ef;--soft:#cfccc2;--line:#3a3835;--error:#f2827a}}\
body{font:16px/1.5 'Instrument Sans',system-ui,sans-serif;margin:0;padding:3rem 1rem;background:var(--paper);color:var(--ink)}\
main{max-width:26rem;margin:0 auto;padding:1.5rem;background:var(--surface);border:2px solid var(--ink);border-radius:1rem;box-shadow:4px 4px 0 var(--ink);overflow-wrap:break-word}\
h1{font:400 2.25rem/1.1 'Instrument Serif',Georgia,serif;margin:0 0 1rem}p{margin:0 0 1rem}a{color:inherit}main>:last-child{margin-bottom:0}\
label{display:block;margin-top:1rem;font-weight:600}\
input{display:block;width:100%;box-sizing:border-box;padding:.5rem .75rem;margin-top:.25rem;background:var(--surface);color:var(--ink);border:2px solid var(--ink);border-radius:.75rem;font:inherit}\
.actions{display:flex;flex-wrap:wrap;gap:.75rem;margin-top:1.5rem}\
button{min-height:2.75rem;padding:.5rem 1.25rem;border:2px solid var(--ink);border-radius:99px;box-shadow:3px 3px 0 var(--ink);background:var(--surface);color:var(--ink);font:inherit;font-weight:600;cursor:pointer}\
button:active{transform:translate(3px,3px);box-shadow:none}button[value=approve]{background:#fde047;color:#1c1917}\
:focus-visible{outline:2px solid #0e7490;outline-offset:2px}\
fieldset{min-width:0;margin:1.5rem 0 0;padding:.75rem 1rem 1rem;border:2px solid var(--line);border-radius:.75rem}legend{font-weight:600;padding:0 .25rem}\
.choice{font-weight:400;margin-top:.5rem;cursor:pointer}.choice input{display:inline;width:auto;margin:0 .5rem 0 0;accent-color:var(--ink)}\
.error{color:var(--error)}.hint{margin:.5rem 0 0;color:var(--soft);font-size:.875rem}fieldset .hint{margin:0}code{padding:.1rem .3rem;background:var(--line);border-radius:.25rem}";

fn approval_page(
    request: &AuthorizationRequest,
    params: &AuthorizationParams,
    user: &User,
    keeping: AnswerKeeping,
) -> laravel::Result<Response> {
    let answers = if keeping == AnswerKeeping::Ask {
        ANSWERS_CHOICE
    } else {
        ""
    };
    let body = format!(
        r#"<h1>Connect {name}?</h1>
<p><strong>{name}</strong> wants to make and review cards in your LiquidSRS account, <strong>{email}</strong>. You'll go back to <strong>{host}</strong>.</p>
<form method="post" action="/oauth/authorize"><input type="hidden" name="_token" value="{token}">{hidden}{answers}
<div class="actions"><button type="submit" name="decision" value="approve">Connect</button><button type="submit" name="decision" value="deny">Cancel</button></div>
</form>"#,
        name = escape(&request.client.name),
        email = escape(&user.email),
        host = escape(request.redirect_host()),
        token = escape(&laravel::session::csrf_token()?),
        hidden = hidden_fields(params),
    );

    Ok(document(
        "Connect an assistant",
        &body,
        Some(&request.redirect_origin()),
    ))
}

fn page(request: &AuthorizationRequest, params: &AuthorizationParams, error: Option<&str>, email: &str) -> Response {
    let hidden = hidden_fields(params);
    let error = error.map_or_else(String::new, |error| {
        format!(r#"<p class="error" role="alert">{}</p>"#, escape(error))
    });
    let body = format!(
        r#"<h1>Connect {name}?</h1>
<p><strong>{name}</strong> wants to make and review cards in your LiquidSRS account. You'll go back to <strong>{host}</strong>.</p>
{error}<form method="post" action="/oauth/authorize">{hidden}
<label for="email">Email address</label><input id="email" name="email" type="email" autocomplete="email" required value="{email}">
<label for="code">Sign-in code</label><input id="code" name="code" autocomplete="one-time-code" required>
<p class="hint">Run <code>login:code {hint_email}</code> on the server for a code.</p>
<div class="actions"><button type="submit" name="decision" value="approve">Connect</button><button type="submit" name="decision" value="deny" formnovalidate>Cancel</button></div>
</form>"#,
        name = escape(&request.client.name),
        host = escape(request.redirect_host()),
        email = escape(email),
        hint_email = if email.is_empty() {
            "you@example.com".to_owned()
        } else {
            escape(email)
        },
    );

    document("Connect an assistant", &body, Some(&request.redirect_origin()))
}

fn hidden_fields(params: &AuthorizationParams) -> String {
    [
        ("response_type", params.response_type.as_deref()),
        ("client_id", params.client_id.as_deref()),
        ("redirect_uri", params.redirect_uri.as_deref()),
        ("code_challenge", params.code_challenge.as_deref()),
        ("code_challenge_method", params.code_challenge_method.as_deref()),
        ("state", params.state.as_deref()),
        ("resource", params.resource.as_deref()),
        ("scope", params.scope.as_deref()),
    ]
    .into_iter()
    .filter_map(|(name, value)| {
        value.map(|value| format!(r#"<input type="hidden" name="{name}" value="{}">"#, escape(value)))
    })
    .collect()
}

/// A page under its own policy: its one style block, and forms that post here and go on to the
/// assistant. A browser checks every redirect after the form, and an assistant's callback may
/// forward to another of its sites, as ChatGPT's does, so any HTTPS address is allowed. The
/// `email_off` markers keep a proxy such as Cloudflare from swapping the learner's address for a
/// script this policy blocks.
fn document(title: &str, body: &str, redirect_origin: Option<&str>) -> Response {
    let style_hash = oauth::base64_standard(&Sha256::digest(STYLE));
    let form_action = match redirect_origin {
        Some(origin) => format!("'self' https: {origin}"),
        None => "'none'".to_owned(),
    };
    let policy = format!(
        "default-src 'none'; style-src 'sha256-{style_hash}'; form-action {form_action}; frame-ancestors 'none'; base-uri 'none'"
    );
    let html = format!(
        r#"<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta name="referrer" content="no-referrer"><title>{title} · LiquidSRS</title><style>{STYLE}</style></head><body><!--email_off--><main>{body}</main><!--/email_off--></body></html>"#,
        title = escape(title),
    );

    Html::raw(html)
        .into_response()
        .with_header("content-security-policy", policy)
        .with_header("cache-control", "no-store")
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());

    for letter in text.chars() {
        match letter {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(letter),
        }
    }

    escaped
}
