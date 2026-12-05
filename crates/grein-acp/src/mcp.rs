use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpEnvVar {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpHttpHeader {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AcpMcpCapabilities {
    #[serde(default)]
    pub http: bool,
    #[serde(default)]
    pub sse: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

#[derive(Serialize, Deserialize)]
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
        let wire = AcpMcpServerWire::deserialize(deserializer)?;
        Ok(match wire {
            AcpMcpServerWire::Stdio {
                name,
                command,
                args,
                env,
            } => Self::Stdio {
                name,
                command,
                args,
                env,
            },
            AcpMcpServerWire::Tagged(TaggedMcpServer::Http { name, url, headers }) => {
                Self::Http { name, url, headers }
            }
            AcpMcpServerWire::Tagged(TaggedMcpServer::Sse { name, url, headers }) => {
                Self::Sse { name, url, headers }
            }
        })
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
