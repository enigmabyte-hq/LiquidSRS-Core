use laravel::http::{Next, middleware};
use laravel::prelude::*;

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
