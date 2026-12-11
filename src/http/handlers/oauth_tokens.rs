use laravel::prelude::*;
use serde_json::json;

use crate::actions::oauth::{self, TokenParams};

#[laravel::input]
pub struct TokenRequest {
    pub grant_type: Option<String>,
    pub code: Option<String>,
    pub redirect_uri: Option<String>,
    pub client_id: Option<String>,
    pub code_verifier: Option<String>,
    pub refresh_token: Option<String>,
    pub resource: Option<String>,
}

/// The token endpoint: a code or a refresh token in, a new access token and refresh token out.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let input: TokenRequest = match request.parse() {
        Ok(input) => input,
        Err(_) => return Ok(answer(StatusCode::BAD_REQUEST, json!({ "error": "invalid_request" }))),
    };
    let params = TokenParams {
        grant_type: input.grant_type,
        code: input.code,
        redirect_uri: input.redirect_uri,
        client_id: input.client_id,
        code_verifier: input.code_verifier,
        refresh_token: input.refresh_token,
        resource: input.resource,
    };

    Ok(match oauth::token(&params).await? {
        Ok(tokens) => answer(
            StatusCode::OK,
            json!({
                "access_token": tokens.access_token,
                "token_type": "Bearer",
                "refresh_token": tokens.refresh_token,
            }),
        ),
        Err(error) => {
            let status = if error.error == "invalid_client" {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::BAD_REQUEST
            };

            answer(
                status,
                json!({ "error": error.error, "error_description": error.description }),
            )
        }
    })
}

fn answer(status: StatusCode, body: serde_json::Value) -> Response {
    Json(body)
        .with_status(status)
        .with_header("cache-control", "no-store")
        .into_response()
}
