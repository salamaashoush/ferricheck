//! Background sweeps take a batch at a time, so no statement holds more
//! than a batch locked and in its snapshot however much there is to do.

use std::future::Future;

/// What one pass of a sweep did: the rows it took, and how many of them it
/// moved on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pass {
  pub taken: i64,
  pub moved: i64,
}

impl Pass {
  /// A pass that moved every row it took, as a delete or an update does.
  pub fn moved(count: impl TryInto<i64>) -> Self {
    let count = count.try_into().unwrap_or(i64::MAX);
    Self {
      taken: count,
      moved: count,
    }
  }
}

/// Runs `pass` until one takes less than `batch` rows, so none is left, or
/// moves none of what it took, so the next would take the same rows again
/// and the sweep would spin. A pass that fails ends it with the error.
pub async fn drain<F, Fut, E>(batch: i64, mut pass: F) -> Result<(), E>
where
  F: FnMut() -> Fut,
  Fut: Future<Output = Result<Pass, E>>,
{
  loop {
    let done = pass().await?;
    if done.taken < batch || done.moved == 0 {
      return Ok(());
    }
  }
}

#[cfg(test)]
mod tests {
  use std::cell::Cell;

  use super::{Pass, drain};

  async fn passes(batch: i64, given: &[Result<Pass, &'static str>]) -> (usize, Result<(), &'static str>) {
    let next = Cell::new(0);
    let ended = drain(batch, || {
      let at = next.get();
      next.set(at + 1);
      let pass = given[at];
      async move { pass }
    })
    .await;
    (next.get(), ended)
  }

  #[tokio::test]
  async fn a_sweep_goes_on_while_full_batches_move() {
    let full = Ok(Pass::moved(10));
    assert_eq!(passes(10, &[full, full, Ok(Pass::moved(3))]).await, (3, Ok(())));
    assert_eq!(passes(10, &[Ok(Pass::moved(0))]).await, (1, Ok(())));
  }

  #[tokio::test]
  async fn a_full_batch_that_moved_nothing_ends_the_sweep() {
    let stuck = Ok(Pass { taken: 10, moved: 0 });
    let some = Ok(Pass { taken: 10, moved: 4 });
    assert_eq!(passes(10, &[some, stuck, some]).await, (2, Ok(())));
  }

  #[tokio::test]
  async fn a_failed_pass_ends_the_sweep_with_its_error() {
    let full = Ok(Pass::moved(10));
    assert_eq!(passes(10, &[full, Err("down"), full]).await, (2, Err("down")));
  }
}
