use anyhow::Result;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use bitefoundry_mcp::{
    run_stdio, Args, BoxFuture, McpError, McpHandler, McpServerConfig, McpToolDef, ToolCallOutput,
};
use bitefoundry_serve::{
    bind_and_serve, harden_router, require_json_content_type, ApiError, HardenedServeConfig,
    ServeOptions,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::demo::DemoStore;

#[derive(Deserialize)]
struct CreateBody {
    title: String,
    #[serde(default)]
    body: String,
}

pub fn raw_http_router(store: DemoStore) -> Router {
    Router::new()
        .route(
            "/health",
            get(|| async { Json(json!({ "ok": true, "service": "bitefoundry-skeleton" })) }),
        )
        .route("/api/items", get(http_list).post(http_create))
        .route("/api/items/{id}", get(http_get).delete(http_delete))
        .with_state(store)
}

pub fn build_http_router(store: DemoStore, config: &HardenedServeConfig) -> Router {
    harden_router(raw_http_router(store), config)
}

pub async fn serve_http(store: DemoStore) -> Result<()> {
    let bound = bind_and_serve(raw_http_router(store), &ServeOptions::loopback(8788)).await?;
    eprintln!("listening on http://{}", bound.local_addr());
    if let Some(tok) = bound.auth().token() {
        eprintln!("bearer token: {tok}");
    }
    Ok(bound.serve().await?)
}

async fn http_list(State(store): State<DemoStore>) -> Result<Json<Value>, ApiError> {
    let items = store
        .list()
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(Json(json!({ "items": items })))
}

async fn http_get(
    State(store): State<DemoStore>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let item = store
        .get(id)
        .map_err(|e| ApiError::internal(e.to_string()))?
        .ok_or_else(|| ApiError::not_found(format!("item {id} not found")))?;
    Ok(Json(json!(item)))
}

async fn http_create(
    State(store): State<DemoStore>,
    headers: HeaderMap,
    Json(req): Json<CreateBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    require_json_content_type(&headers)?;
    let item = store
        .create(&req.title, &req.body)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok((StatusCode::CREATED, Json(json!(item))))
}

async fn http_delete(
    State(store): State<DemoStore>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    if !store
        .delete(id)
        .map_err(|e| ApiError::internal(e.to_string()))?
    {
        return Err(ApiError::not_found(format!("item {id} not found")));
    }
    Ok(Json(json!({ "deleted": id })))
}

pub struct DemoMcpHandler {
    store: DemoStore,
    tools: Vec<McpToolDef>,
}

impl DemoMcpHandler {
    pub fn new(store: DemoStore) -> Self {
        let tools = vec![
            McpToolDef::read_only(
                "list_items",
                "List demo items",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            McpToolDef::read_only(
                "get_item",
                "Fetch a demo item by id",
                json!({ "type": "object", "properties": { "id": { "type": "integer" } }, "required": ["id"], "additionalProperties": false }),
            ),
            McpToolDef::write(
                "create_item",
                "Create a demo item (requires confirm: true)",
                json!({
                    "type": "object",
                    "properties": { "title": { "type": "string" }, "body": { "type": "string" }, "confirm": { "type": "boolean" } },
                    "required": ["title", "confirm"],
                    "additionalProperties": false
                }),
            )
            .with_requires_confirm(true),
            McpToolDef::destructive(
                "delete_item",
                "Delete a demo item by id (requires confirm: true)",
                json!({
                    "type": "object",
                    "properties": { "id": { "type": "integer" }, "confirm": { "type": "boolean" } },
                    "required": ["id", "confirm"],
                    "additionalProperties": false
                }),
            ),
        ];
        Self { store, tools }
    }
}

impl McpHandler for DemoMcpHandler {
    fn tools(&self) -> &[McpToolDef] {
        &self.tools
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        raw: Value,
    ) -> BoxFuture<'a, Result<ToolCallOutput, McpError>> {
        Box::pin(async move {
            let args = Args::new(&raw)?;
            let req_id = |a: &Args<'_>| {
                a.optional_i64("id")?
                    .ok_or_else(|| McpError::invalid_params("missing required argument: 'id'"))
            };
            match name {
                "list_items" => {
                    args.reject_unknown(&[])?;
                    let items = self
                        .store
                        .list()
                        .map_err(|e| McpError::internal(e.to_string()))?;
                    ToolCallOutput::json_structured(&json!({ "items": items }))
                }
                "get_item" => {
                    args.reject_unknown(&["id"])?;
                    let id = req_id(&args)?;
                    let item = self
                        .store
                        .get(id)
                        .map_err(|e| McpError::internal(e.to_string()))?
                        .ok_or_else(|| McpError::invalid_params(format!("item {id} not found")))?;
                    ToolCallOutput::json_structured(&item)
                }
                "create_item" => {
                    args.reject_unknown(&["title", "body", "confirm"])?;
                    let item = self
                        .store
                        .create(
                            &args.required_str("title")?,
                            &args.optional_str("body")?.unwrap_or_default(),
                        )
                        .map_err(|e| McpError::invalid_params(e.to_string()))?;
                    ToolCallOutput::json_structured(&item)
                }
                "delete_item" => {
                    args.reject_unknown(&["id", "confirm"])?;
                    let id = req_id(&args)?;
                    if !self
                        .store
                        .delete(id)
                        .map_err(|e| McpError::internal(e.to_string()))?
                    {
                        return Err(McpError::invalid_params(format!("item {id} not found")));
                    }
                    ToolCallOutput::json_structured(&json!({ "deleted": id }))
                }
                other => Err(McpError::unknown_tool(other)),
            }
        })
    }
}

pub fn mcp_config(read_only: bool) -> McpServerConfig {
    McpServerConfig::new("bitefoundry-skeleton", env!("CARGO_PKG_VERSION"))
        .with_read_only(read_only)
}

pub async fn run_mcp(store: DemoStore, read_only: bool) -> Result<()> {
    Ok(run_stdio(mcp_config(read_only), DemoMcpHandler::new(store)).await?)
}
