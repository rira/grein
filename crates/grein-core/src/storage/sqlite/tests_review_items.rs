use crate::error::CoreError;
use crate::model::{Anchor, AnchorId, AuthorRole, ConversationNode, NodeId, ReviewItemId};
use crate::port::outbound::ReviewInboxRepository;
use crate::review_inbox::{
    ResolveReviewItemInput, ReviewInboxFilter, ReviewItemKind, ReviewItemPriority,
    ReviewItemStatus, UpdateReviewItemInput, UpsertReviewItemInput,
};
use crate::storage::sqlite::SqliteStorage;

fn seed_thread(storage: &SqliteStorage) -> crate::model::ThreadId {
    let root = ConversationNode::new(
        NodeId::new_v7(),
        None::<NodeId>,
        AuthorRole::System,
        "".into(),
    );
    storage.insert_node(&root).expect("insert root");
    let anchor_id = AnchorId::new_v7();
    storage
        .insert_anchor(
            &anchor_id.0,
            &Anchor {
                level: 1,
                title: "Main".to_string(),
                slug: "main".to_string(),
                line_number: 1,
            },
        )
        .expect("insert anchor");
    storage
        .create_thread_with_title(root.id, anchor_id, "Main")
        .expect("create thread")
}

#[test]
fn upsert_by_dedupe_key_is_idempotent_and_preserves_id_and_created_at() {
    let storage = SqliteStorage::in_memory().expect("in-memory storage");
    let repo: &dyn ReviewInboxRepository = &storage;

    let first = repo
        .upsert_review_item(&UpsertReviewItemInput {
            kind: ReviewItemKind::Pr,
            title: "Initial PR title".to_string(),
            summary: "First draft".to_string(),
            priority: ReviewItemPriority::Normal,
            target: Some("https://github.com/rira/grein/pull/10".to_string()),
            dedupe_key: Some("pr:rira/grein#10".to_string()),
            workspace_root: Some("/repo/grein".to_string()),
            thread_id: None,
            source_agent: Some("claude".to_string()),
        })
        .expect("first upsert");

    let in_review = repo
        .update_review_item(&UpdateReviewItemInput {
            id: first.id,
            kind: None,
            status: Some(ReviewItemStatus::InReview),
            priority: None,
            title: None,
            summary: None,
            target: None,
            source_agent: None,
        })
        .expect("mark in_review");
    assert_eq!(in_review.status, ReviewItemStatus::InReview);

    let second = repo
        .upsert_review_item(&UpsertReviewItemInput {
            kind: ReviewItemKind::Pr,
            title: "Updated PR title".to_string(),
            summary: "Addressed feedback".to_string(),
            priority: ReviewItemPriority::High,
            target: Some("https://github.com/rira/grein/pull/10".to_string()),
            dedupe_key: Some("pr:rira/grein#10".to_string()),
            workspace_root: Some("/repo/grein".to_string()),
            thread_id: None,
            source_agent: Some("agy".to_string()),
        })
        .expect("second upsert");

    assert_eq!(second.id, first.id);
    assert_eq!(second.created_at_ms, first.created_at_ms);
    assert_eq!(second.status, ReviewItemStatus::InReview);
    assert_eq!(second.title, "Updated PR title");
    assert_eq!(second.summary, "Addressed feedback");
    assert_eq!(second.priority, ReviewItemPriority::High);
    assert_eq!(second.source_agent.as_deref(), Some("agy"));

    let other_workspace = repo
        .upsert_review_item(&UpsertReviewItemInput {
            kind: ReviewItemKind::Pr,
            title: "Same dedupe key in other workspace".to_string(),
            summary: String::new(),
            priority: ReviewItemPriority::Normal,
            target: None,
            dedupe_key: Some("pr:rira/grein#10".to_string()),
            workspace_root: Some("/repo/other".to_string()),
            thread_id: None,
            source_agent: None,
        })
        .expect("other workspace upsert");
    assert_ne!(other_workspace.id, first.id);
}

#[test]
fn update_and_resolve_transitions_and_missing_item_errors() {
    let storage = SqliteStorage::in_memory().expect("in-memory storage");
    let repo: &dyn ReviewInboxRepository = &storage;

    let item = repo
        .upsert_review_item(&UpsertReviewItemInput {
            kind: ReviewItemKind::Decision,
            title: "Choose storage layout".to_string(),
            summary: "Option A vs Option B".to_string(),
            priority: ReviewItemPriority::High,
            target: Some("docs/adr-001.md".to_string()),
            dedupe_key: None,
            workspace_root: Some("/repo".to_string()),
            thread_id: None,
            source_agent: Some("claude".to_string()),
        })
        .expect("upsert");

    let resolved = repo
        .resolve_review_item(&ResolveReviewItemInput {
            id: item.id,
            status: ReviewItemStatus::Approved,
            resolution_note: Some("Proceed with Option A".to_string()),
        })
        .expect("resolve");
    assert_eq!(resolved.status, ReviewItemStatus::Approved);
    assert_eq!(
        resolved.resolution_note.as_deref(),
        Some("Proceed with Option A")
    );
    assert!(resolved.resolved_at_ms.is_some());

    let reopened = repo
        .update_review_item(&UpdateReviewItemInput {
            id: item.id,
            kind: None,
            status: Some(ReviewItemStatus::Pending),
            priority: Some(ReviewItemPriority::Critical),
            title: None,
            summary: None,
            target: None,
            source_agent: None,
        })
        .expect("reopen");
    assert_eq!(reopened.status, ReviewItemStatus::Pending);
    assert_eq!(reopened.priority, ReviewItemPriority::Critical);
    assert_eq!(reopened.resolved_at_ms, None);
    assert_eq!(reopened.resolution_note, None);

    let missing_id = ReviewItemId::new_v7();
    assert_eq!(repo.get_review_item(&missing_id).expect("get"), None);
    let err = repo
        .resolve_review_item(&ResolveReviewItemInput {
            id: missing_id,
            status: ReviewItemStatus::Dismissed,
            resolution_note: None,
        })
        .expect_err("missing item must fail");
    assert!(matches!(err, CoreError::ReviewItemNotFound(_)));
}

#[test]
fn list_filters_orders_by_priority_and_enforces_limit() {
    let storage = SqliteStorage::in_memory().expect("in-memory storage");
    let tid = seed_thread(&storage);
    let repo: &dyn ReviewInboxRepository = &storage;

    let low = repo
        .upsert_review_item(&UpsertReviewItemInput {
            kind: ReviewItemKind::Artifact,
            title: "Low item".to_string(),
            summary: String::new(),
            priority: ReviewItemPriority::Low,
            target: Some("report.md".to_string()),
            dedupe_key: None,
            workspace_root: Some("/ws/a".to_string()),
            thread_id: Some(tid),
            source_agent: None,
        })
        .expect("low");

    let critical = repo
        .upsert_review_item(&UpsertReviewItemInput {
            kind: ReviewItemKind::Blocker,
            title: "Critical blocker".to_string(),
            summary: "Needs immediate action".to_string(),
            priority: ReviewItemPriority::Critical,
            target: None,
            dedupe_key: None,
            workspace_root: Some("/ws/a".to_string()),
            thread_id: Some(tid),
            source_agent: None,
        })
        .expect("critical");

    let dismissed = repo
        .upsert_review_item(&UpsertReviewItemInput {
            kind: ReviewItemKind::Pr,
            title: "Dismissed PR".to_string(),
            summary: String::new(),
            priority: ReviewItemPriority::High,
            target: None,
            dedupe_key: None,
            workspace_root: Some("/ws/a".to_string()),
            thread_id: None,
            source_agent: None,
        })
        .expect("dismissed");
    repo.resolve_review_item(&ResolveReviewItemInput {
        id: dismissed.id,
        status: ReviewItemStatus::Dismissed,
        resolution_note: Some("Superseded".to_string()),
    })
    .expect("resolve dismissed");

    let open = repo
        .list_review_items(&ReviewInboxFilter::default())
        .expect("list open");
    assert_eq!(open.len(), 2);
    assert_eq!(open[0].id, critical.id);
    assert_eq!(open[1].id, low.id);

    let limited = repo
        .list_review_items(&ReviewInboxFilter {
            limit: Some(1),
            ..Default::default()
        })
        .expect("list limited");
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].id, critical.id);

    let all = repo
        .list_review_items(&ReviewInboxFilter {
            include_resolved: true,
            ..Default::default()
        })
        .expect("list all");
    assert_eq!(all.len(), 3);

    let only_dismissed = repo
        .list_review_items(&ReviewInboxFilter {
            status: Some(ReviewItemStatus::Dismissed),
            ..Default::default()
        })
        .expect("list dismissed");
    assert_eq!(only_dismissed.len(), 1);
    assert_eq!(only_dismissed[0].id, dismissed.id);

    let by_thread_and_kind = repo
        .list_review_items(&ReviewInboxFilter {
            thread_id: Some(tid),
            kind: Some(ReviewItemKind::Artifact),
            workspace_root: Some("/ws/a".to_string()),
            ..Default::default()
        })
        .expect("list filtered");
    assert_eq!(by_thread_and_kind.len(), 1);
    assert_eq!(by_thread_and_kind[0].id, low.id);
}

#[test]
fn upsert_rejects_unknown_thread_id() {
    let storage = SqliteStorage::in_memory().expect("in-memory storage");
    let err = storage
        .upsert_review_item(&UpsertReviewItemInput {
            kind: ReviewItemKind::Blocker,
            title: "Missing thread".to_string(),
            summary: String::new(),
            priority: ReviewItemPriority::Normal,
            target: None,
            dedupe_key: None,
            workspace_root: None,
            thread_id: Some(crate::model::ThreadId::new_v7()),
            source_agent: None,
        })
        .expect_err("unknown thread must fail");
    assert!(matches!(err, CoreError::ThreadNotFound(_)));
}

#[test]
fn dedupe_upsert_preserves_optional_fields_when_omitted_on_subsequent_upsert() {
    let storage = SqliteStorage::in_memory().expect("in-memory storage");
    let tid = seed_thread(&storage);
    let repo: &dyn ReviewInboxRepository = &storage;

    let first = repo
        .upsert_review_item(&UpsertReviewItemInput {
            kind: ReviewItemKind::Pr,
            title: "PR #77".to_string(),
            summary: "Initial".to_string(),
            priority: ReviewItemPriority::Normal,
            target: Some("https://github.com/rira/grein/pull/77".to_string()),
            dedupe_key: Some("pr:77".to_string()),
            workspace_root: Some("/repo/grein".to_string()),
            thread_id: Some(tid),
            source_agent: Some("claude".to_string()),
        })
        .expect("first upsert");

    let second = repo
        .upsert_review_item(&UpsertReviewItemInput {
            kind: ReviewItemKind::Pr,
            title: "PR #77 updated".to_string(),
            summary: "Follow-up".to_string(),
            priority: ReviewItemPriority::High,
            target: None,
            dedupe_key: Some("pr:77".to_string()),
            workspace_root: Some("/repo/grein".to_string()),
            thread_id: None,
            source_agent: None,
        })
        .expect("second upsert");

    assert_eq!(second.id, first.id);
    assert_eq!(
        second.target.as_deref(),
        Some("https://github.com/rira/grein/pull/77")
    );
    assert_eq!(second.thread_id, Some(tid));
    assert_eq!(second.source_agent.as_deref(), Some("claude"));
}

#[test]
fn list_sorts_open_items_ahead_of_more_than_200_resolved_items() {
    let storage = SqliteStorage::in_memory().expect("in-memory storage");
    let repo: &dyn ReviewInboxRepository = &storage;

    let open_low = repo
        .upsert_review_item(&UpsertReviewItemInput {
            kind: ReviewItemKind::Artifact,
            title: "Still pending low priority".to_string(),
            summary: String::new(),
            priority: ReviewItemPriority::Low,
            target: None,
            dedupe_key: None,
            workspace_root: Some("/ws/heavy".to_string()),
            thread_id: None,
            source_agent: None,
        })
        .expect("open item");

    for idx in 0..205 {
        let item = repo
            .upsert_review_item(&UpsertReviewItemInput {
                kind: ReviewItemKind::Blocker,
                title: format!("Resolved critical #{idx}"),
                summary: String::new(),
                priority: ReviewItemPriority::Critical,
                target: None,
                dedupe_key: None,
                workspace_root: Some("/ws/heavy".to_string()),
                thread_id: None,
                source_agent: None,
            })
            .expect("resolved seed");
        repo.resolve_review_item(&ResolveReviewItemInput {
            id: item.id,
            status: ReviewItemStatus::Approved,
            resolution_note: Some("done".to_string()),
        })
        .expect("resolve");
    }

    let items = repo
        .list_review_items(&ReviewInboxFilter {
            workspace_root: Some("/ws/heavy".to_string()),
            include_resolved: true,
            limit: Some(200),
            ..Default::default()
        })
        .expect("list include_resolved");

    assert_eq!(items.len(), 200);
    assert_eq!(items[0].id, open_low.id);
    assert_eq!(items[0].status, ReviewItemStatus::Pending);
    assert_eq!(items[1].status, ReviewItemStatus::Approved);
}
