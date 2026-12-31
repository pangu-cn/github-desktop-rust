use std::collections::HashMap;
use std::sync::Arc;

use ghd_domain::RepositoryKey;
use tokio::sync::{Mutex, OwnedMutexGuard};

/// Serialises Git mutations that touch the same Git common directory.
///
/// The first implementation serialises writes; reads are refreshed through the
/// `revision` token and revalidated before a write starts. Linked worktrees use
/// the same common directory and therefore share one write lock.
#[derive(Clone, Default)]
pub struct RepositoryCoordinator {
    locks: Arc<Mutex<HashMap<RepositoryKey, Arc<Mutex<()>>>>>,
}

impl RepositoryCoordinator {
    pub async fn acquire(&self, key: &RepositoryKey) -> RepositoryWriteGuard {
        let lock = {
            let mut locks = self.locks.lock().await;
            locks
                .entry(key.clone())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let guard = lock.lock_owned().await;
        RepositoryWriteGuard { _guard: guard }
    }
}

/// Held by a write use case while it validates and mutates repository state.
pub struct RepositoryWriteGuard {
    _guard: OwnedMutexGuard<()>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[tokio::test]
    async fn serialises_writes_for_the_same_git_common_directory() {
        let coordinator = RepositoryCoordinator::default();
        let key = RepositoryKey::new("shared-git-dir");
        let first = coordinator.acquire(&key).await;

        let acquired = Arc::new(AtomicUsize::new(0));
        let second_coordinator = coordinator.clone();
        let second_key = key.clone();
        let second_acquired = acquired.clone();
        tokio::spawn(async move {
            let _second = second_coordinator.acquire(&second_key).await;
            second_acquired.fetch_add(1, Ordering::SeqCst);
        });

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            acquired.load(Ordering::SeqCst),
            0,
            "second writer must wait while the first guard is held"
        );

        drop(first);
        tokio::time::timeout(Duration::from_secs(1), async {
            while acquired.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("second writer must resume after the first guard is dropped");
    }
}
