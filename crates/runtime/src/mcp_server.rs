use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
use rs_termix_core::Store;
pub struct Catalog(pub Store);
fn tool() -> Tool {
    let mut tool = Tool::new(
        "list_hosts",
        "Read host metadata without connecting or running commands",
        serde_json::json!({"type":"object","properties":{},"additionalProperties":false})
            .as_object()
            .unwrap()
            .clone(),
    );
    tool.annotations = Some(ToolAnnotations::new().read_only(true));
    tool
}
impl ServerHandler for Catalog {
    fn get_info(&self) -> ServerInfo {
        {
            let mut info = ServerInfo::default();
            info.capabilities = ServerCapabilities::builder().enable_tools().build();
            info
        }
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: vec![tool()],
            ..Default::default()
        })
    }
    fn get_tool(&self, name: &str) -> Option<Tool> {
        (name == "list_hosts").then(tool)
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        if request.name != "list_hosts" {
            return Err(ErrorData::invalid_params("Unknown tool", None));
        }
        if request.arguments.as_ref().is_some_and(|a| !a.is_empty()) {
            return Err(ErrorData::invalid_params(
                "list_hosts takes no arguments",
                None,
            ));
        }
        match self.0.list_hosts().await {
            Ok(v) => Ok(CallToolResult::success(vec![Content::text(
                serde_json::to_string(&v).unwrap(),
            )])),
            Err(_) => Ok(CallToolResult::error(vec![Content::text(
                "Could not load hosts",
            )])),
        }
    }
}
