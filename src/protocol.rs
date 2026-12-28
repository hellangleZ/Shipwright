//! A task talks to one configured service. Discover its wire format on the first turn,
//! then pin it for the rest of the conversation, including every tool result.
use crate::{
    activity,
    inference::{Role, Target},
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use reqwest::{Client, RequestBuilder};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Responses,
    Claude,
    Chat,
}

impl Protocol {
    pub fn path(self) -> &'static str {
        match self {
            Self::Responses => "/responses",
            Self::Claude => "/messages",
            Self::Chat => "/chat/completions",
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::Responses => "responses",
            Self::Claude => "claude",
            Self::Chat => "chat",
        }
    }
    pub fn candidates(preference: &str) -> Result<&'static [Self]> {
        use Protocol::*;
        Ok(match preference {
            "auto" => &[Responses, Claude, Chat],
            "responses" => &[Responses],
            "claude" => &[Claude],
            "chat" => &[Chat],
            _ => bail!("unsupported model protocol"),
        })
    }
    pub fn auth(self, request: RequestBuilder, key: &str) -> RequestBuilder {
        if self == Self::Claude {
            request
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
        } else {
            request.bearer_auth(key)
        }
    }
}

// Full /v1 or gateway paths are accepted, as are plain origins such as api.anthropic.com.
pub fn endpoint(base: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    if url::Url::parse(base).is_ok_and(|u| u.path() == "/") {
        format!("{base}/v1{path}")
    } else {
        format!("{base}{path}")
    }
}

#[derive(Debug)]
struct Unavailable(String);
impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Unavailable {}
#[derive(Default)]
pub struct Conversation {
    selected: Option<Protocol>,
    history: Vec<Value>,
    previous: Option<String>,
    pub standby: Option<Target>,
}
pub struct Turn<'a> {
    pub instructions: &'a str,
    pub input: Value,
    pub tools: Option<&'a Value>,
    pub tokens: u32,
    pub store: bool,
}

fn translate_tools(protocol: Protocol, tools: &Value) -> Result<Value> {
    let definitions = tools.as_array().context("expected function definitions")?;
    Ok(Value::Array(definitions.iter().map(|t| match protocol{
        Protocol::Responses=>t.clone(),
        Protocol::Claude=>json!({"name":t["name"],"description":t["description"],"input_schema":t["parameters"]}),
        Protocol::Chat=>json!({"type":"function","function":{"name":t["name"],"description":t["description"],"parameters":t["parameters"]}}),
    }).collect()))
}

fn append_message(p: Protocol, msgs: &mut Vec<Value>, input: &Value) -> Result<()> {
    if let Some(text) = input.as_str() {
        msgs.push(json!({"role":"user","content":text}));
        return Ok(());
    }
    let outputs = input.as_array().context("invalid tool outputs")?;
    let mut blocks = Vec::new();
    for result in outputs {
        let id = result["call_id"]
            .as_str()
            .context("tool result missing id")?;
        let content = result["output"]
            .as_str()
            .context("tool result missing body")?;
        match p {
            Protocol::Claude => {
                blocks.push(json!({"type":"tool_result","tool_use_id":id,"content":content}))
            }
            Protocol::Chat => msgs.push(json!({"role":"tool","tool_call_id":id,"content":content})),
            Protocol::Responses => unreachable!(),
        }
    }
    if p == Protocol::Claude {
        msgs.push(json!({"role":"user","content":blocks}));
    }
    Ok(())
}

fn normalize(p: Protocol, raw: &Value) -> Result<(Value, Option<Value>)> {
    let mut output = Vec::new();
    let mut text = Vec::new();
    let usage = &raw["usage"];
    let assistant = match p {
        Protocol::Responses => {
            ensure!(
                raw.get("error").is_none_or(Value::is_null)
                    && raw["status"] != "failed"
                    && raw["status"] != "incomplete",
                "unsuccessful Responses reply"
            );
            ensure!(
                raw["output"].as_array().is_some_and(|v| v
                    .iter()
                    .any(|x| x["type"] == "function_call" || x["type"] == "message"))
                    || raw["output_text"].as_str().is_some_and(|v| !v.is_empty()),
                "invalid Responses envelope"
            );
            return Ok((raw.clone(), None));
        }
        Protocol::Claude => {
            ensure!(
                raw["stop_reason"] != "max_tokens",
                "incomplete Claude reply"
            );
            let content = raw["content"]
                .as_array()
                .context("expected Claude content")?;
            for part in content {
                match part["type"].as_str() {
                    Some("text") => {
                        if let Some(t) = part["text"].as_str() {
                            text.push(t)
                        }
                    }
                    Some("tool_use") => {
                        let id = part["id"].as_str().context("missing tool id")?;
                        let name = part["name"].as_str().context("missing tool name")?;
                        ensure!(part["input"].is_object(), "invalid tool input");
                        output.push(json!({"type":"function_call","call_id":id,"name":name,"arguments":part["input"].to_string()}));
                    }
                    _ => {}
                }
            }
            json!({"role":"assistant","content":content})
        }
        Protocol::Chat => {
            let choice = &raw["choices"][0];
            ensure!(choice["finish_reason"] != "length", "incomplete Chat reply");
            let msg = &choice["message"];
            if let Some(t) = msg["content"].as_str() {
                text.push(t);
            }
            if let Some(parts) = msg["content"].as_array() {
                text.extend(parts.iter().filter_map(|c| c["text"].as_str()));
            }
            if let Some(calls) = msg["tool_calls"].as_array() {
                for call in calls {
                    let id = call["id"].as_str().context("missing tool id")?;
                    let name = call["function"]["name"]
                        .as_str()
                        .context("missing function name")?;
                    let args = call["function"]["arguments"]
                        .as_str()
                        .context("invalid function arguments")?;
                    output.push(
                        json!({"type":"function_call","call_id":id,"name":name,"arguments":args}),
                    );
                }
            }
            let mut saved = json!({"role":"assistant","content":msg["content"]});
            if msg["tool_calls"].is_array() {
                saved["tool_calls"] = msg["tool_calls"].clone();
            }
            saved
        }
    };
    ensure!(
        !output.is_empty() || text.iter().any(|s| !s.is_empty()),
        "empty model reply"
    );
    let cached = usage["cache_read_input_tokens"]
        .as_u64()
        .or_else(|| usage["prompt_tokens_details"]["cached_tokens"].as_u64())
        .unwrap_or(0);
    let out = usage["output_tokens"]
        .as_u64()
        .or_else(|| usage["completion_tokens"].as_u64())
        .unwrap_or(0);
    Ok((
        json!({"output":output,"output_text":text.join("\n"),"usage":{"output_tokens":out,"input_tokens_details":{"cached_tokens":cached}}}),
        Some(assistant),
    ))
}

impl Conversation {
    pub fn protocol(&self) -> Option<Protocol> {
        self.selected
    }

    fn body(&self, p: Protocol, target: &Target, turn: &Turn<'_>) -> Result<Value> {
        let mut body = json!({"model":target.choice.model});
        if let Some(tools) = turn.tools {
            body["tools"] = translate_tools(p, tools)?;
        }
        if p == Protocol::Responses {
            body["instructions"] = json!(turn.instructions);
            body["input"] = turn.input.clone();
            body["store"] = json!(turn.store);
            body["max_output_tokens"] = json!(if turn.tools.is_none() {
                turn.tokens.max(16384)
            } else {
                turn.tokens
            });
            if turn.tools.is_some() {
                body["parallel_tool_calls"] = json!(true);
            }
            if let Some(id) = &self.previous {
                body["previous_response_id"] = json!(id);
            }
            if !target.choice.effort.is_empty() {
                body["reasoning"] = json!({"effort":target.choice.effort});
            }
        } else {
            let mut messages = self.history.clone();
            if p == Protocol::Claude {
                body["system"] = json!(turn.instructions);
            } else if messages.is_empty() {
                messages.push(json!({"role":"system","content":turn.instructions}));
            }
            append_message(p, &mut messages, &turn.input)?;
            body["messages"] = Value::Array(messages);
            body["max_tokens"] = json!(turn.tokens);
        }
        Ok(body)
    }

    pub async fn send(&mut self, http: &Client, primary: &Target, turn: Turn<'_>) -> Result<Value> {
        let role = if turn.tools.is_some() {
            Role::Coding
        } else {
            Role::Review
        };
        let extra = activity::prompt(role);
        let instructions = if extra.trim().is_empty() {
            turn.instructions.to_string()
        } else {
            format!(
                "{}\n\n{}\n{}",
                turn.instructions,
                extra,
                crate::language::instruction()
            )
        };
        let turn = Turn {
            instructions: &instructions,
            ..turn
        };
        if let Some(other) = self.standby.clone() {
            return self.exchange(http, &other, &turn, role).await;
        }
        let result = self.exchange(http, primary, &turn, role).await;
        if self.selected.is_none() && result.as_ref().is_err_and(|e| e.is::<Unavailable>()) {
            if let Some(other) =
                activity::fallback(role).filter(|b| b.choice.provider != primary.choice.provider)
            {
                activity::event(
                    "fallback",
                    &format!("{} → {}", primary.choice.provider, other.choice.provider),
                )
                .await;
                let reply = self.exchange(http, &other, &turn, role).await?;
                self.standby = Some(other);
                return Ok(reply);
            }
        }
        result
    }
    async fn exchange(
        &mut self,
        http: &Client,
        target: &Target,
        turn: &Turn<'_>,
        role: Role,
    ) -> Result<Value> {
        ensure!(
            !target.key.is_empty() && !target.url.is_empty() && !target.choice.model.is_empty(),
            "model service not configured"
        );
        let protocols = match &self.selected {
            Some(p) => std::slice::from_ref(p),
            None => Protocol::candidates(&target.choice.protocol)?,
        };
        let mut last = anyhow!("no supported protocol");
        for &p in protocols {
            let mut body = self.body(p, target, turn)?;
            let request = http
                .post(endpoint(&target.url, p.path()))
                .timeout(Duration::from_secs(240));
            let name = format!(
                "{} · {} · {}",
                target.choice.provider,
                target.choice.model,
                p.id()
            );
            activity::event("model", &name).await;
            let started = std::time::Instant::now();
            let response = match p.auth(request, &target.key).json(&body).send().await {
                Ok(r) => r,
                Err(e) => {
                    activity::record(target, role, p.id(), started, false, &Value::Null).await;
                    return Err(Unavailable(format!(
                        "{} request {}",
                        p.id(),
                        if e.is_timeout() {
                            "timed out"
                        } else {
                            "failed"
                        }
                    ))
                    .into());
                }
            };
            let status = response.status();
            if !status.is_success() {
                activity::record(target, role, p.id(), started, false, &Value::Null).await;
                activity::event("http", &format!("{name} · {status}")).await;
                if matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504) {
                    return Err(Unavailable(format!("{} HTTP {status}", p.id())).into());
                }
                last = anyhow!("{} HTTP {status}", p.id());
                // Never retry an authentication error, rate limit or transport failure on another route.
                if matches!(status.as_u16(), 400 | 404 | 405 | 415 | 422 | 501) {
                    continue;
                }
                return Err(last);
            }
            let raw = match response.json::<Value>().await {
                Ok(v) => v,
                Err(_) => {
                    activity::record(target, role, p.id(), started, false, &Value::Null).await;
                    last = anyhow!("{} invalid JSON", p.id());
                    continue;
                }
            };
            let (reply, assistant) = match normalize(p, &raw) {
                Ok(pair) => pair,
                Err(e) => {
                    activity::record(target, role, p.id(), started, false, &raw["usage"]).await;
                    last = e;
                    continue;
                }
            };
            activity::record(target, role, p.id(), started, true, &raw["usage"]).await;
            self.selected = Some(p);
            if let Some(message) = assistant {
                self.history = body["messages"]
                    .take()
                    .as_array_mut()
                    .map(std::mem::take)
                    .unwrap_or_default();
                self.history.push(message);
            } else if turn.store {
                self.previous = Some(
                    raw["id"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .context("missing Responses continuation id")?
                        .to_owned(),
                );
            }
            return Ok(reply);
        }
        Err(last)
    }
}

pub async fn discover(client: &Client, base: &str, key: &str, protocol: &str) -> Result<Value> {
    ensure!(
        !key.is_empty() && !base.is_empty(),
        "missing model provider"
    );
    let request = || {
        client
            .get(endpoint(base, "/models"))
            .timeout(Duration::from_secs(6))
    };
    let methods = match protocol {
        "auto" => &[Protocol::Responses, Protocol::Claude][..],
        other => Protocol::candidates(other)?,
    };
    for &kind in methods {
        let response = kind.auth(request(), key).send().await?;
        if response.status().is_success() {
            let payload: Value = response.json().await?;
            ensure!(payload["data"].is_array(), "model catalog missing");
            return Ok(payload);
        }
        if !matches!(response.status().as_u16(), 400 | 401 | 403 | 404 | 405) {
            break;
        }
    }
    bail!("model catalog unavailable")
}

#[cfg(test)]
mod contract {
    use super::*;
    use crate::inference::Choice;
    use axum::{
        http::{HeaderMap, StatusCode, Uri},
        Json, Router,
    };
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    async fn round_trip(expected: Protocol) -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let calls = seen.clone();
        let app = Router::new().fallback(move |uri: Uri, h: HeaderMap, Json(body): Json<Value>| {
            let calls = calls.clone();
            async move {
                let path = uri.path().trim_start_matches("/v1").to_owned();
                let first = {
                    let mut log = calls.lock().unwrap();
                    let first = !log.iter().any(|(p,_,_)| p == &path);
                    log.push((path.clone(),h,body));
                    first
                };
                if path != expected.path() {
                    return (StatusCode::NOT_FOUND, Json(json!({})));
                }
                let reply = match (expected,first) {
                    (Protocol::Responses,true) => json!({"id":"r1","output":[{"type":"function_call","call_id":"a","name":"confirm","arguments":"{}"}]}),
                    (Protocol::Responses,false) => json!({"id":"r2","output_text":"done"}),
                    (Protocol::Claude,true) => json!({"content":[{"type":"tool_use","id":"a","name":"confirm","input":{}}]}),
                    (Protocol::Claude,false) => json!({"content":[{"type":"text","text":"done"}]}),
                    (Protocol::Chat,true) => json!({"choices":[{"message":{"tool_calls":[{"id":"a","type":"function","function":{"name":"confirm","arguments":"{}"}}]}}]}),
                    (Protocol::Chat,false) => json!({"choices":[{"message":{"content":"done"}}]}),
                };
                (StatusCode::OK, Json(reply))
            }
        });
        let fixture = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let target = Target {
            url: format!("http://{addr}"),
            key: "test-only".into(),
            choice: Choice {
                provider: "fixture".into(),
                model: "dynamic".into(),
                effort: "high".into(),
                protocol: "auto".into(),
            },
        };
        let http = Client::builder().no_proxy().build()?;
        let tools = json!([{"type":"function","name":"confirm","description":"confirm","parameters":{"type":"object","properties":{}}}]);
        let mut session = Conversation::default();
        for i in 0..2 {
            let input = if i == 0 {
                json!("begin")
            } else {
                json!([{"type":"function_call_output","call_id":"a","output":"yes"}])
            };
            let reply = session
                .send(
                    &http,
                    &target,
                    Turn {
                        instructions: "English",
                        input,
                        tools: Some(&tools),
                        tokens: 256,
                        store: true,
                    },
                )
                .await?;
            assert_eq!(session.protocol(), Some(expected));
            if i == 0 {
                assert_eq!(reply["output"][0]["call_id"], "a");
                assert_eq!(reply["output"][0]["name"], "confirm");
            } else {
                assert_eq!(reply["output_text"], "done");
            }
        }
        fixture.abort();
        let log = seen.lock().unwrap();
        let mut expected_paths = vec!["/responses"];
        if expected != Protocol::Responses {
            expected_paths.push("/messages");
        }
        if expected == Protocol::Chat {
            expected_paths.push("/chat/completions");
        }
        expected_paths.push(expected.path());
        assert_eq!(
            log.iter().map(|(p, _, _)| p.as_str()).collect::<Vec<_>>(),
            expected_paths
        );
        for (path, headers, body) in log.iter() {
            assert_eq!(body["model"], "dynamic");
            match path.as_str() {
                "/messages" => {
                    assert_eq!(headers["x-api-key"], "test-only");
                    assert!(
                        headers.contains_key("anthropic-version")
                            && !headers.contains_key("authorization")
                    );
                    assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
                    assert_eq!(body["system"], "English");
                }
                _ => {
                    assert_eq!(headers["authorization"], "Bearer test-only");
                    assert!(!headers.contains_key("x-api-key"));
                }
            }
        }
        let (_, _, last) = log.last().unwrap();
        match expected {
            Protocol::Responses => {
                assert_eq!(last["previous_response_id"], "r1");
                assert_eq!(last["instructions"], "English");
                assert_eq!(last["input"][0]["output"], "yes");
                assert_eq!(last["reasoning"]["effort"], "high");
            }
            Protocol::Claude => {
                assert_eq!(last["messages"][1]["content"][0]["type"], "tool_use");
                assert_eq!(
                    last["messages"][2]["content"][0],
                    json!({"type":"tool_result","tool_use_id":"a","content":"yes"})
                );
            }
            Protocol::Chat => {
                assert_eq!(last["messages"][0]["content"], "English");
                assert_eq!(last["messages"][2]["tool_calls"][0]["id"], "a");
                assert_eq!(
                    last["messages"][3],
                    json!({"role":"tool","tool_call_id":"a","content":"yes"})
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn responses_first_and_continue() -> Result<()> {
        round_trip(Protocol::Responses).await
    }
    #[tokio::test]
    async fn claude_fallback_and_continue() -> Result<()> {
        round_trip(Protocol::Claude).await
    }
    #[tokio::test]
    async fn chat_last_and_continue() -> Result<()> {
        round_trip(Protocol::Chat).await
    }

    #[test]
    fn explicit_protocol_never_falls_back() {
        for p in [Protocol::Responses, Protocol::Claude, Protocol::Chat] {
            assert_eq!(Protocol::candidates(p.id()).unwrap(), &[p]);
        }
        assert!(Protocol::candidates("custom").is_err());
        assert_eq!(
            endpoint("https://example.test/proxy/v1/", "/messages"),
            "https://example.test/proxy/v1/messages"
        );
    }
}
