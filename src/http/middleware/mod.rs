use laravel::auth::Auth;
use laravel::http::{Next, middleware};
use laravel::prelude::*;
use laravel::view;

use crate::models::User;
use crate::support::database_scope;

#[middleware]
pub async fn example_middleware(request: Request, next: Next) -> Response {
    next.run(request).await
}

/// Runs the request in one transaction as the restricted database role.
#[middleware]
pub async fn restrict_database_access(request: Request, next: Next) -> laravel::Result<Response> {
    database_scope::within(None, async || Ok(next.run(request).await)).await
}

/// Lets the request see the signed-in learner's rows. It runs after the session starts.
#[middleware]
pub async fn see_own_rows(auth: Auth<User>, request: Request, next: Next) -> laravel::Result<Response> {
    if let Some(user) = auth.user().await? {
        database_scope::act_as(&user).await?;
    }

    Ok(next.run(request).await)
}

/// Headers the framework doesn't add itself. Scripts and styles run only from this origin or with
/// this request's nonce, which the `vite` template helpers put on the tags they emit. A response
/// that set its own policy, such as a custom card's sandboxed document, keeps it.
#[middleware]
pub async fn add_security_headers(request: Request, next: Next) -> Response {
    let secure = request.is_secure();
    let nonce = laravel::str::random(32);

    view::use_csp_nonce(&nonce);

    let mut response = next.run(request).await;

    let headers = [
        ("content-security-policy", content_security_policy(&nonce, secure)),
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

fn content_security_policy(nonce: &str, secure: bool) -> String {
    const FONTS: &str = "https://fonts.bunny.net";

    // Vite's development server serves modules from its own port and injects styles as it goes.
    let (scripts, styles, connections) = if laravel::config().app.env.is_local() {
        (
            " http://localhost:* http://127.0.0.1:*".to_owned(),
            " 'unsafe-inline'".to_owned(),
            " http://localhost:* http://127.0.0.1:* ws://localhost:* ws://127.0.0.1:*",
        )
    } else {
        (String::new(), format!(" 'nonce-{nonce}'"), "")
    };
    let upgrade = if secure { "; upgrade-insecure-requests" } else { "" };

    format!(
        "default-src 'self'; script-src 'self' 'nonce-{nonce}'{scripts}; style-src 'self' {FONTS}{styles}; \
font-src 'self' {FONTS}; img-src 'self' data:; connect-src 'self'{connections}; frame-src 'self'; \
manifest-src 'self'; worker-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; \
frame-ancestors 'self'{upgrade}"
    )
}
