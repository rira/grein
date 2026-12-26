use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpEnvVar {
    pub name: String,
    pub value: String,
}

impl fmt::Debug for AcpEnvVar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcpEnvVar")
            .field("name", &self.name)
            .field("value", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpHttpHeader {
    pub name: String,
    pub value: String,
}

impl fmt::Debug for AcpHttpHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcpHttpHeader")
            .field("name", &self.name)
            .field("value", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AcpMcpCapabilities {
    #[serde(default)]
    pub http: bool,
    #[serde(default)]
    pub sse: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub enum AcpMcpServer {
    Stdio {
        name: String,
        command: String,
        args: Vec<String>,
        env: Vec<AcpEnvVar>,
    },
    Http {
        name: String,
        url: String,
        headers: Vec<AcpHttpHeader>,
    },
    Sse {
        name: String,
        url: String,
        headers: Vec<AcpHttpHeader>,
    },
}

impl fmt::Debug for AcpMcpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stdio {
                name,
                command,
                args,
                env,
            } => f
                .debug_struct("Stdio")
                .field("name", name)
                .field("command", command)
                .field("args", args)
                .field("env", env)
                .finish(),
            Self::Http { name, url, headers } => f
                .debug_struct("Http")
                .field("name", name)
                .field("url", url)
                .field("headers", headers)
                .finish(),
            Self::Sse { name, url, headers } => f
                .debug_struct("Sse")
                .field("name", name)
                .field("url", url)
                .field("headers", headers)
                .finish(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum TaggedMcpServer {
    Http {
        name: String,
        url: String,
        #[serde(default)]
        headers: Vec<AcpHttpHeader>,
    },
    Sse {
        name: String,
        url: String,
        #[serde(default)]
        headers: Vec<AcpHttpHeader>,
    },
}

#[derive(Deserialize)]
struct StdioFields {
    name: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: Vec<AcpEnvVar>,
}

#[derive(Deserialize)]
struct HttpSseFields {
    name: String,
    url: String,
    #[serde(default)]
    headers: Vec<AcpHttpHeader>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum AcpMcpServerWire {
    Tagged(TaggedMcpServer),
    Stdio {
        name: String,
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: Vec<AcpEnvVar>,
    },
}

impl Serialize for AcpMcpServer {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = match self {
            Self::Stdio {
                name,
                command,
                args,
                env,
            } => AcpMcpServerWire::Stdio {
                name: name.clone(),
                command: command.clone(),
                args: args.clone(),
                env: env.clone(),
            },
            Self::Http { name, url, headers } => AcpMcpServerWire::Tagged(TaggedMcpServer::Http {
                name: name.clone(),
                url: url.clone(),
                headers: headers.clone(),
            }),
            Self::Sse { name, url, headers } => AcpMcpServerWire::Tagged(TaggedMcpServer::Sse {
                name: name.clone(),
                url: url.clone(),
                headers: headers.clone(),
            }),
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AcpMcpServer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = serde_json::Value::deserialize(deserializer)?;
        let obj = val
            .as_object()
            .ok_or_else(|| serde::de::Error::custom("expected MCP server object"))?;

        match obj.get("type") {
            None | Some(serde_json::Value::Null) => {
                let s: StdioFields =
                    serde_json::from_value(val).map_err(serde::de::Error::custom)?;
                Ok(Self::Stdio {
                    name: s.name,
                    command: s.command,
                    args: s.args,
                    env: s.env,
                })
            }
            Some(serde_json::Value::String(tag)) => match tag.as_str() {
                "stdio" => {
                    let s: StdioFields =
                        serde_json::from_value(val).map_err(serde::de::Error::custom)?;
                    Ok(Self::Stdio {
                        name: s.name,
                        command: s.command,
                        args: s.args,
                        env: s.env,
                    })
                }
                "http" => {
                    let h: HttpSseFields =
                        serde_json::from_value(val).map_err(serde::de::Error::custom)?;
                    Ok(Self::Http {
                        name: h.name,
                        url: h.url,
                        headers: h.headers,
                    })
                }
                "sse" => {
                    let h: HttpSseFields =
                        serde_json::from_value(val).map_err(serde::de::Error::custom)?;
                    Ok(Self::Sse {
                        name: h.name,
                        url: h.url,
                        headers: h.headers,
                    })
                }
                other => Err(serde::de::Error::custom(format!(
                    "unsupported MCP server type '{other}'"
                ))),
            },
            Some(_) => Err(serde::de::Error::custom(
                "MCP server 'type' must be a string",
            )),
        }
    }
}

/// Filters MCP servers to those supported by the agent's advertised `mcpCapabilities`.
///
/// `Stdio` servers are always supported by ACP v1. When `caps` is `None` (the agent
/// omitted `mcpCapabilities`), `Http` and `Sse` servers are preserved; when `Some(caps)`
/// is present, `Http` and `Sse` require `caps.http` and `caps.sse` respectively.
pub fn filter_supported_mcp_servers(
    servers: &[AcpMcpServer],
    caps: Option<&AcpMcpCapabilities>,
) -> Vec<AcpMcpServer> {
    servers
        .iter()
        .filter(|server| match (server, caps) {
            (AcpMcpServer::Stdio { .. }, _) => true,
            (_, None) => true,
            (AcpMcpServer::Http { .. }, Some(c)) => c.http,
            (AcpMcpServer::Sse { .. }, Some(c)) => c.sse,
        })
        .cloned()
        .collect()
}
