//! `cadre mcp`：stdio MCP 服务。工具与 CLI 共用 [`crate::tools`]，返回同一种 envelope。
//! stdout 是协议通道，这里和 ops 都不能往 stdout 打印别的东西。

use std::sync::Arc;

use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
    transport::stdio,
};
use serde_json::Value;

use crate::ctx::Ctx;
use crate::output::{CliError, CliResult};
use crate::tools;

#[derive(Clone)]
struct CadreMcp {
    ctx: Arc<Ctx>,
}

/// 把一次工具调用的结果变成 MCP 的返回：结构化内容就是 envelope。
fn to_result(r: CliResult<crate::output::Reply>) -> CallToolResult {
    match r {
        Ok(reply) => CallToolResult::structured(reply.envelope()),
        Err(e) => {
            let mut res = CallToolResult::structured(e.envelope());
            res.is_error = Some(true);
            res
        }
    }
}

impl ServerHandler for CadreMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("cadre", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Cadre 组织内核。先调用 brief 取交接包；用 checkpoint 写回进展；\
                 完成要凭证：在命令行用 `cadre run -- <命令>` 跑验证，再用 claim 引用凭证。\
                 返回值是 {ok,data,next,notices} 或 {ok:false,error:{code,message,fix}}，错误里的 fix 告诉你怎么改。",
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let list = tools::specs()
            .into_iter()
            .map(|t| {
                let schema = match t.schema {
                    Value::Object(m) => m,
                    _ => Default::default(),
                };
                Tool::new(t.name, t.description, schema)
            })
            .collect();
        Ok(ListToolsResult::with_all_items(list))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let ctx = self.ctx.clone();
        let name = request.name.to_string();
        let args = request.arguments.map(Value::Object).unwrap_or(Value::Null);
        // 内核是同步阻塞的（SQLite），放到阻塞线程池里跑。
        let result = tokio::task::spawn_blocking(move || tools::call(&ctx, &name, args))
            .await
            .unwrap_or_else(|e| {
                Err(CliError::new(
                    "INTERNAL",
                    format!("工具执行异常：{e}"),
                    "重试一次；如果持续出现，用 cadre verify 检查账本",
                ))
            });
        Ok(CallToolResponse::Complete(to_result(result)))
    }
}

pub fn serve(ctx: Ctx) -> CliResult<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| CliError::new("INTERNAL", format!("无法启动异步运行时：{e}"), "重试"))?;
    rt.block_on(async move {
        let service = CadreMcp { ctx: Arc::new(ctx) }
            .serve(stdio())
            .await
            .map_err(|e| {
                CliError::new(
                    "MCP",
                    format!("MCP 服务启动失败：{e}"),
                    "确认是由支持 stdio MCP 的客户端启动的",
                )
            })?;
        service.waiting().await.map_err(|e| {
            CliError::new("MCP", format!("MCP 服务异常退出：{e}"), "重新启动 MCP 服务")
        })?;
        Ok(())
    })
}
