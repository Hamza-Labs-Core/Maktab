//! The same operations as plain HTTP, and the addresses where people manage their agents.
use super::{
    admit, check_host,
    grants::{AgentGrant, GrantChange, GrantedDocument, NewGrant, PauseReason},
    invalid, json_answer, not_allowed,
    operations::{AgentService, Surface},
    refusal, HttpAnswer, Reply,
};
use crate::{
    drive::version_api::parse_id,
    http::{origin::RegionalSite, parse_query, Method, RequestHead},
};
use maktab_protocol::{
    agents::{AgentError, AgentErrorCode, AgentGrantMode, AgentTool, UndoScope},
    auth::UnixTime,
    drive::DriveScope,
    ActorId, DocumentId, TenantId, WorkspaceId,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

/// Answer a request below `/v1/agents/`.
pub fn handle_rest(
    service: &AgentService,
    site: &RegionalSite,
    head: &RequestHead,
    body: &[u8],
) -> HttpAnswer {
    let refused = |error: AgentError| {
        service.refused(Surface::Rest, &error);
        refusal(&error)
    };
    let caller = match admit(service, site, head, body) {
        Ok(caller) => caller,
        Err(error) => return refused(error),
    };
    // Reading and writing can share an address.
    let tools = AgentTool::ALL.iter().copied();
    let found: Vec<(AgentTool, Ids)> = tools
        .filter_map(|tool| Some((tool, ids_in(tool, head.path())?)))
        .collect();
    if found.is_empty() {
        return refused(AgentErrorCode::NotFound.into());
    }
    let methods: Vec<&str> = found.iter().map(|(tool, _)| tool.rest().0).collect();
    let method = head.method.as_str();
    let Some((tool, ids)) = found.into_iter().find(|(tool, _)| tool.rest().0 == method) else {
        return not_allowed(&methods.join(", "));
    };
    let arguments = match arguments(head, body, ids) {
        Ok(arguments) => arguments,
        Err(error) => return refused(error),
    };
    let status = match tool {
        AgentTool::CreateDocument => 201,
        _ => 200,
    };
    match service.request(Surface::Rest, &caller, tool.as_str(), arguments) {
        Ok(reply) => json_answer(status, &reply),
        Err(error) => refusal(&error),
    }
}

type Ids = Vec<(&'static str, Uuid)>;

/// The ids in a path, if it is the address of this tool.
fn ids_in(tool: AgentTool, path: &str) -> Option<Ids> {
    let mut parts = path.split('/');
    let mut ids = Vec::new();
    for expected in tool.rest().1.split('/') {
        let part = parts.next()?;
        match expected {
            "{id}" => ids.push(("document_id", parse_id(part)?)),
            "{thread}" => ids.push(("thread_id", parse_id(part)?)),
            _ if expected == part => {}
            _ => return None,
        }
    }
    parts.next().is_none().then_some(ids)
}

/// The arguments of a tool, from the path and the query or the body.
fn arguments(head: &RequestHead, body: &[u8], ids: Ids) -> Reply<Value> {
    let wrong = || invalid("the request doesn't fit this address");
    let mut given = Map::new();
    if head.method == Method::Get {
        if !body.is_empty() {
            return Err(wrong());
        }
        for (name, text) in parse_query(head.query().unwrap_or_default()).map_err(|_| wrong())? {
            let value: Value = match name.as_str() {
                "limit" | "before_lsn" => text.parse::<u64>().map_err(|_| wrong())?.into(),
                _ => Value::String(text),
            };
            given.insert(name, value);
        }
    } else if head.query().is_some() {
        return Err(wrong());
    } else if !body.is_empty() {
        given = serde_json::from_slice(body).map_err(|_| wrong())?;
    }
    for (name, id) in ids {
        if given
            .insert(name.to_owned(), id.to_string().into())
            .is_some()
        {
            return Err(wrong());
        }
    }
    Ok(Value::Object(given))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentRef {
    document_id: DocumentId,
    /// The workspace that shared the document. Left out, it is the one in the address.
    #[serde(default)]
    tenant_id: Option<TenantId>,
    #[serde(default)]
    workspace_id: Option<WorkspaceId>,
}

const fn a_month() -> u64 {
    30
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantRequest {
    display_name: String,
    client_id: String,
    #[serde(default)]
    mode: AgentGrantMode,
    #[serde(default)]
    allow_create: bool,
    #[serde(default)]
    create_folder_id: Option<Uuid>,
    #[serde(default = "a_month")]
    days: u64,
    #[serde(default)]
    documents: Vec<DocumentRef>,
}

impl GrantRequest {
    fn into_new(self, scope: DriveScope) -> NewGrant {
        let documents = self.documents.into_iter().map(|document| GrantedDocument {
            scope: DriveScope {
                tenant_id: document.tenant_id.unwrap_or(scope.tenant_id),
                workspace_id: document.workspace_id.unwrap_or(scope.workspace_id),
                region: scope.region,
            },
            document: document.document_id,
        });
        NewGrant {
            documents: documents.collect(),
            display_name: self.display_name,
            client_id: self.client_id,
            mode: self.mode,
            allow_create: self.allow_create,
            create_folder_id: self.create_folder_id,
            days: self.days,
        }
    }
}

/// One change at a time, such as `{"mode": "edit"}`.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum GrantPatch {
    Mode(AgentGrantMode),
    ExpiresAt(UnixTime),
    Paused(bool),
}

impl From<GrantPatch> for GrantChange {
    fn from(patch: GrantPatch) -> Self {
        match patch {
            GrantPatch::Mode(mode) => Self::Mode(mode),
            GrantPatch::ExpiresAt(end) => Self::End(end),
            GrantPatch::Paused(true) => Self::Pause(PauseReason::OwnerPaused),
            GrantPatch::Paused(false) => Self::Resume,
        }
    }
}

#[derive(Serialize)]
struct GrantList {
    grants: Vec<AgentGrant>,
}

/// The only answer that ever has a key.
#[derive(Serialize)]
struct NewAgent<'a> {
    grant: &'a AgentGrant,
    key: &'a str,
}

/// Let a person manage agents in one workspace:
///
/// - `GET` and `POST /v1/workspaces/{w}/agent-grants`
/// - `PUT` and `DELETE /v1/workspaces/{w}/agent-grants/{agent}`
/// - `POST /v1/workspaces/{w}/items/{document}/agents/{agent}/undo`
///
/// Mount behind the regional session/CSRF or DPoP middleware, which says who `person` is.
/// Never accept share sessions or agent keys.
pub fn handle_grants(
    service: &AgentService,
    site: &RegionalSite,
    scope: DriveScope,
    person: ActorId,
    head: &RequestHead,
    body: &[u8],
) -> HttpAnswer {
    let answer = check_host(service, site, head).and_then(|()| {
        if scope.region != service.region {
            return Err(AgentErrorCode::NotFound.into());
        }
        if head.method != Method::Get && site.verify_origin(head).is_err() {
            return Err(AgentErrorCode::Forbidden.into());
        }
        if body.len() > 64 * 1024 {
            return Err(AgentErrorCode::TooLarge.into());
        }
        manage(service, scope, person, head, body)
    });
    answer.unwrap_or_else(|error| refusal(&error))
}

fn manage(
    service: &AgentService,
    scope: DriveScope,
    person: ActorId,
    head: &RequestHead,
    body: &[u8],
) -> Reply<HttpAnswer> {
    let id = |text: &str| parse_id(text).ok_or(AgentErrorCode::NotFound);
    let parts: Vec<&str> = head.path().split('/').collect();
    let ["", "v1", "workspaces", workspace, place @ ..] = parts.as_slice() else {
        return Err(AgentErrorCode::NotFound.into());
    };
    if id(workspace)? != scope.workspace_id.0 {
        return Err(AgentErrorCode::NotFound.into());
    }
    if head.query().is_some() {
        return Err(invalid("this address has no query"));
    }
    match place {
        ["agent-grants"] => match head.method {
            Method::Get => {
                let grants = service.grants_of(scope, person)?;
                Ok(json_answer(200, &GrantList { grants }))
            }
            Method::Post => {
                let request: GrantRequest = read(body)?;
                let approved = service.approve(scope, person, request.into_new(scope))?;
                let answer = NewAgent {
                    grant: &approved.grant,
                    key: approved.key.expose(),
                };
                Ok(json_answer(201, &answer))
            }
            _ => Ok(not_allowed("GET, POST")),
        },
        ["agent-grants", agent] => {
            let agent = ActorId(id(agent)?);
            let change: GrantChange = match head.method {
                Method::Put => read::<GrantPatch>(body)?.into(),
                Method::Delete => GrantChange::Revoke,
                _ => return Ok(not_allowed("PUT, DELETE")),
            };
            let grant = service.change_grant(scope, person, agent, change)?;
            Ok(json_answer(200, &grant))
        }
        ["items", document, "agents", agent, "undo"] => {
            if head.method != Method::Post {
                return Ok(not_allowed("POST"));
            }
            let document = GrantedDocument {
                scope,
                document: DocumentId(id(document)?),
            };
            let agent = ActorId(id(agent)?);
            let covered: UndoScope = read(body)?;
            let undone = service.undo_agent(document, person, agent, &covered)?;
            Ok(json_answer(200, &undone))
        }
        _ => Err(AgentErrorCode::NotFound.into()),
    }
}

fn read<T: DeserializeOwned>(body: &[u8]) -> Reply<T> {
    serde_json::from_slice(body).map_err(|_| invalid("the request has wrong or missing fields"))
}
