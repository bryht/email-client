//! 通过 HTTP 直连 OpenAI 兼容接口（`/chat/completions`）。
//!
//! 一个适配器覆盖大多数服务：OpenAI、DeepSeek、OpenRouter、Google Gemini、通义千问、Kimi，
//! 以及本机的 Ollama、LM Studio 等。用户自带 API 密钥，按量计费，与服务商直接结算。
//!
//! 与 CLI 方式相比，这里只发出一次文本补全请求，模型没有任何工具可用；
//! 邮件内容只在请求正文中，并沿用同样的分隔符与输出校验。
//! API 密钥只放在请求头里，不会发往未加密的远程地址。

use crate::Backend;
use crate::error::AiError;
use crate::parse::extract_json;
use crate::prompt::Prompt;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::time::Duration;

/// 一个 API 连接的配置。
#[derive(Debug, Clone)]
pub struct ApiConfig {
    /// 接口地址，例如 `https://api.openai.com/v1`。也可直接给出完整的 `.../chat/completions`。
    pub base_url: String,
    pub model: String,
    /// 本机服务可以不需要密钥。
    pub api_key: Option<String>,
    pub timeout: Duration,
    /// 显示名称，例如 `DeepSeek`；为空时用接口的主机名。
    pub provider: Option<String>,
}

impl ApiConfig {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            model: model.into(),
            api_key: None,
            timeout: Duration::from_secs(180),
            provider: None,
        }
    }
}

/// 地址的协议与主机名。
fn split_url(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    Some((scheme, host))
}

/// 主机名，用于显示。
pub fn url_host(url: &str) -> Option<String> {
    split_url(url.trim())
        .map(|(_, h)| h.to_ascii_lowercase())
        .filter(|h| !h.is_empty())
}

/// 地址是否指向这台电脑（来信内容不离开本机）。
pub fn is_loopback(url: &str) -> bool {
    url_host(url).is_some_and(|h| {
        h == "localhost"
            || h.ends_with(".localhost")
            || h == "::1"
            || h.parse::<std::net::Ipv4Addr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

/// 通过 OpenAI 兼容接口调用模型的后端。
#[derive(Debug, Clone)]
pub struct ApiBackend {
    config: ApiConfig,
    endpoint: String,
    name: String,
}

impl ApiBackend {
    pub fn new(config: ApiConfig) -> Result<Self, AiError> {
        let base = config.base_url.trim();
        let Some((scheme, host)) = split_url(base) else {
            return Err(AiError::Config(
                mail_core::i18n::tr(
                    "接口地址应以 https:// 开头，例如 https://api.openai.com/v1",
                    "The base URL must start with https://, for example https://api.openai.com/v1",
                )
                .into(),
            ));
        };
        let scheme = scheme.to_ascii_lowercase();
        if host.is_empty() || !matches!(scheme.as_str(), "http" | "https") {
            return Err(AiError::Config(
                mail_core::i18n::tr(
                    "接口地址应以 https:// 开头，例如 https://api.openai.com/v1",
                    "The base URL must start with https://, for example https://api.openai.com/v1",
                )
                .into(),
            ));
        }
        if scheme == "http" && !is_loopback(base) {
            return Err(AiError::Config(
                mail_core::i18n::tr("远程接口必须使用 https://，以免来信内容和 API 密钥以明文传输", "Remote APIs must use https:// so your mail and API key aren't sent in plain text").into(),
            ));
        }
        if config.model.trim().is_empty() {
            return Err(AiError::Config(
                mail_core::i18n::tr("请填写模型名称", "Enter a model name").into(),
            ));
        }
        let trimmed = base.trim_end_matches('/');
        let endpoint = if trimmed.ends_with("/chat/completions") {
            trimmed.to_string()
        } else {
            format!("{trimmed}/chat/completions")
        };
        let provider = config
            .provider
            .clone()
            .filter(|p| !p.trim().is_empty())
            .or_else(|| url_host(base))
            .unwrap_or_default();
        let name = format!("{provider} ({})", config.model.trim());
        Ok(Self {
            config,
            endpoint,
            name,
        })
    }

    pub fn config(&self) -> &ApiConfig {
        &self.config
    }

    /// 实际请求的地址。
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// 请求正文。单独拆出，便于检查。
    pub fn request_body(&self, prompt: &Prompt, stream: bool, json_mode: bool) -> Value {
        let mut body = json!({
            "model": self.config.model.trim(),
            "messages": [
                { "role": "system", "content": prompt.system },
                { "role": "user", "content": prompt.user },
            ],
            "stream": stream,
        });
        if json_mode {
            // 提示词里已写明 JSON Schema；这里只要求输出 JSON 对象，兼容面最广。
            body["response_format"] = json!({ "type": "json_object" });
        }
        body
    }

    fn agent(&self) -> ureq::Agent {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(self.config.timeout))
            .build()
            .into()
    }

    /// 发出请求，返回成功的响应。部分服务不支持 `response_format`，
    /// 收到 400 时去掉它再试一次。
    fn send(
        &self,
        prompt: &Prompt,
        stream: bool,
    ) -> Result<ureq::http::Response<ureq::Body>, AiError> {
        let agent = self.agent();
        let mut last = None;
        for json_mode in [true, false] {
            let mut req = agent
                .post(&self.endpoint)
                .header("Content-Type", "application/json")
                .header(
                    "Accept",
                    if stream {
                        "text/event-stream"
                    } else {
                        "application/json"
                    },
                );
            if let Some(key) = self
                .config
                .api_key
                .as_deref()
                .filter(|k| !k.trim().is_empty())
            {
                req = req.header("Authorization", format!("Bearer {}", key.trim()));
            }
            let body = self.request_body(prompt, stream, json_mode);
            let mut resp = req.send_json(&body).map_err(|e| self.network_error(e))?;
            let status = resp.status().as_u16();
            if (200..300).contains(&status) {
                return Ok(resp);
            }
            let text = resp.body_mut().read_to_string().unwrap_or_default();
            let err = self.http_error(status, &text);
            if status != 400 || !json_mode {
                return Err(err);
            }
            last = Some(err);
        }
        Err(last.expect("at least one attempt"))
    }

    fn network_error(&self, e: ureq::Error) -> AiError {
        match e {
            ureq::Error::Timeout(_) => AiError::Timeout {
                tool: self.name.clone(),
                timeout: self.config.timeout,
            },
            other => AiError::Network {
                tool: self.name.clone(),
                detail: other.to_string(),
            },
        }
    }

    fn http_error(&self, status: u16, body: &str) -> AiError {
        let message = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| error_message(&v))
            .unwrap_or_else(|| body.trim().chars().take(300).collect());
        let hint = match status {
            401 | 403 => mail_core::i18n::tr(
                "API 密钥无效或没有权限",
                "The API key is invalid or lacks permission",
            ),
            404 => mail_core::i18n::tr(
                "接口地址或模型名称不对",
                "The base URL or model name is wrong",
            ),
            429 => mail_core::i18n::tr(
                "请求太频繁或额度已用完",
                "Too many requests, or the quota is used up",
            ),
            _ => "",
        };
        let detail = match (hint.is_empty(), message.is_empty()) {
            (true, _) => message,
            (false, true) => hint.to_string(),
            (false, false) => format!("{hint}：{message}"),
        };
        AiError::Http {
            tool: self.name.clone(),
            status,
            detail,
        }
    }

    fn parse_response(&self, text: &str) -> Result<Value, AiError> {
        let v: Value = serde_json::from_str(text).map_err(|_| {
            AiError::InvalidOutput(
                mail_core::i18n::tr("接口返回的不是 JSON", "The API did not return JSON").into(),
            )
        })?;
        if let Some(message) = error_message(&v) {
            return Err(AiError::Http {
                tool: self.name.clone(),
                status: 200,
                detail: message,
            });
        }
        let content = v["choices"][0]["message"]["content"]
            .as_str()
            .ok_or_else(|| {
                AiError::InvalidOutput(
                    mail_core::i18n::tr(
                        "接口返回中没有回复内容",
                        "The API response has no reply content",
                    )
                    .into(),
                )
            })?;
        extract_json(content)
    }
}

fn error_message(v: &Value) -> Option<String> {
    let err = v.get("error")?;
    err.get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| err.as_str().map(str::to_string))
}

/// 把 Server-Sent Events 中的增量拼成已生成的文本。
#[derive(Default)]
struct SseStream {
    generated: String,
    done: bool,
    error: Option<String>,
}

impl SseStream {
    /// 输入一行；有新内容时返回 true。
    fn feed_line(&mut self, line: &str) -> bool {
        let Some(data) = line.trim_end_matches(['\r', '\n']).strip_prefix("data:") else {
            return false;
        };
        let data = data.trim();
        if data == "[DONE]" {
            self.done = true;
            return false;
        }
        let Ok(event) = serde_json::from_str::<Value>(data) else {
            return false;
        };
        if let Some(message) = error_message(&event) {
            self.error = Some(message);
            return false;
        }
        match event["choices"][0]["delta"]["content"].as_str() {
            Some(piece) if !piece.is_empty() => {
                self.generated.push_str(piece);
                true
            }
            _ => false,
        }
    }
}

impl Backend for ApiBackend {
    fn name(&self) -> &str {
        &self.name
    }

    fn complete(&self, prompt: &Prompt) -> Result<Value, AiError> {
        let mut resp = self.send(prompt, false)?;
        let text = resp
            .body_mut()
            .with_config()
            .limit(16 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| self.network_error(e))?;
        self.parse_response(&text)
    }

    fn complete_streaming(
        &self,
        prompt: &Prompt,
        on_partial: &mut dyn FnMut(&str),
    ) -> Result<Value, AiError> {
        let mut resp = self.send(prompt, true)?;
        let is_sse = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/event-stream"));
        let mut reader = BufReader::new(
            resp.body_mut()
                .with_config()
                .limit(16 * 1024 * 1024)
                .reader(),
        );
        if !is_sse {
            // 服务忽略了 stream 参数，按普通响应处理。
            let mut text = String::new();
            std::io::Read::read_to_string(&mut reader, &mut text).map_err(AiError::Io)?;
            return self.parse_response(&text);
        }
        let mut stream = SseStream::default();
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if stream.feed_line(&line) {
                        on_partial(&stream.generated);
                    }
                    if stream.done {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                    return Err(AiError::Timeout {
                        tool: self.name.clone(),
                        timeout: self.config.timeout,
                    });
                }
                Err(e) => {
                    return Err(AiError::Network {
                        tool: self.name.clone(),
                        detail: e.to_string(),
                    });
                }
            }
        }
        if let Some(message) = stream.error {
            return Err(AiError::Http {
                tool: self.name.clone(),
                status: 200,
                detail: message,
            });
        }
        extract_json(&stream.generated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    fn prompt() -> Prompt {
        Prompt {
            system: "SYSTEM".into(),
            user: "USER".into(),
            schema: json!({"type": "object"}),
        }
    }

    /// 本机的一次性 HTTP 服务：依次用给出的响应回答请求，并把收到的请求交给测试检查。
    fn serve(responses: Vec<String>) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for response in responses {
                let (mut sock, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                // 读完请求头和 Content-Length 指定的正文。
                loop {
                    let n = sock.read(&mut chunk).unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                tx.send(String::from_utf8_lossy(&buf).to_string()).unwrap();
                sock.write_all(response.as_bytes()).unwrap();
            }
        });
        (format!("http://{addr}/v1"), rx)
    }

    fn http(status: &str, content_type: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn backend(url: &str) -> ApiBackend {
        let mut config = ApiConfig::new(url, "test-model");
        config.api_key = Some("sk-test".into());
        ApiBackend::new(config).unwrap()
    }

    #[test]
    fn remote_plain_http_is_refused() {
        let err = ApiBackend::new(ApiConfig::new("http://api.example.com/v1", "m")).unwrap_err();
        assert!(matches!(err, AiError::Config(_)));
        assert!(ApiBackend::new(ApiConfig::new("http://localhost:11434/v1", "m")).is_ok());
        assert!(ApiBackend::new(ApiConfig::new("http://127.0.0.1:1234/v1", "m")).is_ok());
        assert!(ApiBackend::new(ApiConfig::new("ftp://example.com", "m")).is_err());
        assert!(ApiBackend::new(ApiConfig::new("https://api.example.com/v1", " ")).is_err());
    }

    #[test]
    fn endpoint_and_loopback() {
        let b = ApiBackend::new(ApiConfig::new(
            "https://api.deepseek.com/v1/",
            "deepseek-chat",
        ))
        .unwrap();
        assert_eq!(b.endpoint(), "https://api.deepseek.com/v1/chat/completions");
        assert_eq!(b.name(), "api.deepseek.com (deepseek-chat)");
        let full = ApiBackend::new(ApiConfig::new(
            "https://example.com/openai/chat/completions",
            "m",
        ))
        .unwrap();
        assert_eq!(
            full.endpoint(),
            "https://example.com/openai/chat/completions"
        );
        assert!(is_loopback("http://localhost:11434/v1"));
        assert!(is_loopback("http://[::1]:8080"));
        assert!(is_loopback("http://user@127.0.0.2/v1"));
        assert!(!is_loopback("https://localhost.example.com/v1"));
        assert!(!is_loopback("https://api.openai.com/v1"));
    }

    #[test]
    fn request_body_separates_rules_from_data() {
        let b = backend("https://api.example.com/v1");
        let body = b.request_body(&prompt(), false, true);
        assert_eq!(body["model"], "test-model");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][0]["content"], "SYSTEM");
        assert_eq!(body["messages"][1]["content"], "USER");
        assert_eq!(body["response_format"]["type"], "json_object");
        assert!(
            b.request_body(&prompt(), true, false)
                .get("response_format")
                .is_none()
        );
    }

    #[test]
    fn completes_with_bearer_key() {
        let reply = json!({"choices": [{"message": {"content": "```json\n{\"x\": 1}\n```"}}]});
        let (url, requests) = serve(vec![http("200 OK", "application/json", &reply.to_string())]);
        let value = backend(&url).complete(&prompt()).unwrap();
        assert_eq!(value, json!({"x": 1}));
        let request = requests.recv().unwrap();
        assert!(request.starts_with("POST /v1/chat/completions "));
        assert!(request.contains("Bearer sk-test"));
        assert!(request.contains("\"USER\""));
    }

    #[test]
    fn retries_without_response_format_on_400() {
        let bad = json!({"error": {"message": "response_format is not supported"}});
        let ok = json!({"choices": [{"message": {"content": "{\"x\": 2}"}}]});
        let (url, requests) = serve(vec![
            http("400 Bad Request", "application/json", &bad.to_string()),
            http("200 OK", "application/json", &ok.to_string()),
        ]);
        assert_eq!(backend(&url).complete(&prompt()).unwrap(), json!({"x": 2}));
        assert!(requests.recv().unwrap().contains("response_format"));
        assert!(!requests.recv().unwrap().contains("response_format"));
    }

    #[test]
    fn reports_bad_key() {
        let bad = json!({"error": {"message": "Incorrect API key provided"}});
        let (url, _requests) = serve(vec![http(
            "401 Unauthorized",
            "application/json",
            &bad.to_string(),
        )]);
        let err = backend(&url).complete(&prompt()).unwrap_err();
        match err {
            AiError::Http { status, detail, .. } => {
                assert_eq!(status, 401);
                assert!(detail.contains("API key is invalid"));
                assert!(detail.contains("Incorrect API key"));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn streams_server_sent_events() {
        let events = [
            json!({"choices": [{"delta": {"role": "assistant"}}]}),
            json!({"choices": [{"delta": {"content": "{\"body\": \"Hi Ma"}}]}),
            json!({"choices": [{"delta": {"content": "ya\"}"}}]}),
        ];
        let mut body: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
        body.push_str("data: [DONE]\n\n");
        let (url, requests) = serve(vec![http("200 OK", "text/event-stream", &body)]);
        let mut seen = Vec::new();
        let value = backend(&url)
            .complete_streaming(&prompt(), &mut |s| seen.push(s.to_string()))
            .unwrap();
        assert_eq!(value, json!({"body": "Hi Maya"}));
        assert_eq!(
            crate::partial_string_field(&seen[0], "body").as_deref(),
            Some("Hi Ma")
        );
        let request = requests.recv().unwrap();
        let (_, sent) = request.split_once("\r\n\r\n").unwrap();
        let sent: Value = serde_json::from_str(sent).unwrap();
        assert_eq!(sent["stream"], true);
    }
}
