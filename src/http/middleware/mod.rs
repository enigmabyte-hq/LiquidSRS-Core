use laravel::http::{Next, middleware};
use laravel::prelude::*;

use crate::http::bearer;
use crate::models::User;
use crate::support::database_scope::{self, Outcome};

/// Runs the request in one transaction as the restricted database role. What a request wrote is
/// kept unless it answers with an error.
#[middleware]
pub async fn restrict_database_access(request: Request, next: Next) -> laravel::Result<Response> {
    database_scope::deciding(None, async || {
        database_scope::report_login_once().await;

        let response = next.run(request).await;
        let status = response.status();

        Ok(if status.is_client_error() || status.is_server_error() {
            Outcome::Discard(response)
        } else {
            Outcome::Keep(response)
        })
    })
    .await
}

/// The learner whose own token a request to the archive carries, put on the request for its handler.
#[derive(Clone)]
pub struct SyncingLearner(pub User);

/// Lets a request through only with a token the learner made themselves, and has the rest of it
/// act as that learner. It runs before the body is read, so a request without one is answered
/// before what it sends is taken in.
#[middleware]
pub async fn require_learners_own_token(mut request: Request, next: Next) -> laravel::Result<Response> {
    let Some(user) = bearer::learner(&request).await? else {
        return Ok(bearer::unauthorized());
    };
    database_scope::act_as(&user).await?;

    if bearer::is_an_assistants(&request, &user).await? {
        return Ok(bearer::not_for_assistants());
    }

    request.extensions_mut().insert(SyncingLearner(user));
    Ok(next.run(request).await)
}

/// Headers the framework doesn't add itself. The core serves no pages, so its content security
/// policy allows nothing. An app that serves pages on top of it sets its own policy, and a response
/// that already carries one keeps it.
#[middleware]
pub async fn add_security_headers(request: Request, next: Next) -> Response {
    let secure = request.is_secure();
    let mut response = next.run(request).await;

    let headers = [
        ("content-security-policy", CONTENT_SECURITY_POLICY.to_owned()),
        ("referrer-policy", "strict-origin-when-cross-origin".to_owned()),
        (
            "permissions-policy",
            "accelerometer=(), camera=(), geolocation=(), gyroscope=(), magnetometer=(), microphone=(), \
payment=(), usb=(), browsing-topics=()"
                .to_owned(),
        ),
        ("cross-origin-opener-policy", "same-origin".to_owned()),
        ("cross-origin-resource-policy", "same-origin".to_owned()),
        ("x-permitted-cross-domain-policies", "none".to_owned()),
    ];

    for (name, value) in headers {
        if !response.headers().contains_key(name) {
            response = response.with_header(name, value);
        }
    }

    // A browser ignores this header over plain HTTP, and must, or one visit would lock it out of
    // an address that only serves HTTP.
    if secure {
        response = response.with_header("strict-transport-security", "max-age=31536000; includeSubDomains");
    }

    response
}

const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
