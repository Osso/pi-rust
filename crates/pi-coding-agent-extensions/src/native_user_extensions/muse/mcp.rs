use super::*;
use http_body_util::{BodyExt, Full};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use pi_ai::types::{Tool, ToolCall};
use std::{net::SocketAddr, sync::Arc};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::JoinSet,
};

pub(super) struct Call {
    pub tool: ToolCall,
    pub reply: oneshot::Sender<Value>,
}

pub(super) struct Server {
    pub addr: SocketAddr,
    pub token: String,
    calls: mpsc::Receiver<Call>,
    _listener: JoinSet<()>,
}

struct Endpoint {
    authorization: String,
    tools: Vec<Tool>,
    calls: mpsc::Sender<Call>,
}

impl Server {
    pub async fn bind(tools: Vec<Tool>) -> Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
        let token = format!("{:032x}", u128::from_ne_bytes(bytes));
        let (tx, calls) = mpsc::channel(1);
        let endpoint = Arc::new(Endpoint {
            authorization: format!("Bearer {token}"),
            tools,
            calls: tx,
        });
        let mut tasks = JoinSet::new();
        tasks.spawn(endpoint.serve(listener));
        Ok(Self {
            addr,
            token,
            calls,
            _listener: tasks,
        })
    }
    pub async fn recv(&mut self) -> Result<Call> {
        self.calls
            .recv()
            .await
            .ok_or_else(|| "Muse MCP listener stopped".into())
    }
}

impl Endpoint {
    async fn serve(self: Arc<Self>, listener: TcpListener) {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((socket, _)) => { connections.spawn(self.clone().connect(socket)); }
                    Err(error) => { eprintln!("Muse MCP listener: {error}"); break; }
                },
                Some(result) = connections.join_next(), if !connections.is_empty() => {
                    if let Err(error) = result { eprintln!("Muse MCP task: {error}"); }
                }
            }
        }
    }
    async fn connect(self: Arc<Self>, socket: tokio::net::TcpStream) {
        let service = service_fn(move |req| self.clone().handle(req));
        if let Err(error) = http1::Builder::new()
            .serve_connection(TokioIo::new(socket), service)
            .await
        {
            eprintln!("Muse MCP connection: {error}");
        }
    }
    async fn handle(self: Arc<Self>, req: Request<Incoming>) -> Result<Response<Full<Bytes>>> {
        let response = Response::builder();
        if req
            .headers()
            .get("authorization")
            .is_none_or(|v| v != self.authorization.as_str())
        {
            return Ok(response.status(StatusCode::UNAUTHORIZED).body(Full::default())?);
        }
        if req.method() != Method::POST {
            return Ok(response.status(StatusCode::METHOD_NOT_ALLOWED).body(Full::default())?);
        }
        let message: Value = serde_json::from_slice(&req.into_body().collect().await?.to_bytes())?;
        let Some(id) = message.get("id") else {
            return Ok(response.status(StatusCode::ACCEPTED).body(Full::default())?);
        };
        let mut frame = json!({"jsonrpc":"2.0","id":id});
        match self.dispatch(&message).await {
            Ok(result) => frame["result"] = result,
            Err(error) => frame["error"] = json!({"code":-32603,"message":error.to_string()}),
        }
        Ok(response
            .header("content-type", "application/json")
            .body(Full::from(frame.to_string()))?)
    }

    async fn dispatch(&self, message: &Value) -> Result<Value> {
        let params = &message["params"];
        match message["method"].as_str() {
            Some("initialize") => Ok(
                json!({"protocolVersion":params["protocolVersion"],"capabilities":{"tools":{}},"serverInfo":{"name":"pi","version":"1.0"}}),
            ),
            Some("ping") => Ok(json!({})),
            Some("tools/list") => {
                let tools = self
                    .tools
                    .iter()
                    .map(|t| json!({"name":t.name,"description":t.description,"inputSchema":t.parameters}))
                    .collect::<Vec<_>>();
                Ok(json!({"tools":tools}))
            }
            Some("tools/call") => {
                let id = params["_meta"]["callId"].as_str().ok_or("missing Muse callId")?;
                let name = params["name"].as_str().ok_or("missing tool name")?;
                if !self.tools.iter().any(|tool| tool.name == name) {
                    return Err("unknown Pi tool".into());
                }
                let tool = serde_json::from_value(
                    json!({"type":"toolCall","id":id,"name":name,"arguments":params["arguments"]}),
                )?;
                let (reply, result) = oneshot::channel();
                self.calls.send(Call { tool, reply }).await.map_err(|_| "Pi closed")?;
                Ok(result.await?)
            }
            _ => Err("unknown MCP method".into()),
        }
    }
}
