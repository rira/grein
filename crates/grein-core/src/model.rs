use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::remote_group::{GroupTarget, RemoteGroupTarget};

macro_rules! define_id {
    ($name:ident) => {
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            PartialOrd,
            Ord,
            Hash,
            Default,
            Serialize,
            Deserialize,
        )]
        #[repr(transparent)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }
            pub fn new_v7() -> Self {
                Self(Uuid::now_v7())
            }
            pub fn now_v7() -> Self {
                Self(Uuid::now_v7())
            }
        }

        impl std::ops::Deref for $name {
            type Target = Uuid;
            fn deref(&self) -> &Uuid {
                &self.0
            }
        }

        impl From<Uuid> for $name {
            fn from(u: Uuid) -> Self {
                Self(u)
            }
        }

        impl From<$name> for Uuid {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl std::borrow::Borrow<Uuid> for $name {
            fn borrow(&self) -> &Uuid {
                &self.0
            }
        }

        impl PartialEq<Uuid> for $name {
            fn eq(&self, other: &Uuid) -> bool {
                &self.0 == other
            }
        }

        impl PartialEq<$name> for Uuid {
            fn eq(&self, other: &$name) -> bool {
                self == &other.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

define_id!(NodeId);
define_id!(ThreadId);
define_id!(AnchorId);
define_id!(BlackboardEntryId);
define_id!(RaceId);
define_id!(SnapshotId);
define_id!(ReviewItemId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AuthorRole {
    #[default]
    User,
    Assistant,
    System,
    ToolResult,
}

impl AuthorRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::System => "system",
            Self::ToolResult => "tool_result",
        }
    }
}

impl std::fmt::Display for AuthorRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for AuthorRole {
    type Err = crate::error::CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "user" => Ok(Self::User),
            "assistant" => Ok(Self::Assistant),
            "system" => Ok(Self::System),
            "tool_result" => Ok(Self::ToolResult),
            other => Err(crate::error::CoreError::Serialization(
                serde::de::Error::custom(format!("Unknown author role: {other}")),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    pub level: u8,
    pub title: String,
    pub slug: String,
    pub line_number: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationNode {
    pub id: NodeId,
    pub parent_id: Option<NodeId>,
    pub role: AuthorRole,
    pub content: String,
}

impl ConversationNode {
    pub fn new(
        id: impl Into<NodeId>,
        parent_id: Option<impl Into<NodeId>>,
        role: AuthorRole,
        content: String,
    ) -> Self {
        Self {
            id: id.into(),
            parent_id: parent_id.map(Into::into),
            role,
            content,
        }
    }

    pub fn new_root(role: AuthorRole, content: impl Into<String>) -> Self {
        Self::new(NodeId::new(), None::<NodeId>, role, content.into())
    }

    pub fn id(&self) -> NodeId {
        self.id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeHeader {
    pub id: NodeId,
    pub parent_id: Option<NodeId>,
    pub role: AuthorRole,
    pub created_at: i64,
    pub is_internal_root: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThreadStatus {
    Streaming,
    Executing,
    PermissionRequired,
    AwaitingInput,
    #[default]
    Idle,
    Error,
}

pub type ThreadLifecycleState = ThreadStatus;
pub type ThreadState = ThreadStatus;

impl ThreadStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Streaming => "streaming",
            Self::Executing => "executing",
            Self::PermissionRequired => "permission_required",
            Self::AwaitingInput => "awaiting_input",
            Self::Idle => "idle",
            Self::Error => "error",
        }
    }
}

impl std::fmt::Display for ThreadStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for ThreadStatus {
    type Err = crate::error::CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "streaming" => Ok(Self::Streaming),
            "executing" => Ok(Self::Executing),
            "permission_required" => Ok(Self::PermissionRequired),
            "awaiting_input" => Ok(Self::AwaitingInput),
            "idle" => Ok(Self::Idle),
            "error" => Ok(Self::Error),
            other => Err(crate::error::CoreError::Serialization(
                serde::de::Error::custom(format!("Unknown thread status: {other}")),
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadKind {
    #[default]
    Agent,
    Terminal,
    Group,
}

impl ThreadKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Terminal => "terminal",
            Self::Group => "group",
        }
    }

    pub fn is_group(&self) -> bool {
        matches!(self, Self::Group)
    }
}

impl std::fmt::Display for ThreadKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for ThreadKind {
    type Err = crate::error::CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "agent" => Ok(Self::Agent),
            "terminal" => Ok(Self::Terminal),
            "group" => Ok(Self::Group),
            other => Err(crate::error::CoreError::Serialization(
                serde::de::Error::custom(format!("Unknown thread kind: {other}")),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    pub parent_node_id: NodeId,
    pub head_node_id: NodeId,
    pub anchor_id: AnchorId,
    pub active_leaf_id: NodeId,
    pub leaf_node_id: NodeId,
    pub status: ThreadStatus,
    pub state: ThreadLifecycleState,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub acp_session_id: Option<String>,
    #[serde(default)]
    pub merged: bool,
    #[serde(default)]
    pub parent_thread_id: Option<ThreadId>,
    #[serde(default)]
    pub kind: ThreadKind,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub custom_name: Option<String>,
    #[serde(default)]
    pub agent_provider: Option<String>,
    #[serde(default)]
    pub workspace_root: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_target: Option<RemoteGroupTarget>,
}

impl Thread {
    pub fn new(
        id: impl Into<ThreadId>,
        parent_node_id: impl Into<NodeId>,
        anchor_id: impl Into<AnchorId>,
        active_leaf_id: impl Into<NodeId>,
        status: ThreadStatus,
    ) -> Self {
        let p = parent_node_id.into();
        let a = active_leaf_id.into();
        Self {
            id: id.into(),
            parent_node_id: p,
            head_node_id: p,
            anchor_id: anchor_id.into(),
            active_leaf_id: a,
            leaf_node_id: a,
            status,
            state: status,
            title: String::new(),
            acp_session_id: None,
            merged: false,
            parent_thread_id: None,
            kind: ThreadKind::default(),
            cwd: None,
            custom_name: None,
            agent_provider: None,
            workspace_root: None,
            profile_id: None,
            remote_target: None,
        }
    }

    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    #[must_use]
    pub fn with_kind(mut self, kind: ThreadKind) -> Self {
        self.kind = kind;
        self
    }

    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<String>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    #[must_use]
    pub fn with_custom_name(mut self, custom_name: Option<String>) -> Self {
        self.custom_name = custom_name;
        self
    }

    #[must_use]
    pub fn with_agent_provider(mut self, provider: impl Into<String>) -> Self {
        self.agent_provider = Some(provider.into());
        self
    }

    #[must_use]
    pub fn with_workspace_root(mut self, workspace_root: impl Into<String>) -> Self {
        self.workspace_root = Some(workspace_root.into());
        self
    }

    #[must_use]
    pub fn with_profile_id(mut self, profile_id: impl Into<String>) -> Self {
        self.profile_id = Some(profile_id.into());
        self
    }

    #[must_use]
    pub fn with_remote_target(mut self, remote_target: RemoteGroupTarget) -> Self {
        self.remote_target = Some(remote_target);
        self
    }

    pub fn set_root_node(&mut self, root_id: impl Into<NodeId>) {
        let id = root_id.into();
        self.parent_node_id = id;
        self.head_node_id = id;
    }

    pub fn set_active_leaf(&mut self, leaf_id: impl Into<NodeId>) {
        let id = leaf_id.into();
        self.active_leaf_id = id;
        self.leaf_node_id = id;
    }

    pub fn set_status(&mut self, status: ThreadStatus) {
        self.status = status;
        self.state = status;
    }

    pub fn id(&self) -> ThreadId {
        self.id
    }

    pub fn parent_node_id(&self) -> NodeId {
        self.parent_node_id
    }

    pub fn head_node_id(&self) -> NodeId {
        self.head_node_id
    }

    pub fn anchor_id(&self) -> AnchorId {
        self.anchor_id
    }

    pub fn active_leaf_id(&self) -> NodeId {
        self.active_leaf_id
    }

    pub fn leaf_node_id(&self) -> NodeId {
        self.leaf_node_id
    }

    pub fn status(&self) -> ThreadStatus {
        self.status
    }

    pub fn state(&self) -> ThreadStatus {
        self.state
    }

    pub fn kind(&self) -> ThreadKind {
        self.kind
    }

    pub fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }

    pub fn agent_provider(&self) -> Option<&str> {
        self.agent_provider.as_deref()
    }

    pub fn workspace_root(&self) -> Option<&str> {
        self.workspace_root.as_deref()
    }

    pub fn profile_id(&self) -> Option<&str> {
        self.profile_id.as_deref()
    }

    pub fn remote_target(&self) -> Option<&RemoteGroupTarget> {
        self.remote_target.as_ref()
    }

    pub fn group_target(&self) -> GroupTarget {
        match &self.remote_target {
            Some(target) => GroupTarget::Remote(target.clone()),
            None => GroupTarget::Local,
        }
    }
}
