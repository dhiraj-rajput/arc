//! Bounded async-to-OS-thread disk write queue with backpressure and clean shutdown (`F13`, `F14`, `L04`).

use std::sync::Arc;
use std::thread::{self, JoinHandle};

use tokio::sync::{mpsc, oneshot};

use crate::disk::ResumableReceiverFile;
use crate::error::SafetyError;

struct WriteJob {
    file: Arc<ResumableReceiverFile>,
    offset: u64,
    data: Vec<u8>,
    expected_chunk_hash: [u8; 32],
    ack: oneshot::Sender<Result<(), SafetyError>>,
}

/// Completion handle for a queued chunk write.
#[derive(Debug)]
pub struct WriteReceipt {
    rx: oneshot::Receiver<Result<(), SafetyError>>,
}

impl WriteReceipt {
    /// Awaits completion of the queued chunk write on the disk worker thread.
    pub async fn wait(self) -> Result<(), SafetyError> {
        match self.rx.await {
            Ok(res) => res,
            Err(_) => Err(SafetyError::ChannelClosed),
        }
    }
}

/// Bounded `tokio::sync::mpsc` disk write queue feeding a dedicated OS writer thread.
///
/// Bounding queue capacity limits in-flight chunk memory across concurrent transfers (`L04`)
/// and propagates backpressure cleanly when disk writes lag (`F14`).
#[derive(Debug)]
pub struct DiskWriteQueue {
    tx: Option<mpsc::Sender<WriteJob>>,
    worker: Option<JoinHandle<()>>,
    capacity: usize,
}

impl DiskWriteQueue {
    /// Spawns a dedicated OS disk writer thread fed by a bounded `mpsc::channel(capacity.max(1))`.
    pub fn new(capacity: usize) -> Result<Self, SafetyError> {
        let bounded = capacity.max(1);
        let (tx, mut rx) = mpsc::channel::<WriteJob>(bounded);

        let worker = thread::Builder::new()
            .name("arc-disk-writer".to_owned())
            .spawn(move || {
                while let Some(job) = rx.blocking_recv() {
                    let res = job.file.write_verified_chunk(
                        job.offset,
                        &job.data,
                        &job.expected_chunk_hash,
                    );
                    let _ = job.ack.send(res);
                }
            })
            .map_err(|err| SafetyError::WorkerFailure(err.to_string()))?;

        Ok(Self {
            tx: Some(tx),
            worker: Some(worker),
            capacity: bounded,
        })
    }

    /// Returns the bounded channel capacity.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Enqueues a chunk write, applying async backpressure when the queue is full, and returns
    /// a [`WriteReceipt`] without waiting for the OS write itself to complete.
    pub async fn submit_chunk(
        &self,
        file: Arc<ResumableReceiverFile>,
        offset: u64,
        data: Vec<u8>,
        expected_chunk_hash: [u8; 32],
    ) -> Result<WriteReceipt, SafetyError> {
        let tx = self.tx.as_ref().ok_or(SafetyError::ChannelClosed)?;
        let (ack_tx, ack_rx) = oneshot::channel();
        let job = WriteJob {
            file,
            offset,
            data,
            expected_chunk_hash,
            ack: ack_tx,
        };
        tx.send(job).await.map_err(|_| SafetyError::ChannelClosed)?;
        Ok(WriteReceipt { rx: ack_rx })
    }

    /// Submits a chunk write and awaits its completion on the disk writer thread.
    pub async fn write_chunk(
        &self,
        file: Arc<ResumableReceiverFile>,
        offset: u64,
        data: Vec<u8>,
        expected_chunk_hash: [u8; 32],
    ) -> Result<(), SafetyError> {
        let receipt = self
            .submit_chunk(file, offset, data, expected_chunk_hash)
            .await?;
        receipt.wait().await
    }

    /// Closes the queue and waits for the dedicated OS writer thread to drain all pending writes.
    pub async fn shutdown(mut self) -> Result<(), SafetyError> {
        drop(self.tx.take());
        let Some(handle) = self.worker.take() else {
            return Ok(());
        };
        match tokio::task::spawn_blocking(move || handle.join()).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(SafetyError::WorkerFailure(
                "disk writer thread panicked".to_owned(),
            )),
            Err(err) => Err(SafetyError::WorkerFailure(err.to_string())),
        }
    }
}

impl Drop for DiskWriteQueue {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}
