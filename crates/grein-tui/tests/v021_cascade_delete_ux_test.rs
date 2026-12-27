use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;
use grein_tui::app::render_cache::StatusNoticeKind;
use grein_tui::app::{App, AppAction, FocusedPane, ThreadItem, ThreadStore};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, ThreadMeta, TuiEngineEvent, TuiEnginePort,
};
use grein_tui::runner;
use grein_tui::ui::tree::TreeNode;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::{mpsc, Notify};

fn make_thread(id: &str, title: &str) -> ThreadItem {
    ThreadItem {
        id: id.to_string(),
        title: title.to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }
}

fn make_meta(id: &str, parent: Option<&str>, kind: ThreadKind) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        kind,
        ..ThreadMeta::default()
    }
}

fn select_tree_thread(app: &mut App, thread_id: &str) {
    runner::rebuild_tree_nodes(app);
    let idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, TreeNode::Thread(t) if t.id == thread_id))
        .unwrap_or_else(|| panic!("thread {thread_id} not found in tree"));
    app.thread_store.tree.select_index(idx);
    app.set_focus(FocusedPane::Tree);
}

fn render_screen(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| grein_tui::render::render_mut(f, app))
        .unwrap();
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn sole_root_group_delete_modal_shows_descendants_and_reseed_notice_then_queues_delete() {
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "g1".to_string(),
            threads: vec![
                make_thread("g1", "Workspace"),
                make_thread("a1", "Agent 1"),
                make_thread("s1", "Shell 1"),
            ],
            ..ThreadStore::default()
        },
        ..App::default()
    };
    app.thread_store
        .thread_meta
        .insert("g1".to_string(), make_meta("g1", None, ThreadKind::Group));
    app.thread_store.thread_meta.insert(
        "a1".to_string(),
        make_meta("a1", Some("g1"), ThreadKind::Agent),
    );
    app.thread_store.thread_meta.insert(
        "s1".to_string(),
        make_meta("s1", Some("a1"), ThreadKind::Terminal),
    );

    assert!(app.can_delete_thread("g1"));
    select_tree_thread(&mut app, "g1");
    app.handle_key_event(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(app.modals.thread_delete().is_some());

    let screen = render_screen(&mut app, 110, 30);
    assert!(
        screen.contains("2 descendant context(s) under this group will also be deleted."),
        "expected cascade count in delete modal:\n{screen}"
    );
    assert!(
        screen.contains("A fresh default workspace thread will be created."),
        "expected reseed line in delete modal:\n{screen}"
    );

    app.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(app.modals.thread_delete().is_none());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::DeleteThread("g1".to_string()))
    );
    let notice = app.status_notice().expect("expected deleting notice");
    assert_eq!(notice.kind, StatusNoticeKind::Info);
    assert_eq!(notice.text, "Deleting context...");
}

#[test]
fn nested_group_delete_modal_shows_recursive_descendants_and_queues_delete() {
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "g1".to_string(),
            threads: vec![
                make_thread("g1", "Root Group"),
                make_thread("g2", "Sub Group"),
                make_thread("a1", "Nested Agent"),
                make_thread("s1", "Nested Shell"),
                make_thread("a2", "Sibling Agent"),
            ],
            ..ThreadStore::default()
        },
        ..App::default()
    };
    app.thread_store
        .thread_meta
        .insert("g1".to_string(), make_meta("g1", None, ThreadKind::Group));
    app.thread_store.thread_meta.insert(
        "g2".to_string(),
        make_meta("g2", Some("g1"), ThreadKind::Group),
    );
    app.thread_store.thread_meta.insert(
        "a1".to_string(),
        make_meta("a1", Some("g2"), ThreadKind::Agent),
    );
    app.thread_store.thread_meta.insert(
        "s1".to_string(),
        make_meta("s1", Some("a1"), ThreadKind::Terminal),
    );
    app.thread_store.thread_meta.insert(
        "a2".to_string(),
        make_meta("a2", Some("g1"), ThreadKind::Agent),
    );

    assert!(app.can_delete_thread("g2"));
    select_tree_thread(&mut app, "g2");
    app.handle_key_event(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(app.modals.thread_delete().is_some());

    let screen = render_screen(&mut app, 110, 30);
    assert!(
        screen.contains("2 descendant context(s) under this group will also be deleted."),
        "expected recursive descendant count for nested group:\n{screen}"
    );
    assert!(
        !screen.contains("A fresh default workspace thread will be created."),
        "sibling non-group thread remains so reseed line must not appear:\n{screen}"
    );

    app.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::DeleteThread("g2".to_string()))
    );
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Deleting context...")
    );
}

#[test]
fn nested_group_holding_only_non_groups_shows_reseed_notice() {
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "g1".to_string(),
            threads: vec![
                make_thread("g1", "Root Group"),
                make_thread("g2", "Sub Group"),
                make_thread("a1", "Only Agent"),
            ],
            ..ThreadStore::default()
        },
        ..App::default()
    };
    app.thread_store
        .thread_meta
        .insert("g1".to_string(), make_meta("g1", None, ThreadKind::Group));
    app.thread_store.thread_meta.insert(
        "g2".to_string(),
        make_meta("g2", Some("g1"), ThreadKind::Group),
    );
    app.thread_store.thread_meta.insert(
        "a1".to_string(),
        make_meta("a1", Some("g2"), ThreadKind::Agent),
    );

    select_tree_thread(&mut app, "g2");
    app.handle_key_event(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    let screen = render_screen(&mut app, 110, 30);
    assert!(
        screen.contains("1 descendant context(s) under this group will also be deleted."),
        "{screen}"
    );
    assert!(
        screen.contains("A fresh default workspace thread will be created."),
        "{screen}"
    );
}

#[test]
fn last_non_group_thread_delete_is_blocked_pre_modal_and_on_request() {
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "a1".to_string(),
            threads: vec![
                make_thread("g1", "Root Group"),
                make_thread("a1", "Only Agent"),
            ],
            ..ThreadStore::default()
        },
        ..App::default()
    };
    app.thread_store
        .thread_meta
        .insert("g1".to_string(), make_meta("g1", None, ThreadKind::Group));
    app.thread_store.thread_meta.insert(
        "a1".to_string(),
        make_meta("a1", Some("g1"), ThreadKind::Agent),
    );

    assert!(app.can_delete_thread("g1"));
    assert!(!app.can_delete_thread("a1"));

    select_tree_thread(&mut app, "a1");
    app.handle_key_event(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(app.modals.thread_delete().is_none());
    assert!(app.pending_actions.is_empty());
    let notice = app.status_notice().expect("expected error notice");
    assert_eq!(notice.kind, StatusNoticeKind::Error);
    assert_eq!(notice.text, "Cannot delete the only context");

    app.clear_status_notice();
    app.request_delete_thread("a1");
    assert!(app.pending_actions.is_empty());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Cannot delete the only context")
    );
}

#[test]
fn group_pane_renders_error_banner_only_when_status_is_error() {
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "g1".to_string(),
            threads: vec![make_thread("g1", "Ops Group")],
            ..ThreadStore::default()
        },
        ..App::default()
    };
    app.thread_store
        .thread_meta
        .insert("g1".to_string(), make_meta("g1", None, ThreadKind::Group));
    app.thread_store.thread_transcripts.insert(
        "g1".to_string(),
        "Error: old failure\n\nError: Group sync exploded\n\n".to_string(),
    );

    app.thread_store
        .thread_statuses
        .insert("g1".to_string(), "idle".to_string());
    let idle_screen = render_screen(&mut app, 110, 26);
    assert!(
        !idle_screen.contains("Group sync exploded"),
        "idle group must not display error banner:\n{idle_screen}"
    );

    app.thread_store
        .thread_statuses
        .insert("g1".to_string(), "error".to_string());
    let err_screen = render_screen(&mut app, 110, 26);
    assert!(
        err_screen.contains("⚠ Error: Group sync exploded"),
        "error group must render latest error banner:\n{err_screen}"
    );
    assert!(
        !err_screen.contains("old failure"),
        "banner must show the latest non-empty error line:\n{err_screen}"
    );
    let banner_row = err_screen
        .lines()
        .position(|l| l.contains("⚠ Error: Group sync exploded"))
        .expect("banner row");
    let group_row = err_screen
        .lines()
        .position(|l| l.contains("Group: Ops Group"))
        .expect("group row");
    assert!(
        banner_row < group_row,
        "error banner must render at the top of the Group pane:\n{err_screen}"
    );
}

#[tokio::test]
async fn group_runner_error_sets_status_notice_and_renders_group_banner() {
    struct StubDeleteFailEngine {
        events_tx: Mutex<Option<mpsc::UnboundedSender<TuiEngineEvent>>>,
        delete_called: Arc<Notify>,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for StubDeleteFailEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "g1".to_string(),
                threads: vec![HydratedThread {
                    id: "g1".to_string(),
                    title: "Broken Group".to_string(),
                    ..HydratedThread::default()
                }],
            })
        }

        async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
            Ok(vec![make_meta("g1", None, ThreadKind::Group)])
        }

        async fn delete_thread(&self, _thread_id: &str) -> Result<String, String> {
            self.delete_called.notify_one();
            Err("Group teardown failed".to_string())
        }

        async fn send_turn(&self, _tid: &str, _prompt: &str) -> io::Result<()> {
            Ok(())
        }

        async fn fork_thread(&self, _tid: &str, _anchor: &str) -> io::Result<String> {
            Ok(String::new())
        }

        async fn merge_thread(&self, _src: &str, _dst: &str) -> io::Result<()> {
            Ok(())
        }

        async fn resolve_permission(&self, _req: &str, _allow: bool) -> io::Result<()> {
            Ok(())
        }

        async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            let (tx, rx) = mpsc::unbounded_channel();
            *self.events_tx.lock().unwrap() = Some(tx);
            Ok(rx)
        }
    }

    let delete_called = Arc::new(Notify::new());
    let engine: Arc<dyn TuiEnginePort> = Arc::new(StubDeleteFailEngine {
        events_tx: Mutex::new(None),
        delete_called: Arc::clone(&delete_called),
    });
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
    let (key_tx, key_rx) = mpsc::unbounded_channel();

    let driver = tokio::spawn(async move {
        let _ = key_tx.send(Event::Key(KeyEvent::new(
            KeyCode::Char('d'),
            KeyModifiers::NONE,
        )));
        let _ = key_tx.send(Event::Key(KeyEvent::new(
            KeyCode::Char('y'),
            KeyModifiers::NONE,
        )));
        delete_called.notified().await;
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = key_tx.send(Event::Key(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )));
    });

    let exit = runner::run_with_engine_events_exit(&mut terminal, App::new(), engine, key_rx)
        .await
        .expect("runner should exit cleanly");
    driver.await.unwrap();
    assert_eq!(exit, grein_tui::TuiExitReason::Quit);

    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    assert!(
        screen.contains("⚠ Error: Group teardown failed"),
        "expected visible Group pane error banner after runner error:\n{screen}"
    );
    let status_row: String = (0..buf.area.width)
        .map(|x| buf[(x, buf.area.height - 1)].symbol())
        .collect();
    assert!(
        status_row.contains("Error: Group teardown failed"),
        "expected visible error status notice on status bar, got: {status_row:?}"
    );
}
