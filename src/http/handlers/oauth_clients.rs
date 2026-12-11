use laravel::prelude::*;
use serde_json::json;

use crate::actions::Refusal;
use crate::actions::oauth::{self, Registration};

#[laravel::input]
pub struct ClientMetadata {
    pub client_name: Option<String>,
    #[serde(default)]
    pub redirect_uris: Vec<String>,
}

/// Dynamic client registration (RFC 7591). Every client is public and proves itself with PKCE.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let metadata: ClientMetadata = match request.parse() {
        Ok(metadata) => metadata,
        Err(_) => {
            return Ok(error(
                "invalid_client_metadata",
                "Send the client's metadata as a JSON object.",
            ));
        }
    };
    let registration = Registration {
        client_name: metadata.client_name,
        redirect_uris: metadata.redirect_uris,
    };

    match oauth::register(&registration).await {
        Ok(client) => Ok(Json(json!({
            "client_id": client.id,
            "client_id_issued_at": client.created_at.as_second(),
            "client_name": client.name,
            "redirect_uris": client.redirect_uris.0,
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
        }))
        .with_status(StatusCode::CREATED)
        .into_response()),
        Err(failure) => match Refusal::of(&failure) {
            Some(refusal) if refusal.message().contains("redirect URI") => {
                Ok(error("invalid_redirect_uri", refusal.message()))
            }
            Some(refusal) => Ok(error("invalid_client_metadata", refusal.message())),
            None => Err(failure),
        },
    }
}

fn error(code: &str, description: &str) -> Response {
    Json(json!({ "error": code, "error_description": description }))
        .with_status(StatusCode::BAD_REQUEST)
        .into_response()
}
