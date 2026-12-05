use std::collections::HashMap;
use std::path::Path;

use rusqlite::{params, TransactionBehavior};

use crate::error::Result;
use crate::model::{
    Anchor, AnchorId, AuthorRole, ConversationNode, Thread, ThreadId, ThreadKind, ThreadStatus,
};

use super::nodes::insert_node_with_conn;
use super::threads::insert_thread_with_conn;
use super::SqliteStorage;

struct LegacyRootRow {
    id: String,
    cwd: Option<String>,
    workspace_root: Option<String>,
    profile_id: Option<String>,
}

fn normalized_opt(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn slugify_title(title: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "workspace".to_string()
    } else {
        trimmed
    }
}

fn root_title_for_workspace(ws_root: Option<&str>) -> String {
    ws_root
        .and_then(|raw| {
            Path::new(raw)
                .file_name()
                .map(|n| n.to_string_lossy().trim().to_string())
                .filter(|n| !n.is_empty())
        })
        .unwrap_or_else(|| "Workspace".to_string())
}

impl SqliteStorage {
    pub fn migrate_legacy_root_threads_to_profile_roots(
        &self,
        default_profile_id: &str,
    ) -> Result<usize> {
        let fallback_profile = if default_profile_id.trim().is_empty() {
            "default".to_string()
        } else {
            default_profile_id.trim().to_ascii_lowercase()
        };

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let legacy_rows: Vec<LegacyRootRow> = {
            let mut stmt = tx.prepare(
                "SELECT id, cwd, workspace_root, profile_id
                 FROM threads
                 WHERE (parent_thread_id IS NULL OR trim(parent_thread_id) = '')
                   AND lower(kind) != 'group'
                 ORDER BY created_at ASC, rowid ASC",
            )?;
            let mapped = stmt.query_map([], |row| {
                Ok(LegacyRootRow {
                    id: row.get(0)?,
                    cwd: row.get(1)?,
                    workspace_root: row.get(2)?,
                    profile_id: row.get(3)?,
                })
            })?;
            let mut out = Vec::new();
            for row in mapped {
                out.push(row?);
            }
            out
        };

        if legacy_rows.is_empty() {
            return Ok(0);
        }

        let mut existing_groups: HashMap<(String, String), String> = {
            let mut stmt = tx.prepare(
                "SELECT id, cwd, workspace_root, profile_id
                 FROM threads
                 WHERE (parent_thread_id IS NULL OR trim(parent_thread_id) = '')
                   AND lower(kind) = 'group'
                 ORDER BY created_at ASC, rowid ASC",
            )?;
            let mapped = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })?;
            let mut map = HashMap::new();
            for row in mapped {
                let (id, cwd, ws_root, prof) = row?;
                let effective_ws = normalized_opt(ws_root)
                    .or_else(|| normalized_opt(cwd))
                    .unwrap_or_default();
                let effective_prof = normalized_opt(prof)
                    .map(|p| p.to_ascii_lowercase())
                    .unwrap_or_else(|| fallback_profile.clone());
                map.entry((effective_ws, effective_prof)).or_insert(id);
            }
            map
        };

        let mut migrated = 0usize;
        for row in legacy_rows {
            let ws_root = normalized_opt(row.workspace_root).or_else(|| normalized_opt(row.cwd));
            let ws_key = ws_root.clone().unwrap_or_default();
            let prof = normalized_opt(row.profile_id)
                .map(|p| p.to_ascii_lowercase())
                .unwrap_or_else(|| fallback_profile.clone());

            let group_id = match existing_groups.get(&(ws_key.clone(), prof.clone())) {
                Some(id) => id.clone(),
                None => {
                    let root_node = ConversationNode::new_root(AuthorRole::System, "");
                    insert_node_with_conn(&tx, &root_node)?;

                    let title = root_title_for_workspace(ws_root.as_deref());
                    let anchor_id = AnchorId::new_v7();
                    let anchor = Anchor {
                        level: 1,
                        title: title.clone(),
                        slug: slugify_title(&title),
                        line_number: 1,
                    };
                    tx.execute(
                        "INSERT INTO anchors (id, level, title, slug, line_number, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            anchor_id.to_string(),
                            anchor.level,
                            anchor.title,
                            anchor.slug,
                            anchor.line_number,
                            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0),
                        ],
                    )?;

                    let mut group = Thread::new(
                        ThreadId::new_v7(),
                        root_node.id,
                        anchor_id,
                        root_node.id,
                        ThreadStatus::Idle,
                    )
                    .with_title(title)
                    .with_kind(ThreadKind::Group)
                    .with_profile_id(prof.clone());
                    if let Some(ref ws) = ws_root {
                        group.workspace_root = Some(ws.clone());
                    }
                    insert_thread_with_conn(&tx, &group)?;

                    let new_id = group.id.to_string();
                    existing_groups.insert((ws_key, prof.clone()), new_id.clone());
                    new_id
                }
            };

            tx.execute(
                "UPDATE threads
                 SET parent_thread_id = ?2,
                     workspace_root = COALESCE(NULLIF(trim(workspace_root), ''), ?3),
                     profile_id = COALESCE(NULLIF(trim(profile_id), ''), ?4)
                 WHERE id = ?1",
                params![row.id, group_id, ws_root, prof],
            )?;
            migrated += 1;
        }

        tx.commit()?;
        Ok(migrated)
    }
}
