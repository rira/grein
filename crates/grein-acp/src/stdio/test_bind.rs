use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc;

use super::lock;
use super::protocol::{JsonRpcMessage, StdioRunnerError};
use super::JsonRpcTransport;

pub(crate) const DEFAULT_CHANNEL_CAPACITY: usize = 32;

pub(crate) struct InMemoryJsonRpcTransport {
    outgoing_tx: Mutex<Option<mpsc::Sender<JsonRpcMessage>>>,
    incoming_rx: Mutex<Option<mpsc::Receiver<JsonRpcMessage>>>,
    running: Arc<AtomicBool>,
}

impl InMemoryJsonRpcTransport {
    pub(crate) fn channel_pair() -> (
        Self,
        mpsc::Receiver<JsonRpcMessage>,
        mpsc::Sender<JsonRpcMessage>,
    ) {
        Self::with_capacity(DEFAULT_CHANNEL_CAPACITY, DEFAULT_CHANNEL_CAPACITY)
    }

    pub(crate) fn with_capacity(
        out_cap: usize,
        in_cap: usize,
    ) -> (
        Self,
        mpsc::Receiver<JsonRpcMessage>,
        mpsc::Sender<JsonRpcMessage>,
    ) {
        let (out_tx, out_rx) = mpsc::channel(out_cap);
        let (in_tx, in_rx) = mpsc::channel(in_cap);
        let transport = Self {
            outgoing_tx: Mutex::new(Some(out_tx)),
            incoming_rx: Mutex::new(Some(in_rx)),
            running: Arc::new(AtomicBool::new(true)),
        };
        (transport, out_rx, in_tx)
    }
}

#[async_trait]
impl JsonRpcTransport for InMemoryJsonRpcTransport {
    fn sender(&self) -> Option<mpsc::Sender<JsonRpcMessage>> {
        lock(&self.outgoing_tx).clone()
    }

    fn take_incoming(&mut self) -> Option<mpsc::Receiver<JsonRpcMessage>> {
        lock(&self.incoming_rx).take()
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn terminate(&self, _timeout_dur: Duration) -> Result<(), StdioRunnerError> {
        self.running.store(false, Ordering::SeqCst);
        lock(&self.outgoing_tx).take();
        Ok(())
    }
}
