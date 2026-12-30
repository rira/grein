use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use grein_core::remote_group::{RemoteGroupTarget, RemoteTargetKey};
use tokio::sync::Mutex as AsyncMutex;

use crate::engine::UnixSocketEngineClient;

use super::ssh_provider::SshSocketForwardProvider;
use super::{RemoteError, RemoteTarget, RemoteTransportPort, RemoteTunnelHandle};

struct PooledTunnel {
    tunnel: Box<dyn RemoteTunnelHandle>,
    client: Arc<UnixSocketEngineClient>,
}

type TunnelSlot = Arc<AsyncMutex<Option<PooledTunnel>>>;

#[async_trait]
pub trait RemoteDaemonPoolPort: Send + Sync {
    async fn client_for(
        &self,
        target: &RemoteGroupTarget,
    ) -> Result<Arc<UnixSocketEngineClient>, RemoteError>;

    async fn disconnect(&self, key: &RemoteTargetKey);

    async fn shutdown_all(&self);
}

pub struct SshRemoteDaemonPool {
    transport: Arc<dyn RemoteTransportPort>,
    slots: AsyncMutex<HashMap<RemoteTargetKey, TunnelSlot>>,
}

impl SshRemoteDaemonPool {
    #[must_use]
    pub fn new(transport: Arc<dyn RemoteTransportPort>) -> Self {
        Self {
            transport,
            slots: AsyncMutex::new(HashMap::new()),
        }
    }

    #[must_use]
    pub fn with_ssh() -> Self {
        Self::new(Arc::new(SshSocketForwardProvider::new()))
    }

    async fn slot_for(&self, key: RemoteTargetKey) -> TunnelSlot {
        let mut guard = self.slots.lock().await;
        Arc::clone(
            guard
                .entry(key)
                .or_insert_with(|| Arc::new(AsyncMutex::new(None))),
        )
    }

    async fn is_slot_registered(&self, key: &RemoteTargetKey, slot: &TunnelSlot) -> bool {
        let guard = self.slots.lock().await;
        guard.get(key).is_some_and(|cur| Arc::ptr_eq(cur, slot))
    }

    async fn remove_slot_if_same(&self, key: &RemoteTargetKey, slot: &TunnelSlot) {
        let mut guard = self.slots.lock().await;
        if guard.get(key).is_some_and(|cur| Arc::ptr_eq(cur, slot)) {
            guard.remove(key);
        }
    }

    async fn connect_fresh(
        &self,
        remote_target: &RemoteTarget,
    ) -> Result<PooledTunnel, RemoteError> {
        let mut tunnel = self.transport.open_tunnel(remote_target).await?;
        let client = match UnixSocketEngineClient::connect(tunnel.local_socket_path()).await {
            Ok(client) => Arc::new(client),
            Err(err) => {
                tunnel.shutdown().await;
                return Err(RemoteError::ClientConnect(err.to_string()));
            }
        };
        Ok(PooledTunnel { tunnel, client })
    }
}

#[async_trait]
impl RemoteDaemonPoolPort for SshRemoteDaemonPool {
    async fn client_for(
        &self,
        target: &RemoteGroupTarget,
    ) -> Result<Arc<UnixSocketEngineClient>, RemoteError> {
        let remote_target = RemoteTarget::from_group_target(target)?;
        let key = target.target_key();
        let slot = self.slot_for(key.clone()).await;
        let mut entry = slot.lock().await;

        if !self.is_slot_registered(&key, &slot).await {
            if let Some(mut stale) = entry.take() {
                stale.tunnel.shutdown().await;
            }
            return Err(RemoteError::SshFailed(
                "remote tunnel disconnected before connect".to_string(),
            ));
        }

        if let Some(existing) = entry.as_mut() {
            if existing.tunnel.is_alive() {
                return Ok(Arc::clone(&existing.client));
            }
            if let Some(mut dead) = entry.take() {
                dead.tunnel.shutdown().await;
            }
        }

        let mut pooled = match self.connect_fresh(&remote_target).await {
            Ok(pooled) => pooled,
            Err(err) => {
                self.remove_slot_if_same(&key, &slot).await;
                return Err(err);
            }
        };

        if !self.is_slot_registered(&key, &slot).await {
            pooled.tunnel.shutdown().await;
            return Err(RemoteError::SshFailed(
                "remote tunnel disconnected during connect".to_string(),
            ));
        }

        let client = Arc::clone(&pooled.client);
        *entry = Some(pooled);
        Ok(client)
    }

    async fn disconnect(&self, key: &RemoteTargetKey) {
        let removed = {
            let mut guard = self.slots.lock().await;
            guard.remove(key)
        };
        if let Some(slot) = removed {
            let mut entry = slot.lock().await;
            if let Some(mut pooled) = entry.take() {
                pooled.tunnel.shutdown().await;
            }
        }
    }

    async fn shutdown_all(&self) {
        let drained: Vec<TunnelSlot> = {
            let mut guard = self.slots.lock().await;
            guard.drain().map(|(_, slot)| slot).collect()
        };
        for slot in drained {
            let mut entry = slot.lock().await;
            if let Some(mut pooled) = entry.take() {
                pooled.tunnel.shutdown().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    use super::*;
    use crate::engine::EngineEventPort;

    struct TestTunnel {
        local_socket: PathBuf,
        host: String,
        alive: Arc<AtomicBool>,
        shutdown_count: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl RemoteTunnelHandle for TestTunnel {
        fn local_socket_path(&self) -> &Path {
            &self.local_socket
        }

        fn host(&self) -> &str {
            &self.host
        }

        fn is_alive(&mut self) -> bool {
            self.alive.load(Ordering::SeqCst)
        }

        async fn shutdown(&mut self) {
            self.alive.store(false, Ordering::SeqCst);
            self.shutdown_count.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct TestTransport {
        socket_path: PathBuf,
        open_count: AtomicUsize,
        shutdown_count: Arc<AtomicUsize>,
        alive_flags: Mutex<Vec<Arc<AtomicBool>>>,
    }

    impl TestTransport {
        fn new(socket_path: PathBuf) -> Self {
            Self {
                socket_path,
                open_count: AtomicUsize::new(0),
                shutdown_count: Arc::new(AtomicUsize::new(0)),
                alive_flags: Mutex::new(Vec::new()),
            }
        }

        fn kill_latest(&self) {
            if let Some(flag) = self.alive_flags.lock().expect("lock").last() {
                flag.store(false, Ordering::SeqCst);
            }
        }
    }

    #[async_trait]
    impl RemoteTransportPort for TestTransport {
        async fn open_tunnel(
            &self,
            target: &RemoteTarget,
        ) -> Result<Box<dyn RemoteTunnelHandle>, RemoteError> {
            self.open_count.fetch_add(1, Ordering::SeqCst);
            let alive = Arc::new(AtomicBool::new(true));
            self.alive_flags
                .lock()
                .expect("lock")
                .push(Arc::clone(&alive));
            Ok(Box::new(TestTunnel {
                local_socket: self.socket_path.clone(),
                host: target.ssh_destination(),
                alive,
                shutdown_count: Arc::clone(&self.shutdown_count),
            }))
        }
    }

    fn spawn_ping_daemon(socket_path: &Path) -> tokio::task::JoinHandle<()> {
        let listener = UnixListener::bind(socket_path).expect("bind test unix socket");
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let req: serde_json::Value = serde_json::from_str(&line).expect("json");
                        let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
                        let resp = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "pong": true,
                                "version": env!("CARGO_PKG_VERSION"),
                                "protocol_version": 1,
                                "pid": 1,
                                "started_at": "2026-01-01T00:00:00Z"
                            }
                        });
                        if write
                            .write_all(format!("{resp}\n").as_bytes())
                            .await
                            .is_err()
                            || write.flush().await.is_err()
                        {
                            break;
                        }
                    }
                });
            }
        })
    }

    #[tokio::test]
    async fn pool_deduplicates_tunnels_across_workspace_roots_for_same_target_key() {
        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("daemon.sock");
        let server = spawn_ping_daemon(&sock);
        let transport = Arc::new(TestTransport::new(sock));
        let pool = SshRemoteDaemonPool::new(Arc::clone(&transport) as Arc<dyn RemoteTransportPort>);

        let target_a = RemoteGroupTarget::new("devbox.internal")
            .expect("host")
            .with_user("alice")
            .expect("user")
            .with_port(2222)
            .expect("port")
            .with_remote_workspace_root("/srv/repo-a")
            .expect("root a");
        let target_b = RemoteGroupTarget::new("devbox.internal")
            .expect("host")
            .with_user("alice")
            .expect("user")
            .with_port(2222)
            .expect("port")
            .with_remote_workspace_root("/srv/repo-b")
            .expect("root b");

        let client_a = pool.client_for(&target_a).await.expect("connect a");
        let client_b = pool.client_for(&target_b).await.expect("connect b");

        assert!(Arc::ptr_eq(&client_a, &client_b));
        assert_eq!(transport.open_count.load(Ordering::SeqCst), 1);
        client_a.ping().await.expect("ping through pooled client");

        pool.shutdown_all().await;
        assert_eq!(transport.shutdown_count.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn pool_reconnects_when_existing_tunnel_is_dead() {
        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("reconnect.sock");
        let server = spawn_ping_daemon(&sock);
        let transport = Arc::new(TestTransport::new(sock));
        let pool = SshRemoteDaemonPool::new(Arc::clone(&transport) as Arc<dyn RemoteTransportPort>);
        let target = RemoteGroupTarget::new("devbox.internal").expect("host");

        let first = pool.client_for(&target).await.expect("initial connect");
        transport.kill_latest();
        let second = pool.client_for(&target).await.expect("reconnect");

        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(transport.open_count.load(Ordering::SeqCst), 2);
        assert_eq!(transport.shutdown_count.load(Ordering::SeqCst), 1);
        second.ping().await.expect("ping after reconnect");

        pool.shutdown_all().await;
        assert_eq!(transport.shutdown_count.load(Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn pool_disconnect_and_shutdown_all_clean_up_expected_tunnels() {
        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("multi.sock");
        let server = spawn_ping_daemon(&sock);
        let transport = Arc::new(TestTransport::new(sock));
        let pool = SshRemoteDaemonPool::new(Arc::clone(&transport) as Arc<dyn RemoteTransportPort>);

        let host_a = RemoteGroupTarget::new("box-a.internal").expect("host a");
        let host_b = RemoteGroupTarget::new("box-b.internal").expect("host b");

        let _ = pool.client_for(&host_a).await.expect("connect a");
        let _ = pool.client_for(&host_b).await.expect("connect b");
        assert_eq!(transport.open_count.load(Ordering::SeqCst), 2);

        pool.disconnect(&host_a.target_key()).await;
        assert_eq!(transport.shutdown_count.load(Ordering::SeqCst), 1);

        let _ = pool.client_for(&host_b).await.expect("host b still pooled");
        assert_eq!(transport.open_count.load(Ordering::SeqCst), 2);

        pool.shutdown_all().await;
        assert_eq!(transport.shutdown_count.load(Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn pool_shuts_down_tunnel_when_socket_connect_fails() {
        let temp = tempfile::tempdir().expect("tempdir");
        let missing_sock = temp.path().join("missing.sock");
        let transport = Arc::new(TestTransport::new(missing_sock));
        let pool = SshRemoteDaemonPool::new(Arc::clone(&transport) as Arc<dyn RemoteTransportPort>);
        let target = RemoteGroupTarget::new("devbox.internal").expect("host");

        let err = pool
            .client_for(&target)
            .await
            .err()
            .expect("unreachable socket must fail");

        assert!(matches!(err, RemoteError::ClientConnect(_)));
        assert_eq!(transport.open_count.load(Ordering::SeqCst), 1);
        assert_eq!(transport.shutdown_count.load(Ordering::SeqCst), 1);
        assert!(pool.slots.lock().await.is_empty());
    }

    #[tokio::test]
    async fn pool_removes_empty_slot_when_open_tunnel_fails() {
        struct FailingTransport;

        #[async_trait]
        impl RemoteTransportPort for FailingTransport {
            async fn open_tunnel(
                &self,
                _target: &RemoteTarget,
            ) -> Result<Box<dyn RemoteTunnelHandle>, RemoteError> {
                Err(RemoteError::SshFailed("connection refused".to_string()))
            }
        }

        let pool = SshRemoteDaemonPool::new(Arc::new(FailingTransport));
        let target = RemoteGroupTarget::new("down.internal").expect("host");

        let err = pool
            .client_for(&target)
            .await
            .err()
            .expect("open_tunnel failure must propagate");

        assert!(matches!(err, RemoteError::SshFailed(_)));
        assert!(pool.slots.lock().await.is_empty());
    }

    #[tokio::test]
    async fn pool_shuts_down_orphaned_tunnel_when_disconnected_mid_connect() {
        struct GatedTransport {
            inner: TestTransport,
            entered: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
        }

        #[async_trait]
        impl RemoteTransportPort for GatedTransport {
            async fn open_tunnel(
                &self,
                target: &RemoteTarget,
            ) -> Result<Box<dyn RemoteTunnelHandle>, RemoteError> {
                self.entered.notify_one();
                self.release.notified().await;
                self.inner.open_tunnel(target).await
            }
        }

        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("gated.sock");
        let server = spawn_ping_daemon(&sock);
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let transport = Arc::new(GatedTransport {
            inner: TestTransport::new(sock),
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        });
        let pool = Arc::new(SshRemoteDaemonPool::new(
            Arc::clone(&transport) as Arc<dyn RemoteTransportPort>
        ));
        let target = RemoteGroupTarget::new("race.internal").expect("host");

        let connect_pool = Arc::clone(&pool);
        let connect_target = target.clone();
        let connect_task =
            tokio::spawn(async move { connect_pool.client_for(&connect_target).await });

        entered.notified().await;
        let disconnect_pool = Arc::clone(&pool);
        let key = target.target_key();
        let disconnect_task = tokio::spawn(async move {
            disconnect_pool.disconnect(&key).await;
        });
        tokio::task::yield_now().await;
        release.notify_one();

        let connect_res = connect_task.await.expect("connect join");
        disconnect_task.await.expect("disconnect join");

        assert!(connect_res.is_err());
        assert_eq!(transport.inner.open_count.load(Ordering::SeqCst), 1);
        assert_eq!(transport.inner.shutdown_count.load(Ordering::SeqCst), 1);
        assert!(pool.slots.lock().await.is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn pool_concurrent_connect_same_key_opens_single_tunnel_without_leaks() {
        struct SlowTransport {
            inner: TestTransport,
        }

        #[async_trait]
        impl RemoteTransportPort for SlowTransport {
            async fn open_tunnel(
                &self,
                target: &RemoteTarget,
            ) -> Result<Box<dyn RemoteTunnelHandle>, RemoteError> {
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                self.inner.open_tunnel(target).await
            }
        }

        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("concurrent.sock");
        let server = spawn_ping_daemon(&sock);
        let transport = Arc::new(SlowTransport {
            inner: TestTransport::new(sock),
        });
        let pool = Arc::new(SshRemoteDaemonPool::new(
            Arc::clone(&transport) as Arc<dyn RemoteTransportPort>
        ));
        let target = RemoteGroupTarget::new("devbox.internal")
            .expect("host")
            .with_user("alice")
            .expect("user")
            .with_port(2222)
            .expect("port");

        let (c1, c2, c3) = tokio::join!(
            pool.client_for(&target),
            pool.client_for(&target),
            pool.client_for(&target)
        );
        let c1 = c1.expect("c1");
        let c2 = c2.expect("c2");
        let c3 = c3.expect("c3");

        assert!(Arc::ptr_eq(&c1, &c2));
        assert!(Arc::ptr_eq(&c2, &c3));
        assert_eq!(transport.inner.open_count.load(Ordering::SeqCst), 1);
        assert_eq!(transport.inner.shutdown_count.load(Ordering::SeqCst), 0);

        pool.shutdown_all().await;
        assert_eq!(transport.inner.shutdown_count.load(Ordering::SeqCst), 1);
        server.abort();
    }
}
