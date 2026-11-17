use std::path::PathBuf;

use rigor_core::AuditReceipt;
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};

enum AuditCommand {
    Write(AuditReceipt),
    Flush(oneshot::Sender<()>),
}

/// Async non-blocking JSONL audit receipt writer.
#[derive(Clone)]
pub struct AuditLogger {
    tx: mpsc::Sender<AuditCommand>,
}

impl AuditLogger {
    /// Spawns a background writer task appending one JSON line per `AuditReceipt` to `path`.
    pub fn spawn(path: PathBuf) -> Self {
        let (tx, mut rx) = mpsc::channel::<AuditCommand>(1024);

        tokio::spawn(async move {
            let mut file: Option<tokio::fs::File> = None;

            while let Some(cmd) = rx.recv().await {
                match cmd {
                    AuditCommand::Write(receipt) => {
                        if file.is_none() {
                            if let Some(parent) =
                                path.parent().filter(|p| !p.as_os_str().is_empty())
                            {
                                if let Err(err) = tokio::fs::create_dir_all(parent).await {
                                    tracing::error!(
                                        path = %path.display(),
                                        error = %err,
                                        "failed to create audit log directory"
                                    );
                                    continue;
                                }
                            }
                            match tokio::fs::OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(&path)
                                .await
                            {
                                Ok(f) => file = Some(f),
                                Err(err) => {
                                    tracing::error!(
                                        path = %path.display(),
                                        error = %err,
                                        "failed to open audit log file"
                                    );
                                    continue;
                                }
                            }
                        }

                        if let Some(ref mut f) = file {
                            match serde_json::to_string(&receipt) {
                                Ok(mut line) => {
                                    line.push('\n');
                                    if let Err(err) = f.write_all(line.as_bytes()).await {
                                        tracing::error!(
                                            path = %path.display(),
                                            error = %err,
                                            "failed writing audit receipt"
                                        );
                                    }
                                }
                                Err(err) => {
                                    tracing::error!(error = %err, "failed serializing audit receipt");
                                }
                            }
                        }
                    }
                    AuditCommand::Flush(ack) => {
                        if let Some(ref mut f) = file {
                            let _ = f.flush().await;
                        }
                        let _ = ack.send(());
                    }
                }
            }
        });

        Self { tx }
    }

    /// Enqueues an `AuditReceipt` for async JSONL persistence without blocking request handling.
    pub fn record(&self, receipt: AuditReceipt) {
        if let Err(err) = self.tx.try_send(AuditCommand::Write(receipt)) {
            tracing::warn!(error = %err, "audit log channel full or closed; dropping receipt");
        }
    }

    /// Flushes all previously queued receipts to disk.
    pub async fn flush(&self) {
        let (ack_tx, ack_rx) = oneshot::channel();
        if self.tx.send(AuditCommand::Flush(ack_tx)).await.is_ok() {
            let _ = ack_rx.await;
        }
    }
}
