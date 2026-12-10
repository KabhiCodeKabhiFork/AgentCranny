use crate::model::*;
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "agentCranny API",
        description = "Local gateway that forwards requests to locally authenticated AI coding agent CLIs \
                       (Claude Code, OpenAI Codex). Submit a request, get an id immediately, then follow \
                       progress over Server-Sent Events. \
                       An OpenAI-compatible surface is also available at POST /v1/chat/completions and \
                       GET /v1/models (base URL http://127.0.0.1:8787/v1, API key = gateway token).",
        version = env!("CARGO_PKG_VERSION"),
    ),
    servers((url = "http://127.0.0.1:8787", description = "Local gateway")),
    paths(
        super::handlers::health,
        super::handlers::create_request,
        super::handlers::list_requests,
        super::handlers::get_request,
        super::sse::request_events,
        super::handlers::cancel_request,
        super::handlers::list_agents,
        super::handlers::metrics,
        super::admin::me,
        super::admin::list_keys,
        super::admin::create_key,
        super::admin::revoke_key,
        super::admin::policies,
    ),
    components(schemas(
        CreateRequest, CreateResponse, RequestRecord, RequestDetail, RequestList, RequestStatus,
        StatusCounts, AgentEvent, EventKind, AgentInfo, CancelResponse, HealthResponse, ErrorBody, ErrorDetail,
        KeyRecord, CreateKey, CreatedKey,
    )),
    modifiers(&BearerAuth),
    tags(
        (name = "requests", description = "Submit and observe agent requests"),
        (name = "agents", description = "Installed agent CLIs and their login state"),
        (name = "system", description = "Service health"),
        (name = "keys", description = "Per-person API keys and policies"),
    )
)]
pub struct ApiDoc;

struct BearerAuth;

impl Modify for BearerAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .description(Some("Gateway token from ~/.agentcranny/token, or a per-person API key (ac_key_…)"))
                    .build(),
            ),
        );
    }
}
